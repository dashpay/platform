//! Subsystem to manage DAPI nodes.

use crate::address_ban_info::AddressBanInfo;
use crate::Uri;
use chrono::Utc;
use lru::LruCache;
use rand::{rngs::SmallRng, seq::IteratorRandom, Rng, SeedableRng};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::mem;
use std::num::NonZeroUsize;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const DEFAULT_BASE_BAN_PERIOD: Duration = Duration::from_secs(60);

/// How long an address is set aside when an attempt on it got no answer and no node has
/// answered since the attempt without an answer before it. The client may have lost its own
/// network, so the address is tried again this soon, however many times in a row that
/// happens.
const UNANSWERED_RETRY_PERIOD: Duration = Duration::from_secs(5);

/// Longest ban window either ban path can produce. Bounds `e^ban_count`,
/// which otherwise overflows `DateTime + Duration` arithmetic (a panic that
/// poisons the shared lock) once `ban_count` reaches the mid-20s.
const MAX_BAN_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// Default number of addresses that receive traffic at a time.
///
/// Kept small so requests reuse warm connections instead of sampling the whole
/// list (hundreds of nodes on mainnet), where nearly every request would land
/// on a cold host and pay a fresh TCP + TLS handshake.
const DEFAULT_ACTIVE_SET_SIZE: usize = 5;

/// How long an address may hold an active-set slot before it is retired and a
/// random live standby is promoted in its place. Bounding slot tenure keeps
/// connections warm for minutes at a time while spreading traffic to standby
/// nodes over the process lifetime, when alternatives are available.
const SLOT_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// How many failure causes [AddressList::ban_unless_corroborated] remembers. A cause that
/// was not reported for longest is forgotten first, and its next report counts as a first.
const REMEMBERED_SHARED_CAUSES: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// DAPI address.
#[derive(Debug, Clone, Eq)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub struct Address(#[cfg_attr(feature = "mocks", serde(with = "http_serde::uri"))] Uri);

impl FromStr for Address {
    type Err = AddressListError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uri::from_str(s)
            .map_err(|e| AddressListError::InvalidAddressUri(e.to_string()))
            .map(Address::try_from)?
    }
}

impl PartialEq<Self> for Address {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl PartialEq<Uri> for Address {
    fn eq(&self, other: &Uri) -> bool {
        self.0 == *other
    }
}

impl Hash for Address {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl TryFrom<Uri> for Address {
    type Error = AddressListError;

    fn try_from(value: Uri) -> Result<Self, Self::Error> {
        if value.host().is_none() {
            return Err(AddressListError::InvalidAddressUri(
                "uri must contain host".to_string(),
            ));
        }

        Ok(Address(value))
    }
}

impl Address {
    /// Get [Uri] of a node.
    pub fn uri(&self) -> &Uri {
        &self.0
    }
}

/// Address status
/// Contains information about the number of bans and the time until the next ban is lifted.
#[derive(Debug, Default, Clone)]
pub struct AddressStatus {
    ban_count: usize,
    banned_until: Option<chrono::DateTime<Utc>>,
    /// Human-readable reason for the most recent ban, if any. Cleared
    /// on [`AddressStatus::unban`]. Sourced from the error that caused
    /// the ban (see `update_address_ban_status`).
    ban_reason: Option<String>,
}

impl AddressStatus {
    /// Ban the [Address] so it won't be available through [AddressList::get_live_address] for some time.
    ///
    /// Back-compat shim for [`AddressStatus::ban_with_reason`] with no reason.
    pub fn ban(&mut self, base_ban_period: &Duration) {
        self.ban_with_reason(base_ban_period, None);
    }

    /// Ban the [Address] and record the `reason` for the ban.
    ///
    /// Applies exponential backoff: the ban window is `base × e^ban_count`
    /// (where `ban_count` is the value *before* this call), capped at 24 hours
    /// even when `base` is larger, and `banned_until`
    /// is always re-based to `now + window` unconditionally, regardless of any
    /// existing active ban.  Concretely, a health failure on a node that already
    /// holds a longer rate-limit window (set via [`AddressStatus::ban_for`]) will
    /// re-base `banned_until` to the exponential value, which may be shorter.
    /// This is intentional: the exponential health-ban ladder owns the window for
    /// genuinely-unhealthy nodes; the no-shorten guarantee is deliberately scoped
    /// to `ban_for → ban_for` sequences only.
    ///
    /// `ban_count` is incremented and `ban_reason` is updated unconditionally.
    /// The counter resets to 0 on [`AddressStatus::unban`].
    pub fn ban_with_reason(&mut self, base_ban_period: &Duration, reason: Option<String>) {
        let coefficient = (self.ban_count as f64).exp();
        let ban_secs = base_ban_period.as_secs_f64() * coefficient;
        // NaN/inf compare false, so any overflowing window falls to the cap.
        let ban_period = if ban_secs < MAX_BAN_PERIOD.as_secs_f64() {
            Duration::from_secs_f64(ban_secs)
        } else {
            MAX_BAN_PERIOD
        };

        self.banned_until = Some(chrono::Utc::now() + ban_period);
        self.ban_count += 1;
        self.ban_reason = reason;
    }

    /// Ban the address for an exact `period` (server-advertised), bypassing the
    /// exponential ladder used by [`AddressStatus::ban_with_reason`].
    ///
    /// The ban window is flat (not exponential) and capped at 24 hours.
    /// `banned_until` is advanced to
    /// `now + period` only when that timestamp is **later** than the current
    /// `banned_until`, so a short-reset call never shortens a longer active ban
    /// (health ban or a prior longer rate-limit ban).  `ban_reason` is updated
    /// only when the window is extended.  `ban_count` is raised to
    /// `max(ban_count, 1)` unconditionally so that `is_banned()` and
    /// `ban_info()` correctly report the node as banned.  Side-effect: a
    /// previously-clean node (ban_count 0) enters the ladder at floor 1,
    /// meaning its *next* genuine health failure via
    /// [`AddressStatus::ban_with_reason`] uses `60 s × e¹ ≈ 163 s` rather
    /// than the first-rung `60 s × e⁰ = 60 s`.  The counter resets to 0 on
    /// [`AddressStatus::unban`].
    ///
    /// Note: the no-shorten guard applies only to `ban_for → ban_for` call
    /// sequences.  [`AddressStatus::ban_with_reason`] re-bases `banned_until`
    /// unconditionally — see its docs for the intentional cross-method semantics.
    pub fn ban_for(&mut self, period: Duration, reason: Option<String>) {
        // A server-advertised window is clamped like the ladder: a hostile or
        // buggy period must not overflow `DateTime + Duration`.
        let period = period.min(MAX_BAN_PERIOD);
        let advertised_until = chrono::Utc::now() + period;
        if self
            .banned_until
            .map(|current| current < advertised_until)
            .unwrap_or(true)
        {
            self.banned_until = Some(advertised_until);
            self.ban_reason = reason;
        }
        self.ban_count = self.ban_count.max(1);
    }

    /// Check if [Address] is banned.
    pub fn is_banned(&self) -> bool {
        self.ban_count > 0
    }

    /// Check if [Address] is live at `now`: never banned, or its ban period has
    /// already expired.
    fn is_live(&self, now: chrono::DateTime<Utc>) -> bool {
        self.banned_until
            .map(|banned_until| banned_until < now)
            .unwrap_or(true)
    }

    /// Clears ban record.
    pub fn unban(&mut self) {
        self.ban_count = 0;
        self.banned_until = None;
        self.ban_reason = None;
    }
}

/// [AddressList] errors
#[derive(Debug, thiserror::Error, Clone)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub enum AddressListError {
    /// A valid uri is required to create an Address
    #[error("unable parse address: {0}")]
    #[cfg_attr(feature = "mocks", serde(skip))]
    InvalidAddressUri(String),
}

/// A failure cause that [AddressList::ban_unless_corroborated] was given.
#[derive(Debug)]
struct SharedCause {
    /// The first address that failed for the cause.
    first: Address,
    /// The status of `first` before it was banned for the cause.
    before: AddressStatus,
    /// Where the latest ban of `first` for the cause ends. The ban is taken back only while
    /// the address still holds it.
    banned_until: Option<chrono::DateTime<Utc>>,
    /// Whether a second address has failed for the cause.
    corroborated: bool,
}

/// One member of the sticky active set: the address plus the moment its slot
/// expires and a random standby replaces it.
#[derive(Debug)]
struct ActiveMember {
    address: Address,
    slot_expires_at: chrono::DateTime<Utc>,
}

/// Sticky rotation state: the addresses currently receiving traffic, the most
/// recently served one that round-robin selection advances from, and the
/// configured active-set size. Shared (behind one lock) by every clone of an
/// [AddressList] so all clones drive the same rotation.
#[derive(Debug)]
struct Rotation {
    active: Vec<ActiveMember>,
    /// Evicted members to deprioritize during the next refill. Only active
    /// members are recorded, bounding this set even after repeated errors.
    evicted: HashSet<Address>,
    last_served: Option<Address>,
    active_set_size: usize,
}

impl Default for Rotation {
    fn default() -> Self {
        Rotation {
            active: Vec::new(),
            evicted: HashSet::new(),
            last_served: None,
            active_set_size: DEFAULT_ACTIVE_SET_SIZE,
        }
    }
}

/// A structure to manage DAPI addresses to select from
/// for [DapiRequest](crate::DapiRequest) execution.
///
/// Address selection is sticky: requests rotate over a small active set of
/// addresses (5 by default, see [AddressList::with_active_set_size]) and the
/// rest of the list serves as failover standby (see
/// [AddressList::get_live_address]).
#[derive(Debug, Clone)]
pub struct AddressList {
    addresses: Arc<RwLock<HashMap<Address, AddressStatus>>>,
    rotation: Arc<RwLock<Rotation>>,
    /// The failure causes [AddressList::ban_unless_corroborated] remembers, shared by every
    /// clone. Locked before `addresses`, and always for writing: a lookup moves its entry
    /// to the front.
    shared_causes: Arc<RwLock<LruCache<[u8; 32], SharedCause>>>,
    base_ban_period: Duration,
    /// Whether a node has answered since the last attempt that ended without an answer.
    /// Shared by every clone. It holds no time: an answer counts until an attempt without
    /// one follows it, however long that takes. While it is false the client has no sign
    /// that its own network works; see [AddressList::ban_unanswered].
    heard_from_a_node: Arc<AtomicBool>,
}

impl Default for AddressList {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl AddressList {
    /// Creates an empty [AddressList] with default base ban time.
    pub fn new() -> Self {
        AddressList::with_settings(DEFAULT_BASE_BAN_PERIOD)
    }

    /// Creates an empty [AddressList] with adjustable base ban time.
    pub fn with_settings(base_ban_period: Duration) -> Self {
        AddressList {
            addresses: Arc::new(RwLock::new(HashMap::new())),
            rotation: Arc::new(RwLock::new(Rotation::default())),
            shared_causes: Arc::new(RwLock::new(LruCache::new(REMEMBERED_SHARED_CAUSES))),
            base_ban_period,
            heard_from_a_node: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Set how many addresses receive traffic at a time.
    ///
    /// Defaults to 5. `0` is clamped to 1. Smaller values maximize connection
    /// reuse, larger values spread load over more nodes. The effective size is
    /// additionally capped by the number of live addresses, so a very large
    /// value (e.g. `usize::MAX`) disables stickiness and round-robins over the
    /// whole list.
    ///
    /// The size lives in the rotation state shared by every clone of this
    /// list, so it applies to all clones and takes effect on the next
    /// selection (shrinking drops the excess members).
    pub fn with_active_set_size(self, size: usize) -> Self {
        self.rotation.write().unwrap().active_set_size = size.max(1);
        self
    }

    /// Bans address
    /// Returns false if the address is not in the list.
    ///
    /// Back-compat shim for [`AddressList::ban_with_reason`] with no reason.
    pub fn ban(&self, address: &Address) -> bool {
        self.ban_with_reason(address, None)
    }

    /// Bans address, recording the `reason` for the ban.
    /// Returns false if the address is not in the list.
    pub fn ban_with_reason(&self, address: &Address, reason: Option<String>) -> bool {
        let mut guard = self.addresses.write().unwrap();

        let Some(status) = guard.get_mut(address) else {
            return false;
        };

        status.ban_with_reason(&self.base_ban_period, reason);

        true
    }

    /// Ban the address for an exact `period` (server-advertised); delegates to
    /// [`AddressStatus::ban_for`] — see that method for the full contract
    /// including the `ban_count` floor and ladder side-effect.
    ///
    /// Returns `false` if the address is not in the list.
    pub fn ban_for(&self, address: &Address, period: Duration, reason: Option<String>) -> bool {
        let mut guard = self.addresses.write().unwrap();

        let Some(status) = guard.get_mut(address) else {
            return false;
        };

        status.ban_for(period, reason);

        true
    }

    /// Note that a node answered an attempt, with a response or with a failure of its own:
    /// the client's network reached it. [DapiClient](crate::DapiClient) notes it once for
    /// each attempt, when the attempt returns.
    pub(crate) fn note_answer(&self) {
        self.heard_from_a_node.store(true, Ordering::Release);
    }

    /// Ban `address` after an attempt on it ended without an answer from the node: no
    /// connection, a lost connection, or no complete response in time. The node may be down,
    /// or the client may have lost its own network, and one attempt cannot tell which.
    ///
    /// The node is banned on the exponential ladder, as [AddressList::ban_with_reason] does,
    /// when both hold:
    /// * a node has answered since the last attempt without an answer, on any address, so
    ///   the client's network worked after that attempt;
    /// * another address is live, so the ban moves requests to a node that may answer.
    ///
    /// Otherwise nothing shows that this node is the one at fault, or no other node is left to
    /// ask: the address is only set aside for [UNANSWERED_RETRY_PERIOD] (the base ban period
    /// if that is shorter), as [AddressList::ban_for] does. That window is flat: it does not
    /// grow, however many attempts in a row get no answer. A client that loses its network
    /// therefore bans one node on the ladder at most, and reaches the others again within
    /// that period of the network's return.
    ///
    /// Every attempt without an answer uses up the answer before it, whatever happens to
    /// its address. An address whose ban is still running is left as it is: the attempt was
    /// sent before the ban, and reports the failure the address is already banned for.
    ///
    /// Returns false if the address is not in the list.
    pub(crate) fn ban_unanswered(&self, address: &Address, reason: Option<String>) -> bool {
        let mut guard = self.addresses.write().unwrap();

        // The next attempt without an answer says no more about its node than this one,
        // also when this one changes no ban.
        let heard_from_a_node = self.heard_from_a_node.swap(false, Ordering::AcqRel);

        let now = chrono::Utc::now();
        let another_is_live = guard
            .iter()
            .any(|(other, status)| other != address && status.is_live(now));
        let Some(status) = guard.get_mut(address) else {
            return false;
        };
        if !status.is_live(now) {
            return true;
        }

        if heard_from_a_node && another_is_live {
            status.ban_with_reason(&self.base_ban_period, reason);
        } else {
            status.ban_for(self.base_ban_period.min(UNANSWERED_RETRY_PERIOD), reason);
        }

        true
    }

    /// Clears address' ban record
    /// Returns false if the address is not in the list.
    pub fn unban(&self, address: &Address) -> bool {
        let mut guard = self.addresses.write().unwrap();

        let Some(status) = guard.get_mut(address) else {
            return false;
        };

        status.unban();

        true
    }

    /// Check if the address is banned.
    pub fn is_banned(&self, address: &Address) -> bool {
        let guard = self.addresses.read().unwrap();

        guard
            .get(address)
            .map(|status| status.is_banned())
            .unwrap_or(false)
    }

    /// Ban `address` for a failure whose cause may lie outside the node, unless another
    /// address has failed for the same cause.
    ///
    /// Some failures look the same whether one node is at fault or something every node
    /// shares is: a proof signed by a quorum the client has no key for comes from a node that
    /// made the quorum up, and from every honest node while the client's quorum source is
    /// behind the network. One report cannot tell which. A second node failing for the same
    /// `cause` can: `cause` names what the failure was about, such as that quorum.
    ///
    /// * The first address that fails for a cause is banned on the exponential ladder, as
    ///   [AddressList::ban_with_reason] does, and again each time it fails for it while it
    ///   is live. While any ban of the address runs, a report changes nothing: it comes from
    ///   a request sent before that ban.
    /// * Once a second address in the list fails for the same cause, no address is banned
    ///   for it. This one is not, and the first gets back the status it had before the cause
    ///   banned it, unless it was banned for something else since.
    ///
    /// Taking a ban back never removes a ban for another cause: what is restored is the
    /// status the address had when the cause last banned it, and only while the address
    /// still holds that ban.
    ///
    /// So a node that alone fails for a cause is banned exactly as before, and nodes that
    /// agree with each other are not. Two nodes that fail for the same made-up cause escape
    /// the ban this way. The caller must keep treating their answers as failed.
    ///
    /// The last 16 causes are remembered.
    ///
    /// Returns true when the address is not banned for this failure, and false when it was
    /// banned for it, was banned already, or is not in the list. An address that is not in
    /// the list does not count as a second witness either.
    pub fn ban_unless_corroborated(
        &self,
        address: &Address,
        cause: [u8; 32],
        reason: Option<String>,
    ) -> bool {
        let mut causes = self.shared_causes.write().unwrap();
        let mut guard = self.addresses.write().unwrap();

        let Some(current) = guard.get(address).cloned() else {
            return false;
        };

        match causes.get_mut(&cause) {
            Some(known) if known.corroborated => return true,
            Some(known) if known.first != *address => {
                known.corroborated = true;
                if let Some(status) = guard.get_mut(&known.first) {
                    if status.banned_until == known.banned_until {
                        *status = known.before.clone();
                    }
                }
                return true;
            }
            _ => {}
        }

        // The address is banned already, for this cause or another: the report comes from a
        // request sent before that ban, and changes nothing. The address is still noted as
        // the first to name the cause, with the ban it holds, so that a second address can
        // corroborate it; taking back "its" ban then leaves the status as it is.
        if !current.is_live(Utc::now()) {
            if causes.peek(&cause).is_none() {
                causes.put(
                    cause,
                    SharedCause {
                        first: address.clone(),
                        before: current.clone(),
                        banned_until: current.banned_until,
                        corroborated: false,
                    },
                );
            }
            return false;
        }

        // The status to restore when the ban is taken back: from before the cause first
        // banned the address while nothing else has banned it since, and otherwise the
        // current one, so that a ban for another cause is never taken back with it.
        let before = match causes.peek(&cause) {
            Some(known) if current.banned_until == known.banned_until => known.before.clone(),
            _ => current,
        };
        let Some(status) = guard.get_mut(address) else {
            return false;
        };
        status.ban_with_reason(&self.base_ban_period, reason);
        causes.put(
            cause,
            SharedCause {
                first: address.clone(),
                before,
                banned_until: status.banned_until,
                corroborated: false,
            },
        );

        false
    }

    /// Adds a node [Address] to [AddressList]
    /// Returns false if the address is already in the list.
    pub fn add(&mut self, address: Address) -> bool {
        let mut guard = self.addresses.write().unwrap();

        match guard.entry(address) {
            Entry::Occupied(_) => false,
            Entry::Vacant(e) => {
                e.insert(AddressStatus::default());

                true
            }
        }
    }

    /// Remove address from the list
    /// Returns [AddressStatus] if the address was in the list.
    pub fn remove(&mut self, address: &Address) -> Option<AddressStatus> {
        let mut guard = self.addresses.write().unwrap();

        guard.remove(address)
    }

    #[deprecated]
    // TODO: Remove in favor of add
    /// Add a node [Address] to [AddressList] by [Uri].
    /// Returns false if the address is already in the list.
    pub fn add_uri(&mut self, uri: Uri) -> bool {
        self.add(Address::try_from(uri).expect("valid uri"))
    }

    /// Select a not-banned address to send the next request to.
    ///
    /// Not a pure getter: every call advances the shared rotation cursor and
    /// may promote or retire active-set members, steering traffic for all
    /// clones of this list.
    ///
    /// Selection is sticky: requests rotate round-robin over a small active
    /// set of addresses (see [AddressList::with_active_set_size]) instead of
    /// sampling the whole list, so connections to those hosts stay warm. An
    /// active address that got banned, removed or evicted on failover (see
    /// [AddressList::evict_from_rotation]) is dropped from the set here and a
    /// random live standby address is promoted in its place. Each slot also
    /// expires after a jittered lifetime (5–7.5 minutes). Evicted and expired
    /// members are used to refill slots only after all live standbys have
    /// been selected, preserving availability when alternatives are scarce.
    ///
    /// An address is considered live when it has never been banned or when its
    /// ban period has already expired.
    pub fn get_live_address(&self) -> Option<Address> {
        // TODO(low): module-wide `.read()/.write().unwrap()` panics on a
        // poisoned lock; adopt poison-tolerant locking consistently.
        let guard = self.addresses.read().unwrap();

        let now = chrono::Utc::now();

        // Seeded outside the critical section: `from_entropy` panics if the OS
        // entropy source fails, and a panic while holding the write lock would
        // poison it and permanently disable address selection.
        let mut rng = SmallRng::from_entropy();

        // Lock ordering: `addresses` before `rotation`; the standby pick in
        // `get_live_standby_address_excluding` takes both in the same order.
        let mut rotation = self.rotation.write().unwrap();
        let mut retired = mem::take(&mut rotation.evicted);

        // Drop active addresses that are banned, no longer in the list, or
        // whose slot lifetime expired.
        rotation.active.retain(|member| {
            if now >= member.slot_expires_at {
                retired.insert(member.address.clone());
                false
            } else {
                guard
                    .get(&member.address)
                    .map(|status| status.is_live(now))
                    .unwrap_or(false)
            }
        });

        // Honor a shrunken size (the rotation state is shared, so it may have
        // been reconfigured through any clone).
        let size = rotation.active_set_size;
        rotation.active.truncate(size);

        // Refill vacancies with random live standby addresses. Bounded by the
        // remaining list length so whole-list mode skips refilling once full
        // and an oversized configured value cannot over-allocate.
        let vacancies = size.min(guard.len()).saturating_sub(rotation.active.len());
        if vacancies > 0 {
            let candidates = guard.iter().filter(|&(address, status)| {
                status.is_live(now)
                    && !rotation
                        .active
                        .iter()
                        .any(|member| member.address == *address)
            });
            let mut promoted = candidates
                .clone()
                .filter(|(address, _)| !retired.contains(*address))
                .choose_multiple(&mut rng, vacancies);
            // Prefer genuine standbys, but do not lose usable capacity when
            // fewer standbys are live than there are vacancies.
            let remaining = vacancies - promoted.len();
            if remaining > 0 && !retired.is_empty() {
                promoted.extend(
                    candidates
                        .filter(|(address, _)| retired.contains(*address))
                        .choose_multiple(&mut rng, remaining),
                );
            }

            rotation
                .active
                .extend(promoted.into_iter().map(|(address, _)| ActiveMember {
                    address: address.clone(),
                    // Jitter staggers expiries so slots retire one at a time
                    // instead of the whole set at once.
                    slot_expires_at: now + SLOT_LIFETIME.mul_f64(rng.gen_range(1.0..1.5)),
                }));
        }

        if rotation.active.is_empty() {
            return None;
        }

        // Advance from the last-served address: eviction re-orders the active
        // set, so a positional cursor would not survive churn. Start from the
        // head when the last-served address is gone (or nothing has been
        // served yet).
        let last_position = rotation.last_served.as_ref().and_then(|last| {
            rotation
                .active
                .iter()
                .position(|member| member.address == *last)
        });

        let index = last_position.map_or(0, |position| (position + 1) % rotation.active.len());
        let address = rotation.active[index].address.clone();
        rotation.last_served = Some(address.clone());
        Some(address)
    }

    /// Get a live address outside the active set, picked at random, for a request that the
    /// nodes taking the client's other requests at the time should not answer
    /// ([RequestSettings::outside_active_set](crate::RequestSettings)).
    ///
    /// Outside means neither in the active set, whatever its slots' expiry, nor evicted from it
    /// since the last [Self::get_live_address]: both have been taking the client's other
    /// requests. Advances no rotation, promotes nothing and reserves nothing: the address may
    /// join the active set at a later refill, and an address that leaves the set may be picked
    /// here later, so the separation holds when the address is picked, not for the requests
    /// before or after it. Returns `None` when every live address is in or was just evicted
    /// from the active set.
    pub fn get_live_standby_address(&self) -> Option<Address> {
        self.get_live_standby_address_excluding(&HashSet::new())
    }

    /// [Self::get_live_standby_address], picking none of `excluded`: the standby addresses a
    /// request's earlier attempts went to.
    pub(crate) fn get_live_standby_address_excluding(
        &self,
        excluded: &HashSet<Address>,
    ) -> Option<Address> {
        // Seeded outside the critical section, as in `get_live_address`.
        let mut rng = SmallRng::from_entropy();
        let guard = self.addresses.read().unwrap();
        let rotation = self.rotation.read().unwrap();
        let now = chrono::Utc::now();
        guard
            .iter()
            .filter(|(address, status)| {
                status.is_live(now)
                    && !excluded.contains(*address)
                    && !rotation.evicted.contains(*address)
                    && !rotation
                        .active
                        .iter()
                        .any(|member| member.address == **address)
            })
            .choose(&mut rng)
            .map(|(address, _)| address.clone())
    }

    /// Drop `address` from the sticky active set, leaving its ban state
    /// untouched; the next selection prefers a random live standby in its
    /// place, falling back to evicted members if there are too few standbys.
    ///
    /// This is the failover path for callers that disable banning
    /// ([RequestSettings::ban_failed_address](crate::RequestSettings)), and for a
    /// busy node a request asks not to ban
    /// ([RequestSettings::ban_busy_address](crate::RequestSettings)): a
    /// failing node yields its slot's traffic to an available standby even
    /// when it is never banned.
    pub fn evict_from_rotation(&self, address: &Address) {
        let mut rotation = self.rotation.write().unwrap();
        if let Some(index) = rotation
            .active
            .iter()
            .position(|member| member.address == *address)
        {
            let member = rotation.active.remove(index);
            rotation.evicted.insert(member.address);
        }
    }

    /// Get all not banned addresses.
    ///
    /// Returns a vector of addresses that are not currently banned or whose ban period has expired.
    /// The returned addresses use the same filtering logic as [`Self::get_live_address`], checking if the
    /// ban period has expired based on the current time.
    ///
    /// # Examples
    ///
    /// ```
    /// use rs_dapi_client::{AddressList, Address};
    ///
    /// let mut list = AddressList::new();
    /// list.add("http://127.0.0.1:3000".parse().unwrap());
    /// list.add("http://127.0.0.1:3001".parse().unwrap());
    ///
    /// // Get all non-banned addresses
    /// let live_addresses = list.get_live_addresses();
    /// assert_eq!(live_addresses.len(), 2);
    /// ```
    pub fn get_live_addresses(&self) -> Vec<Address> {
        let guard = self.addresses.read().unwrap();

        let now = chrono::Utc::now();

        guard
            .iter()
            .filter(|(_, status)| status.is_live(now))
            .map(|(addr, _)| addr.clone())
            .collect()
    }

    /// Get an owned snapshot of every address' ban state.
    ///
    /// Clones the current state into an owned `Vec<AddressBanInfo>` so
    /// it can be inspected without holding the internal lock. The
    /// `banned` flag reflects the *currently effectively banned*
    /// semantics used by [`AddressList::get_live_address`]: the address
    /// has been banned at least once (`ban_count > 0`) and its ban
    /// period has not yet expired (`banned_until` is in the future).
    pub fn ban_info(&self) -> Vec<AddressBanInfo> {
        let guard = self.addresses.read().unwrap();

        let now = chrono::Utc::now();

        guard
            .iter()
            .map(|(addr, status)| {
                let banned = status.ban_count > 0 && !status.is_live(now);
                AddressBanInfo {
                    uri: addr.to_string(),
                    banned,
                    ban_count: status.ban_count,
                    banned_until: status.banned_until,
                    reason: status.ban_reason.clone(),
                }
            })
            .collect()
    }

    /// Get number of all addresses, both banned and not banned.
    pub fn len(&self) -> usize {
        self.addresses.read().unwrap().len()
    }

    /// Check if the list is empty.
    /// Returns true if there are no addresses in the list.
    /// Returns false if there is at least one address in the list.
    /// Banned addresses are also counted.
    pub fn is_empty(&self) -> bool {
        self.addresses.read().unwrap().is_empty()
    }
}

impl IntoIterator for AddressList {
    type Item = (Address, AddressStatus);
    type IntoIter = std::collections::hash_map::IntoIter<Address, AddressStatus>;

    fn into_iter(self) -> Self::IntoIter {
        let mut guard = self.addresses.write().unwrap();

        let addresses_map = mem::take(&mut *guard);

        addresses_map.into_iter()
    }
}

impl FromStr for AddressList {
    type Err = AddressListError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let uri_list: Vec<Address> = s
            .split(',')
            .map(Address::from_str)
            .collect::<Result<_, _>>()?;

        Ok(Self::from_iter(uri_list))
    }
}

impl FromIterator<Address> for AddressList {
    fn from_iter<T: IntoIterator<Item = Address>>(iter: T) -> Self {
        let mut address_list = Self::new();
        for uri in iter {
            address_list.add(uri);
        }

        address_list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_with_addresses(count: usize) -> AddressList {
        (0..count)
            .map(|i| format!("http://127.0.0.1:{}", 3000 + i).parse().unwrap())
            .collect()
    }

    #[test]
    fn test_get_live_addresses_empty_list() {
        let list = AddressList::new();
        let live_addresses = list.get_live_addresses();
        assert_eq!(live_addresses.len(), 0);
    }

    #[test]
    fn test_get_live_addresses_all_unbanned() {
        let mut list = AddressList::new();
        list.add("http://127.0.0.1:3000".parse().unwrap());
        list.add("http://127.0.0.1:3001".parse().unwrap());
        list.add("http://127.0.0.1:3002".parse().unwrap());

        let live_addresses = list.get_live_addresses();
        assert_eq!(live_addresses.len(), 3);
    }

    #[test]
    fn test_get_live_addresses_some_banned() {
        let mut list = AddressList::new();
        let addr1: Address = "http://127.0.0.1:3000".parse().unwrap();
        let addr2: Address = "http://127.0.0.1:3001".parse().unwrap();
        let addr3: Address = "http://127.0.0.1:3002".parse().unwrap();

        list.add(addr1.clone());
        list.add(addr2.clone());
        list.add(addr3.clone());

        // Ban addr2
        list.ban(&addr2);

        let live_addresses = list.get_live_addresses();
        assert_eq!(live_addresses.len(), 2);
        assert!(live_addresses.contains(&addr1));
        assert!(live_addresses.contains(&addr3));
        assert!(!live_addresses.contains(&addr2));
    }

    #[test]
    fn test_get_live_addresses_all_banned() {
        let mut list = AddressList::new();
        let addr1: Address = "http://127.0.0.1:3000".parse().unwrap();
        let addr2: Address = "http://127.0.0.1:3001".parse().unwrap();

        list.add(addr1.clone());
        list.add(addr2.clone());

        // Ban all addresses
        list.ban(&addr1);
        list.ban(&addr2);

        let live_addresses = list.get_live_addresses();
        assert_eq!(live_addresses.len(), 0);
    }

    #[test]
    fn test_get_live_addresses_unbanned_after_ban() {
        let mut list = AddressList::new();
        let addr1: Address = "http://127.0.0.1:3000".parse().unwrap();

        list.add(addr1.clone());

        // Ban and then unban
        list.ban(&addr1);
        list.unban(&addr1);

        let live_addresses = list.get_live_addresses();
        assert_eq!(live_addresses.len(), 1);
        assert!(live_addresses.contains(&addr1));
    }

    #[test]
    fn test_address_try_from_uri_without_host() {
        let uri: Uri = Uri::from_str("/path/only").unwrap();
        let result = Address::try_from(uri);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, AddressListError::InvalidAddressUri(_)));
    }

    #[test]
    fn test_address_from_str_invalid_uri() {
        // Use a string with invalid URI characters that http::Uri rejects
        let result = Address::from_str("not a valid uri\x00");
        assert!(result.is_err());
    }

    #[test]
    fn test_address_uri_accessor() {
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        let uri = addr.uri();
        assert_eq!(uri.host(), Some("127.0.0.1"));
    }

    #[test]
    fn test_address_partial_eq_with_uri() {
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        let uri = Uri::from_str("http://127.0.0.1:3000").unwrap();
        assert!(addr == uri);

        let other_uri = Uri::from_str("http://127.0.0.1:4000").unwrap();
        assert!(addr != other_uri);
    }

    #[test]
    fn test_address_display() {
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        let display = format!("{}", addr);
        assert!(display.contains("127.0.0.1"));
    }

    #[test]
    fn test_address_status_is_banned() {
        let mut status = AddressStatus::default();
        assert!(!status.is_banned());

        status.ban(&Duration::from_secs(60));
        assert!(status.is_banned());

        status.unban();
        assert!(!status.is_banned());
    }

    #[test]
    fn test_address_status_exponential_ban() {
        let mut status = AddressStatus::default();
        let base_period = Duration::from_secs(1);

        // First ban: coefficient = exp(0) = 1, period = 1s
        status.ban(&base_period);
        assert_eq!(status.ban_count, 1);
        assert!(status.banned_until.is_some());

        // Second ban: coefficient = exp(1) ~= 2.718, period ~= 2.718s
        status.ban(&base_period);
        assert_eq!(status.ban_count, 2);
    }

    #[test]
    fn test_address_list_is_empty() {
        let list = AddressList::new();
        assert!(list.is_empty());

        let mut list = AddressList::new();
        list.add("http://127.0.0.1:3000".parse().unwrap());
        assert!(!list.is_empty());
    }

    #[test]
    fn test_address_list_len() {
        let mut list = AddressList::new();
        assert_eq!(list.len(), 0);

        list.add("http://127.0.0.1:3000".parse().unwrap());
        assert_eq!(list.len(), 1);

        list.add("http://127.0.0.1:3001".parse().unwrap());
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn test_address_list_add_duplicate() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();

        assert!(list.add(addr.clone()));
        assert!(!list.add(addr)); // duplicate returns false
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn test_address_list_remove() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();

        list.add(addr.clone());
        assert_eq!(list.len(), 1);

        let removed = list.remove(&addr);
        assert!(removed.is_some());
        assert_eq!(list.len(), 0);

        // Removing non-existent address returns None
        let removed = list.remove(&addr);
        assert!(removed.is_none());
    }

    #[test]
    fn test_address_list_ban_nonexistent() {
        let list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        assert!(!list.ban(&addr));
    }

    #[test]
    fn test_address_list_unban_nonexistent() {
        let list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        assert!(!list.unban(&addr));
    }

    #[test]
    fn test_address_list_is_banned() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        let unknown: Address = "http://127.0.0.1:9999".parse().unwrap();

        list.add(addr.clone());

        assert!(!list.is_banned(&addr));
        assert!(!list.is_banned(&unknown)); // unknown returns false

        list.ban(&addr);
        assert!(list.is_banned(&addr));
    }

    #[test]
    fn test_address_list_from_str() {
        let list: AddressList = "http://127.0.0.1:3000,http://127.0.0.1:3001"
            .parse()
            .unwrap();
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn test_address_list_from_str_single() {
        let list: AddressList = "http://127.0.0.1:3000".parse().unwrap();
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn test_address_list_from_str_invalid() {
        let result: Result<AddressList, _> = "not a valid uri\x00".parse();
        assert!(result.is_err());
    }

    #[test]
    fn test_address_list_get_live_address_returns_none_when_empty() {
        let list = AddressList::new();
        assert!(list.get_live_address().is_none());
    }

    #[test]
    fn test_get_live_address_sticks_to_small_active_set() {
        let list = list_with_addresses(50);

        let distinct: std::collections::HashSet<String> = (0..200)
            .map(|_| list.get_live_address().unwrap().to_string())
            .collect();

        assert_eq!(
            distinct.len(),
            DEFAULT_ACTIVE_SET_SIZE,
            "all traffic must rotate over exactly the active set"
        );
    }

    #[test]
    fn test_get_live_address_round_robins_over_active_set() {
        let list = list_with_addresses(5).with_active_set_size(2);

        let picks: Vec<String> = (0..6)
            .map(|_| list.get_live_address().unwrap().to_string())
            .collect();

        // Strict alternation between the two active members.
        assert_ne!(picks[0], picks[1]);
        assert_eq!(picks[0], picks[2]);
        assert_eq!(picks[1], picks[3]);
        assert_eq!(picks[0], picks[4]);
        assert_eq!(picks[1], picks[5]);
    }

    #[test]
    fn test_get_live_address_ban_evicts_active_and_promotes_standby() {
        let list = list_with_addresses(3).with_active_set_size(1);

        let first = list.get_live_address().unwrap();
        for _ in 0..5 {
            assert_eq!(
                list.get_live_address().unwrap(),
                first,
                "selection must be sticky until the active address fails"
            );
        }

        list.ban(&first);

        let second = list.get_live_address().unwrap();
        assert_ne!(second, first, "banned address must leave the active set");
        for _ in 0..5 {
            assert_eq!(
                list.get_live_address().unwrap(),
                second,
                "selection must stick to the promoted standby"
            );
        }
    }

    #[test]
    fn test_get_live_address_no_immediate_repeat_after_other_member_evicted() {
        let list = list_with_addresses(3).with_active_set_size(2);

        let first = list.get_live_address().unwrap();
        let second = list.get_live_address().unwrap();
        let third = list.get_live_address().unwrap();
        assert_eq!(first, third, "two-member set alternates");

        // Ban the member that was NOT just served; a standby gets promoted.
        list.ban(&second);

        let next = list.get_live_address().unwrap();
        assert_ne!(
            next, third,
            "must not serve the same address twice in a row after eviction"
        );
        assert_ne!(next, second, "banned address must not be served");
    }

    #[test]
    fn test_get_live_address_removed_address_pruned_from_active_set() {
        let mut list = AddressList::new().with_active_set_size(1);
        list.add("http://127.0.0.1:3000".parse().unwrap());
        list.add("http://127.0.0.1:3001".parse().unwrap());

        let first = list.get_live_address().unwrap();
        list.remove(&first);

        let second = list.get_live_address().unwrap();
        assert_ne!(second, first);
    }

    #[test]
    fn test_get_live_address_with_fewer_live_addresses_than_active_set() {
        let mut list = AddressList::new(); // default active set size 5
        list.add("http://127.0.0.1:3000".parse().unwrap());
        list.add("http://127.0.0.1:3001".parse().unwrap());

        let distinct: std::collections::HashSet<String> = (0..10)
            .map(|_| list.get_live_address().unwrap().to_string())
            .collect();
        assert_eq!(distinct.len(), 2, "both live addresses rotate");
    }

    #[test]
    fn test_get_live_address_all_banned_returns_none() {
        let mut list = AddressList::new().with_active_set_size(1);
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        assert!(list.get_live_address().is_some());
        list.ban(&addr);
        assert!(list.get_live_address().is_none());
    }

    #[test]
    fn test_get_live_address_expired_slot_is_recycled() {
        let list = list_with_addresses(10);

        // Populate the active set, then back-date every slot's expiry.
        list.get_live_address().unwrap();
        let retired = {
            let mut rotation = list.rotation.write().unwrap();
            assert_eq!(rotation.active.len(), DEFAULT_ACTIVE_SET_SIZE);
            for member in rotation.active.iter_mut() {
                member.slot_expires_at = chrono::Utc::now() - Duration::from_secs(1);
            }
            rotation
                .active
                .iter()
                .map(|member| member.address.clone())
                .collect::<Vec<_>>()
        };

        let before = chrono::Utc::now();
        assert!(
            list.get_live_address().is_some(),
            "selection must survive whole-set expiry"
        );

        let rotation = list.rotation.read().unwrap();
        assert_eq!(rotation.active.len(), DEFAULT_ACTIVE_SET_SIZE);
        assert!(
            rotation
                .active
                .iter()
                .all(|member| !retired.contains(&member.address)),
            "live standbys must replace expired members when enough are available"
        );
        assert!(
            rotation
                .active
                .iter()
                .all(|member| member.slot_expires_at > before),
            "expired slots must be retired and re-issued with fresh expiries"
        );
    }

    #[test]
    fn test_get_live_address_sole_address_survives_slot_expiry() {
        let mut list = AddressList::new().with_active_set_size(1);
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        assert_eq!(list.get_live_address().unwrap(), addr);
        list.rotation.write().unwrap().active[0].slot_expires_at =
            chrono::Utc::now() - Duration::from_secs(1);

        assert_eq!(
            list.get_live_address().unwrap(),
            addr,
            "the only live address must be re-promoted after its slot expires"
        );
    }

    /// The addresses of the active set, as the rotation holds them now.
    fn active_set(list: &AddressList) -> std::collections::HashSet<Address> {
        list.rotation
            .read()
            .unwrap()
            .active
            .iter()
            .map(|member| member.address.clone())
            .collect()
    }

    #[test]
    fn should_pick_a_standby_address_outside_the_active_set() {
        let list = list_with_addresses(6).with_active_set_size(2);
        let first = list.get_live_address().unwrap();
        let second = list.get_live_address().unwrap();
        let active = active_set(&list);
        assert_eq!(active.len(), 2);

        let standbys: std::collections::HashSet<Address> = (0..200)
            .map(|_| list.get_live_standby_address().unwrap())
            .collect();
        assert!(standbys.is_disjoint(&active));
        assert_eq!(standbys.len(), 4, "every standby must be picked at random");

        // Picking a standby neither promotes it nor advances the rotation.
        assert_eq!(active_set(&list), active);
        assert_eq!(list.get_live_address().unwrap(), first);
        assert_eq!(list.get_live_address().unwrap(), second);
    }

    #[test]
    fn should_pick_no_standby_address_that_is_banned_or_was_just_evicted() {
        let list = list_with_addresses(4).with_active_set_size(1);
        let served = list.get_live_address().unwrap();
        let standbys: Vec<Address> = list
            .get_live_addresses()
            .into_iter()
            .filter(|address| *address != served)
            .collect();
        list.ban(&standbys[0]);
        list.evict_from_rotation(&served);

        for _ in 0..100 {
            let picked = list.get_live_standby_address().unwrap();
            assert_ne!(
                picked, served,
                "a just-evicted member took the other requests"
            );
            assert_ne!(picked, standbys[0], "a banned address is not live");
        }
    }

    #[test]
    fn should_have_no_standby_address_when_the_active_set_holds_every_live_address() {
        let list = list_with_addresses(3).with_active_set_size(5);
        assert!(list.get_live_address().is_some());
        assert!(list.get_live_standby_address().is_none());

        let one = list_with_addresses(1);
        assert!(one.get_live_address().is_some());
        assert!(one.get_live_standby_address().is_none());
    }

    #[test]
    fn test_evict_from_rotation_removes_member_without_ban() {
        let list = list_with_addresses(3).with_active_set_size(2);

        let served = list.get_live_address().unwrap();
        list.evict_from_rotation(&served);

        assert!(
            !list
                .rotation
                .read()
                .unwrap()
                .active
                .iter()
                .any(|member| member.address == served),
            "evicted address must leave the active set"
        );
        assert!(
            !list.is_banned(&served),
            "eviction must not touch ban state"
        );
        assert!(list.get_live_address().is_some());
        assert!(
            list.rotation
                .read()
                .unwrap()
                .active
                .iter()
                .all(|member| member.address != served),
            "the available standby must replace the evicted address"
        );
    }

    #[test]
    fn should_keep_sole_live_address_available_after_eviction() {
        let mut list = AddressList::new().with_active_set_size(1);
        let address: Address = "http://127.0.0.1:3000".parse().unwrap();
        let banned: Address = "http://127.0.0.1:3001".parse().unwrap();
        list.add(address.clone());
        list.add(banned.clone());
        list.ban(&banned);
        assert_eq!(list.get_live_address(), Some(address.clone()));
        list.evict_from_rotation(&address);
        assert_eq!(list.get_live_address(), Some(address.clone()));
        assert!(!list.is_banned(&address));
    }

    #[test]
    fn should_use_all_live_standbys_before_recycling_expired_members() {
        let list = list_with_addresses(4).with_active_set_size(3);
        list.get_live_address().unwrap();
        let standby = list
            .get_live_addresses()
            .into_iter()
            .find(|address| {
                !list
                    .rotation
                    .read()
                    .unwrap()
                    .active
                    .iter()
                    .any(|member| member.address == *address)
            })
            .unwrap();
        for member in &mut list.rotation.write().unwrap().active {
            member.slot_expires_at = chrono::Utc::now() - Duration::from_secs(1);
        }
        list.get_live_address().unwrap();
        let rotation = list.rotation.read().unwrap();
        assert_eq!(
            rotation.active.len(),
            3,
            "fallback must preserve the effective active-set size"
        );
        assert!(
            rotation
                .active
                .iter()
                .any(|member| member.address == standby),
            "the one available standby must be promoted before recycling expired members"
        );
    }

    #[test]
    fn test_update_address_ban_status_evicts_when_banning_disabled() {
        use crate::{transport::TransportError, ExecutionError, ExecutionResult, RequestSettings};
        use dapi_grpc::tonic::Status;

        let list = list_with_addresses(2).with_active_set_size(1);
        let failed = list.get_live_address().unwrap();

        let result: ExecutionResult<i32, TransportError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: TransportError::Grpc(Status::unavailable("node down")),
            retries: 0,
            address: Some(failed.clone()),
        });
        let settings = RequestSettings {
            ban_failed_address: Some(false),
            ..RequestSettings::default()
        }
        .finalize();
        crate::update_address_ban_status(&list, &result, &settings);

        assert!(
            !list
                .rotation
                .read()
                .unwrap()
                .active
                .iter()
                .any(|member| member.address == failed),
            "failed address must leave the rotation even when banning is disabled"
        );
        assert!(!list.is_banned(&failed), "banning stays disabled");
        let next = list.get_live_address().unwrap();
        assert_ne!(
            next, failed,
            "the next retry must select the available standby"
        );
        for _ in 0..5 {
            assert_eq!(
                list.get_live_address().unwrap(),
                next,
                "the replacement must remain sticky"
            );
        }
    }

    #[test]
    fn test_with_active_set_size_is_shared_across_clones_and_shrinks() {
        let list = list_with_addresses(10);

        // Fill the default-sized active set through the original handle.
        list.get_live_address().unwrap();
        assert_eq!(
            list.rotation.read().unwrap().active.len(),
            DEFAULT_ACTIVE_SET_SIZE
        );

        // Reconfiguring through a clone applies to the shared rotation.
        let _clone = list.clone().with_active_set_size(2);

        let distinct: std::collections::HashSet<String> = (0..20)
            .map(|_| list.get_live_address().unwrap().to_string())
            .collect();
        assert_eq!(
            distinct.len(),
            2,
            "shrunken size set through a clone must constrain every handle"
        );
    }

    #[test]
    fn test_with_active_set_size_max_uses_whole_list() {
        let list = list_with_addresses(3).with_active_set_size(usize::MAX);

        // Must not over-allocate or panic; effectively disables stickiness.
        let distinct: std::collections::HashSet<String> = (0..9)
            .map(|_| list.get_live_address().unwrap().to_string())
            .collect();
        assert_eq!(distinct.len(), 3, "all live addresses rotate");
    }

    #[test]
    fn test_ban_ladder_window_is_capped() {
        let mut status = AddressStatus::default();
        let base = Duration::from_secs(60);

        // Pre-cap, ban #27 overflowed `DateTime + Duration` and panicked.
        for _ in 0..40 {
            status.ban(&base);
        }

        let until = status.banned_until.expect("banned_until set");
        let window = until - chrono::Utc::now();
        assert!(
            window <= chrono::TimeDelta::from_std(MAX_BAN_PERIOD).unwrap(),
            "ban window must be capped at MAX_BAN_PERIOD"
        );
    }

    #[test]
    fn test_ban_for_huge_period_is_clamped() {
        let mut status = AddressStatus::default();

        // Pre-clamp this overflowed `DateTime + Duration` and panicked.
        status.ban_for(Duration::from_secs(u64::MAX), None);

        let until = status.banned_until.expect("banned_until set");
        let window = until - chrono::Utc::now();
        assert!(
            window <= chrono::TimeDelta::from_std(MAX_BAN_PERIOD).unwrap(),
            "advertised ban window must be clamped to MAX_BAN_PERIOD"
        );
    }

    #[test]
    fn should_cap_oversized_base_bans_without_poisoning_the_list() {
        for base in [Duration::from_secs(48 * 60 * 60), Duration::MAX] {
            let mut list = AddressList::with_settings(base);
            let address: Address = "http://127.0.0.1:3000".parse().unwrap();
            list.add(address.clone());
            list.ban(&address);
            let until = list.addresses.read().unwrap()[&address]
                .banned_until
                .unwrap();
            assert!(
                until - chrono::Utc::now() <= chrono::TimeDelta::from_std(MAX_BAN_PERIOD).unwrap()
            );
            assert!(list.get_live_address().is_none());
            list.unban(&address);
            assert_eq!(list.get_live_address(), Some(address));
        }
    }

    /// How long from now `address` is banned for, if it is.
    fn ban_left(list: &AddressList, address: &Address) -> Option<chrono::TimeDelta> {
        let now = chrono::Utc::now();
        list.addresses.read().unwrap()[address]
            .banned_until
            .filter(|until| *until > now)
            .map(|until| until - now)
    }

    /// Make the ban of `address` look as if it had run out.
    fn run_out_ban(list: &AddressList, address: &Address) {
        list.addresses
            .write()
            .unwrap()
            .get_mut(address)
            .expect("address in list")
            .banned_until = Some(chrono::Utc::now() - Duration::from_secs(1));
    }

    #[test]
    fn should_ban_the_only_address_that_fails_for_a_cause_each_time_it_does() {
        let list = list_with_addresses(3);
        let alone = list.get_live_addresses()[0].clone();
        let cause = [7; 32];

        assert!(!list.ban_unless_corroborated(&alone, cause, Some("made up".into())));
        let first = ban_left(&list, &alone).expect("banned");
        assert!(first > chrono::TimeDelta::seconds(55) && first <= chrono::TimeDelta::seconds(60));

        // Requests sent before the ban report the same failure: nothing changes.
        assert!(!list.ban_unless_corroborated(&alone, cause, Some("made up".into())));
        assert_eq!(
            list.ban_info().iter().map(|info| info.ban_count).max(),
            Some(1)
        );

        // It fails for the same cause again after the ban ran out: the next rung.
        run_out_ban(&list, &alone);
        assert!(!list.ban_unless_corroborated(&alone, cause, Some("made up".into())));
        let second = ban_left(&list, &alone).expect("banned again");
        assert!(second > chrono::TimeDelta::seconds(160), "{second}");
        assert_eq!(list.get_live_addresses().len(), 2);
    }

    #[test]
    fn should_not_ban_addresses_that_fail_for_the_same_cause() {
        let list = list_with_addresses(4);
        let addresses = list.get_live_addresses();
        let cause = [7; 32];

        assert!(!list.ban_unless_corroborated(&addresses[0], cause, Some("unknown".into())));
        assert!(ban_left(&list, &addresses[0]).is_some());

        // A second address fails for the same cause: neither is banned for it.
        assert!(list.ban_unless_corroborated(&addresses[1], cause, Some("unknown".into())));
        assert!(list.ban_unless_corroborated(&addresses[2], cause, Some("unknown".into())));
        assert!(list.ban_unless_corroborated(&addresses[0], cause, Some("unknown".into())));

        assert_eq!(list.get_live_addresses().len(), 4);
        let info = list.ban_info();
        assert!(
            info.iter()
                .all(|info| !info.banned && info.ban_count == 0 && info.reason.is_none()),
            "{info:#?}"
        );
    }

    /// Taking a ban back restores what the address had before it, not a clean record.
    #[test]
    fn should_give_the_first_address_back_the_status_it_had_before() {
        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();
        list.ban_with_reason(&addresses[0], Some("earlier failure".into()));
        run_out_ban(&list, &addresses[0]);

        assert!(!list.ban_unless_corroborated(&addresses[0], [7; 32], None));
        assert_eq!(list.addresses.read().unwrap()[&addresses[0]].ban_count, 2);
        assert!(list.ban_unless_corroborated(&addresses[1], [7; 32], None));

        let status = list.addresses.read().unwrap()[&addresses[0]].clone();
        assert_eq!(status.ban_count, 1);
        assert_eq!(status.ban_reason.as_deref(), Some("earlier failure"));
        assert!(status.is_live(chrono::Utc::now()));
    }

    /// A ban the first address got for something else after its report is not taken back.
    #[test]
    fn should_keep_a_later_ban_of_the_first_address_for_another_failure() {
        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();

        assert!(!list.ban_unless_corroborated(&addresses[0], [7; 32], None));
        list.ban_with_reason(&addresses[0], Some("does not answer".into()));
        assert!(list.ban_unless_corroborated(&addresses[1], [7; 32], None));

        let status = list.addresses.read().unwrap()[&addresses[0]].clone();
        assert_eq!(status.ban_count, 2);
        assert_eq!(status.ban_reason.as_deref(), Some("does not answer"));
        assert!(!status.is_live(chrono::Utc::now()));
    }

    /// An address removed from the list while its request was in flight is no witness.
    #[test]
    fn should_not_let_a_removed_address_corroborate_a_cause() {
        let mut list = list_with_addresses(2);
        let addresses = list.get_live_addresses();

        assert!(!list.ban_unless_corroborated(&addresses[0], [7; 32], None));
        list.remove(&addresses[1]);
        assert!(!list.ban_unless_corroborated(&addresses[1], [7; 32], None));

        assert!(
            ban_left(&list, &addresses[0]).is_some(),
            "the first stays banned"
        );
        // A listed second address still corroborates it.
        let third: Address = "http://127.0.0.1:3999".parse().unwrap();
        list.add(third.clone());
        assert!(list.ban_unless_corroborated(&third, [7; 32], None));
        assert!(ban_left(&list, &addresses[0]).is_none());
    }

    /// A report while the address holds a ban for another cause changes nothing, and taking
    /// the cause's ban back later does not take the other ban with it.
    #[test]
    fn should_never_take_back_a_ban_for_another_cause() {
        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();

        assert!(!list.ban_unless_corroborated(&addresses[0], [7; 32], None));
        // A health ban for something else, then the same cause again.
        run_out_ban(&list, &addresses[0]);
        list.ban_with_reason(&addresses[0], Some("does not answer".into()));
        assert!(!list.ban_unless_corroborated(&addresses[0], [7; 32], None));
        let status = list.addresses.read().unwrap()[&addresses[0]].clone();
        assert_eq!(status.ban_reason.as_deref(), Some("does not answer"));

        assert!(list.ban_unless_corroborated(&addresses[1], [7; 32], None));
        let status = list.addresses.read().unwrap()[&addresses[0]].clone();
        assert_eq!(status.ban_reason.as_deref(), Some("does not answer"));
        assert!(!status.is_live(chrono::Utc::now()));

        // The same once the other ban ran out and the cause banned the address again: what
        // is taken back is that last ban, not the one for the other cause before it.
        run_out_ban(&list, &addresses[0]);
        assert!(!list.ban_unless_corroborated(&addresses[0], [8; 32], None));
        assert!(list.ban_unless_corroborated(&addresses[1], [8; 32], None));
        let status = list.addresses.read().unwrap()[&addresses[0]].clone();
        assert_eq!(status.ban_reason.as_deref(), Some("does not answer"));
        assert!(status.is_live(chrono::Utc::now()));
    }

    /// One address names two causes, the second while the first one's ban runs. Both causes
    /// are then corroborated, in either order: the address ends up live both ways.
    #[test]
    fn should_leave_the_address_live_whichever_cause_is_corroborated_first() {
        for first_corroborated in [[1; 32], [2; 32]] {
            let list = list_with_addresses(2);
            let addresses = list.get_live_addresses();

            assert!(!list.ban_unless_corroborated(&addresses[0], [1; 32], None));
            assert!(!list.ban_unless_corroborated(&addresses[0], [2; 32], None));
            assert_eq!(list.addresses.read().unwrap()[&addresses[0]].ban_count, 1);

            let second_corroborated = if first_corroborated == [1; 32] {
                [2; 32]
            } else {
                [1; 32]
            };
            assert!(list.ban_unless_corroborated(&addresses[1], first_corroborated, None));
            assert!(list.ban_unless_corroborated(&addresses[1], second_corroborated, None));

            let status = list.addresses.read().unwrap()[&addresses[0]].clone();
            assert!(status.is_live(chrono::Utc::now()), "{first_corroborated:?}");
            assert_eq!(status.ban_count, 0, "{first_corroborated:?}");
        }
    }

    #[test]
    fn should_judge_each_cause_on_its_own() {
        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();

        assert!(!list.ban_unless_corroborated(&addresses[0], [1; 32], None));
        assert!(!list.ban_unless_corroborated(&addresses[1], [2; 32], None));

        assert!(list.get_live_addresses().is_empty());
    }

    #[test]
    fn should_share_the_remembered_causes_between_clones() {
        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();

        assert!(!list
            .clone()
            .ban_unless_corroborated(&addresses[0], [7; 32], None));
        assert!(list.ban_unless_corroborated(&addresses[1], [7; 32], None));

        assert_eq!(list.get_live_addresses().len(), 2);
    }

    #[test]
    fn should_forget_the_cause_reported_longest_ago() {
        let list = list_with_addresses(3);
        let addresses = list.get_live_addresses();

        assert!(!list.ban_unless_corroborated(&addresses[0], [0; 32], None));
        for cause in 1..=REMEMBERED_SHARED_CAUSES.get() as u8 {
            list.ban_unless_corroborated(&addresses[1], [cause; 32], None);
        }

        // The first cause is forgotten, so another address reporting it is a first again.
        assert!(!list.ban_unless_corroborated(&addresses[2], [0; 32], None));
        assert!(ban_left(&list, &addresses[0]).is_some());
        assert!(ban_left(&list, &addresses[2]).is_some());
    }

    #[test]
    fn should_not_ban_for_a_cause_an_address_that_left_the_list() {
        let list = list_with_addresses(1);
        let gone: Address = "http://127.0.0.1:9999".parse().unwrap();
        assert!(!list.ban_unless_corroborated(&gone, [7; 32], None));

        // It is not remembered as the first either.
        let listed = list.get_live_addresses()[0].clone();
        assert!(!list.ban_unless_corroborated(&listed, [7; 32], None));
        assert!(ban_left(&list, &listed).is_some());
    }

    #[test]
    fn test_address_list_get_live_address_returns_some_when_available() {
        let mut list = AddressList::new();
        list.add("http://127.0.0.1:3000".parse().unwrap());
        assert!(list.get_live_address().is_some());
    }

    #[test]
    fn test_address_list_into_iter() {
        let mut list = AddressList::new();
        list.add("http://127.0.0.1:3000".parse().unwrap());
        list.add("http://127.0.0.1:3001".parse().unwrap());

        let items: Vec<_> = list.into_iter().collect();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn test_address_list_with_settings() {
        let list = AddressList::with_settings(Duration::from_secs(120));
        assert!(list.is_empty());
    }

    #[test]
    fn test_address_list_default() {
        let list = AddressList::default();
        assert!(list.is_empty());
    }

    #[test]
    fn test_address_status_ban_with_reason_stores_reason() {
        let mut status = AddressStatus::default();
        assert!(status.ban_reason.is_none());

        status.ban_with_reason(
            &Duration::from_secs(60),
            Some("transport error".to_string()),
        );
        assert_eq!(status.ban_reason.as_deref(), Some("transport error"));
        assert!(status.is_banned());
    }

    #[test]
    fn test_address_status_ban_without_reason_is_none() {
        let mut status = AddressStatus::default();
        status.ban(&Duration::from_secs(60));
        assert!(status.ban_reason.is_none());
        assert!(status.is_banned());
    }

    #[test]
    fn test_address_status_unban_clears_reason() {
        let mut status = AddressStatus::default();
        status.ban_with_reason(&Duration::from_secs(60), Some("boom".to_string()));
        assert_eq!(status.ban_reason.as_deref(), Some("boom"));

        status.unban();
        assert!(status.ban_reason.is_none());
        assert!(!status.is_banned());
    }

    #[test]
    fn test_address_list_ban_with_reason_records_reason() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        assert!(list.ban_with_reason(&addr, Some("node down".to_string())));

        let info = list.ban_info();
        assert_eq!(info.len(), 1);
        let entry = &info[0];
        assert_eq!(entry.reason.as_deref(), Some("node down"));
        assert!(entry.banned);
        assert_eq!(entry.ban_count, 1);
        assert!(entry.banned_until.is_some());
    }

    #[test]
    fn test_address_list_ban_without_reason_records_none() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        assert!(list.ban(&addr));

        let info = list.ban_info();
        assert_eq!(info.len(), 1);
        assert!(info[0].reason.is_none());
        assert!(info[0].banned);
    }

    #[test]
    fn test_address_list_unban_clears_reason_in_ban_info() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        list.ban_with_reason(&addr, Some("oops".to_string()));
        assert!(list.unban(&addr));

        let info = list.ban_info();
        assert_eq!(info.len(), 1);
        let entry = &info[0];
        assert!(entry.reason.is_none());
        assert!(!entry.banned);
        assert_eq!(entry.ban_count, 0);
        assert!(entry.banned_until.is_none());
    }

    #[test]
    fn test_ban_info_reflects_unbanned_address() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        // Never banned: banned == false, no reason, ban_count == 0.
        let info = list.ban_info();
        assert_eq!(info.len(), 1);
        let entry = &info[0];
        assert!(!entry.banned);
        assert_eq!(entry.ban_count, 0);
        assert!(entry.banned_until.is_none());
        assert!(entry.reason.is_none());
        assert!(entry.uri.contains("127.0.0.1"));
    }

    #[test]
    fn test_ban_info_empty_list() {
        let list = AddressList::new();
        assert!(list.ban_info().is_empty());
    }

    #[test]
    fn test_address_status_ban_for_sets_exact_window_and_min_ban_count() {
        let mut status = AddressStatus::default();
        assert_eq!(status.ban_count, 0);
        assert!(status.banned_until.is_none());

        let before = chrono::Utc::now();
        status.ban_for(Duration::from_secs(45), Some("rate limited".into()));
        let after = chrono::Utc::now();

        // ban_count must be at least 1 so is_banned() / ban_info().banned are consistent.
        assert_eq!(status.ban_count, 1, "ban_for sets ban_count to max(0,1)=1");

        // banned_until should be roughly now + 45 s.
        let until = status.banned_until.expect("banned_until must be set");
        let lower = (until - before).num_milliseconds() as f64 / 1000.0;
        let upper = (until - after).num_milliseconds() as f64 / 1000.0;
        assert!(
            lower >= 44.9,
            "banned_until lower bound too short: {lower}s"
        );
        assert!(upper <= 45.1, "banned_until upper bound too long: {upper}s");
        assert_eq!(status.ban_reason.as_deref(), Some("rate limited"));
    }

    /// `ban_for` on a fresh node (ban_count = 0) raises ban_count to 1 (the
    /// ladder floor).  That means the *next* genuine health ban will escalate
    /// from position 1 (~163 s) instead of position 0 (~60 s).  This pins the
    /// documented side-effect so regressions are caught.
    #[test]
    fn test_ban_for_raises_fresh_node_to_ladder_floor() {
        let mut status = AddressStatus::default();
        assert_eq!(status.ban_count, 0, "starts clean");

        // Rate-limit ban on a never-before-banned node.
        status.ban_for(Duration::from_secs(10), Some("rl".into()));
        assert_eq!(
            status.ban_count, 1,
            "ban_for must raise ban_count 0 → 1 (ladder floor)"
        );

        // Subsequent genuine health failure must escalate from the floor (1),
        // yielding ~60 s × e^1 ≈ 163 s, NOT the first-rung ~60 s × e^0 = 60 s.
        let base = Duration::from_secs(60);
        let before = chrono::Utc::now();
        status.ban_with_reason(&base, None); // ban_count 1 → 2; window = 60s × e^1
        let after = chrono::Utc::now();
        assert_eq!(status.ban_count, 2);

        let until = status.banned_until.expect("banned_until set");
        let lo = (until - before).num_milliseconds() as f64 / 1000.0;
        let hi = (until - after).num_milliseconds() as f64 / 1000.0;
        let expected = 60.0_f64 * std::f64::consts::E; // ≈ 163 s
        assert!(
            lo >= expected - 0.5,
            "window lower {lo:.1}s < expected {expected:.1}s (should escalate from floor 1)"
        );
        assert!(
            hi <= expected + 0.5,
            "window upper {hi:.1}s > expected {expected:.1}s"
        );
    }

    #[test]
    fn test_address_status_ban_for_does_not_inflate_existing_ban_count() {
        // A node already health-banned (ban_count = 3) gets rate-limited.
        // ban_count must stay at 3, not grow to 4.
        let mut status = AddressStatus::default();
        let base = Duration::from_secs(60);
        status.ban_with_reason(&base, None); // → 1
        status.ban_with_reason(&base, None); // → 2
        status.ban_with_reason(&base, None); // → 3
        status.ban_for(Duration::from_secs(30), Some("rl".into()));
        assert_eq!(
            status.ban_count, 3,
            "ban_for must not inflate ban_count above its existing value"
        );
    }

    #[test]
    fn test_address_list_ban_for_returns_false_for_unknown() {
        let list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        assert!(!list.ban_for(&addr, Duration::from_secs(5), None));
    }

    #[test]
    fn test_address_list_ban_for_bans_known_address() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        assert!(list.ban_for(&addr, Duration::from_secs(60), Some("rl".into())));
        // The address must now be hidden from get_live_address.
        assert!(list.get_live_address().is_none());
        // ban_count is 1 (ban_for sets max(0,1)).
        let info = list.ban_info();
        assert_eq!(info.len(), 1);
        assert!(info[0].banned);
        assert_eq!(info[0].ban_count, 1);
    }

    /// After `ban_for`'s window expires the address re-enters rotation via
    /// `get_live_address`.  We verify both directions: the node is hidden during
    /// an active window, and becomes live once the window has passed.
    ///
    /// Window-expiry reinstatement is orthogonal to `unban()`: `get_live_address`
    /// reinstates a node purely on `banned_until < now` regardless of `ban_count`,
    /// so after expiry the node is live again while `is_banned()` (ban_count > 0)
    /// is still true.  This is a different path from `unban()`, which also zeroes
    /// `ban_count`.
    #[test]
    fn test_ban_for_address_re_enters_rotation_after_window_expires() {
        let mut list = AddressList::new();
        let addr: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(addr.clone());

        // Active 300-second window → node hidden.
        assert!(list.ban_for(&addr, Duration::from_secs(300), Some("rl".into())));
        assert!(
            list.get_live_address().is_none(),
            "node must be hidden during active ban window"
        );

        // Simulate window expiry by back-dating banned_until — do NOT touch ban_count.
        {
            let mut guard = list.addresses.write().unwrap();
            let status = guard.get_mut(&addr).expect("addr must be in list");
            status.banned_until = Some(chrono::Utc::now() - Duration::from_secs(1));
        }

        // After window expiry the node must re-enter rotation …
        assert!(
            list.get_live_address().is_some(),
            "address must re-enter rotation after ban window expires"
        );
        // … but ban_count is still > 0, so is_banned() remains true.
        // This distinguishes window-expiry from an explicit unban().
        assert!(
            list.is_banned(&addr),
            "is_banned() must still be true after window expiry (ban_count not reset)"
        );
    }

    /// How long from now `address` is banned for.
    fn banned_for(list: &AddressList, address: &Address) -> chrono::TimeDelta {
        list.addresses.read().unwrap()[address]
            .banned_until
            .expect("banned_until set")
            - chrono::Utc::now()
    }

    /// Make the ban of `address` look expired, as if its window had passed.
    fn expire_ban(list: &AddressList, address: &Address) {
        list.addresses
            .write()
            .unwrap()
            .get_mut(address)
            .expect("address in list")
            .banned_until = Some(chrono::Utc::now() - Duration::from_secs(1));
    }

    #[test]
    fn should_only_set_a_node_aside_when_no_node_answered_before_it() {
        let list = list_with_addresses(3);
        let addresses = list.get_live_addresses();
        let retry_period = chrono::TimeDelta::from_std(UNANSWERED_RETRY_PERIOD).unwrap();

        // No node has answered yet: the client may have started without a network.
        assert!(list.ban_unanswered(&addresses[0], Some("no answer".into())));
        assert!(banned_for(&list, &addresses[0]) <= retry_period);

        // A node answers, and the next attempt gets no answer: the ladder.
        list.note_answer();
        assert!(list.ban_unanswered(&addresses[1], Some("no answer".into())));
        assert!(banned_for(&list, &addresses[1]) > chrono::TimeDelta::seconds(55));

        // That attempt used up the answer: the one after it is set aside again.
        assert!(list.ban_unanswered(&addresses[2], Some("no answer".into())));
        assert!(banned_for(&list, &addresses[2]) <= retry_period);
        assert_eq!(
            list.ban_info()
                .iter()
                .map(|info| info.ban_count)
                .collect::<Vec<_>>(),
            vec![1, 1, 1],
            "setting a node aside does not move it up the ladder"
        );
        assert!(list.get_live_address().is_none());
    }

    /// The last live node is never banned on the ladder for giving no answer: no other node
    /// is left to ask, so the ban would only lock the client out.
    #[test]
    fn should_only_set_the_last_live_node_aside() {
        let retry_period = chrono::TimeDelta::from_std(UNANSWERED_RETRY_PERIOD).unwrap();

        let single = list_with_addresses(1);
        let only = single.get_live_addresses()[0].clone();
        single.note_answer();
        assert!(single.ban_unanswered(&only, None));
        assert!(banned_for(&single, &only) <= retry_period);

        let list = list_with_addresses(2);
        let addresses = list.get_live_addresses();
        list.ban(&addresses[0]);
        list.note_answer();
        assert!(list.ban_unanswered(&addresses[1], None));
        assert!(banned_for(&list, &addresses[1]) <= retry_period);
        assert!(
            banned_for(&list, &addresses[0]) > chrono::TimeDelta::seconds(55),
            "a ban for another failure is not touched"
        );
    }

    /// A base ban period under the retry period is not lengthened.
    #[test]
    fn should_set_a_node_aside_for_no_longer_than_the_base_ban_period() {
        let mut list = AddressList::with_settings(Duration::from_millis(100));
        let address: Address = "http://127.0.0.1:3000".parse().unwrap();
        list.add(address.clone());

        assert!(list.ban_unanswered(&address, None));

        assert!(banned_for(&list, &address) <= chrono::TimeDelta::milliseconds(100));
    }

    /// A node that is down while the others answer climbs the ladder as before.
    #[test]
    fn should_climb_the_ladder_for_a_node_that_stays_unanswered_between_answers() {
        let list = list_with_addresses(2);
        let down = list.get_live_addresses()[0].clone();

        for rung in 0..3 {
            list.note_answer();
            assert!(list.ban_unanswered(&down, None));
            let expected = 60.0 * (rung as f64).exp();
            let window = banned_for(&list, &down).num_milliseconds() as f64 / 1000.0;
            assert!(
                (window - expected).abs() < 1.0,
                "ban #{} is {window}s, expected {expected}s",
                rung + 1
            );
            expire_ban(&list, &down);
        }
    }

    #[test]
    fn should_leave_a_running_ban_as_it_is_for_an_unanswered_attempt() {
        let list = list_with_addresses(3);
        let addresses = list.get_live_addresses();

        // A ban the node advertised must not be cut short by a request sent before it.
        list.ban_for(
            &addresses[0],
            Duration::from_secs(300),
            Some("rate limited".into()),
        );
        list.note_answer();
        assert!(list.ban_unanswered(&addresses[0], Some("no answer".into())));

        let info = list
            .ban_info()
            .into_iter()
            .find(|info| info.uri == addresses[0].to_string())
            .expect("address in list");
        assert_eq!(info.reason.as_deref(), Some("rate limited"));
        assert_eq!(info.ban_count, 1);
        assert!(banned_for(&list, &addresses[0]) > chrono::TimeDelta::seconds(295));

        // The attempt got no answer all the same, so it used up the answer before it: the
        // next node that gives none is not held to account for an answer that old.
        assert!(list.ban_unanswered(&addresses[1], None));
        assert!(
            banned_for(&list, &addresses[1])
                <= chrono::TimeDelta::from_std(UNANSWERED_RETRY_PERIOD).unwrap()
        );
    }

    #[test]
    fn should_not_ban_an_unanswered_address_that_left_the_list() {
        let list = list_with_addresses(2);
        let gone: Address = "http://127.0.0.1:9999".parse().unwrap();
        list.note_answer();
        assert!(!list.ban_unanswered(&gone, None));

        // Its attempt got no answer either, and used up the answer before it.
        let listed = list.get_live_addresses()[0].clone();
        assert!(list.ban_unanswered(&listed, None));
        assert!(
            banned_for(&list, &listed)
                <= chrono::TimeDelta::from_std(UNANSWERED_RETRY_PERIOD).unwrap()
        );
    }

    /// Invariant 1 at the ladder source: the exponential ban window is
    /// `base × e^ban_count`, `ban_count` incrementing on each ban. This pins the
    /// exact formula independently of the `update_address_ban_status` entrypoint.
    #[test]
    fn test_ban_ladder_windows_match_exponential_formula() {
        let mut status = AddressStatus::default();
        let base_secs = 60.0_f64;
        let base = Duration::from_secs(60);

        for n in 0..3usize {
            // coefficient uses ban_count BEFORE this ban (== n here).
            let before = chrono::Utc::now();
            status.ban(&base);
            let after = chrono::Utc::now();

            assert_eq!(status.ban_count, n + 1, "ban_count must increment");
            let period = base_secs * (n as f64).exp();
            let banned_until = status.banned_until.expect("banned_until is set");
            let lower = (banned_until - before).num_milliseconds() as f64 / 1000.0;
            let upper = (banned_until - after).num_milliseconds() as f64 / 1000.0;
            assert!(
                lower >= period - 0.05,
                "ban #{} window lower bound {lower}s < expected {period}s",
                n + 1
            );
            assert!(
                upper <= period + 0.05,
                "ban #{} window upper bound {upper}s > expected {period}s",
                n + 1
            );
        }
    }
}
