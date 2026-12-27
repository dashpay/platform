use crate::execution::validation::state_transition::authorization::ResolvedKeys;
use dpp::consensus::ConsensusError;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dpp::identity::identity_nonce::{validate_identity_nonce_update, validate_new_identity_nonce};
use dpp::platform_value::Identifier;

use crate::error::execution::ExecutionError;

// Node-local resource controls, not consensus limits. Weighted permits bound
// concurrent proof verification, while ordinary inactive-entry LRU eviction
// bounds identity-cache memory without imposing a separate newcomer quota.
// Cached successes perform no proof work.
const MAX_TRACKED_IDENTITIES: usize = 4_096;
/// Wait before another verification may start for a nonce that has had one.
const IDENTITY_NONCE_BASE_COOLDOWN: Duration = Duration::from_secs(60);
/// The wait doubles per started verification, this many times: 60 s up to 3,840 s.
const IDENTITY_NONCE_MAX_COOLDOWN_DOUBLINGS: u32 = 6;

// Tenderdash can silently evict a pair. Recheck renews successful reservations,
// while a failed proof may only hold a replay key for one short cooldown.
const SPLIT_RESERVATION_LIFETIME: Duration = Duration::from_secs(300);
const SPLIT_PROOF_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Default)]
struct SplitAdmissions {
    version: u32,
    keys: HashMap<[u8; 32], ResolvedKeys>,
    order: VecDeque<[u8; 32]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VerifiedIdentityProof {
    transaction_hash: [u8; 32],
    protocol_version: u32,
}

#[derive(Debug, Clone, Copy)]
enum SplitDeadline {
    Reservation(Instant),
    Cooldown { until: Instant, has_legacy: bool },
}

#[derive(Debug, Clone, Copy)]
struct NonceAttempt {
    /// The exact transaction whose proof last verified; reused without proof work.
    verified: Option<VerifiedIdentityProof>,
    /// A failed split proof can coexist with an earlier verified legacy hash.
    split_deadline: Option<SplitDeadline>,
    /// Clearing a spent split cooldown must leave split retries eligible even
    /// if the first request after expiry was refused by the legacy backoff.
    split_retry_ready: bool,
    /// Verifications started for this nonce (at least 1, saturating).
    started: u32,
    /// When the latest one started.
    last_started: Instant,
    /// Id of the latest one.
    last_attempt: u64,
}

#[derive(Debug)]
struct IdentityNonceAttempts {
    protocol_version: u32,
    committed_nonce: Option<u64>,
    /// History per nonce. Pruned when committed state stops admitting the nonce.
    attempted_nonces: BTreeMap<u64, NonceAttempt>,
    /// Nonces whose verification still holds a permit, with its id. Never pruned:
    /// only the permit's `Drop` removes an entry.
    active: BTreeMap<u64, u64>,
    last_access: Instant,
}

#[derive(Default)]
struct IdentityNonceCache {
    // Invalid signatures are attributable only to these exact bytes.
    rejected: HashMap<(u32, [u8; 32]), (Instant, ConsensusError)>,
    identities: HashMap<[u8; 32], IdentityNonceAttempts>,
    next_attempt: u64,
    #[cfg(test)]
    clock_advance: Duration,
}

impl IdentityNonceCache {
    fn now(&self) -> Instant {
        let now = Instant::now();
        #[cfg(test)]
        let now = now + self.clock_advance;
        now
    }
}

#[derive(Clone, Copy)]
enum ProofRequest {
    Legacy(usize),
    Split(usize),
    CachedSplit,
}

#[derive(Debug)]
pub(crate) enum IdentityNonceRefusal {
    /// No proof capacity, no evictable tracking slot, a stale protocol view, or a
    /// verification for this nonce that still holds its permit or split replay key.
    Busy,
    /// A verification for this nonce started too recently.
    Cooldown {
        retry_after: Duration,
        started: u32,
        previously_verified: bool,
    },
}

impl From<IdentityNonceRefusal> for ExecutionError {
    fn from(refusal: IdentityNonceRefusal) -> Self {
        match refusal {
            IdentityNonceRefusal::Busy => ExecutionError::CheckTxProofVerificationBusy,
            IdentityNonceRefusal::Cooldown {
                retry_after,
                started,
                previously_verified,
            } => {
                let retry_after_secs = retry_after
                    .as_secs()
                    .saturating_add(u64::from(retry_after.subsec_nanos() > 0))
                    .max(1);
                ExecutionError::CheckTxIdentityNonceCooldown {
                    retry_after_secs,
                    started,
                    previously_verified,
                }
            }
        }
    }
}

/// Node-local admission control for expensive proof verification in CheckTx.
///
/// Consensus block processing deliberately does not use this limiter, so
/// public mempool work cannot reserve all proof-verification capacity needed
/// by proposal validation and finalization.
pub struct CheckTxProofVerifier {
    in_flight_weight: AtomicUsize,
    limit: usize,
    identity_cache_limit: usize,
    identity_nonce_attempts: Mutex<IdentityNonceCache>,
    split_admissions: Mutex<SplitAdmissions>,
}

impl Default for CheckTxProofVerifier {
    fn default() -> Self {
        let available_cores = std::thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(1);
        let limit = (available_cores / 4).clamp(1, 4);
        Self::new(limit)
    }
}

pub(crate) enum IdentityProofVerification<'a> {
    Cached,
    Required(CheckTxProofVerifierPermit<'a>),
}

fn identity_nonce_cooldown(started: u32) -> Duration {
    let doublings = started
        .saturating_sub(1)
        .min(IDENTITY_NONCE_MAX_COOLDOWN_DOUBLINGS);
    IDENTITY_NONCE_BASE_COOLDOWN * (1u32 << doublings)
}

impl CheckTxProofVerifier {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            in_flight_weight: AtomicUsize::new(0),
            limit: limit.max(1),
            identity_cache_limit: MAX_TRACKED_IDENTITIES,
            identity_nonce_attempts: Mutex::new(IdentityNonceCache::default()),
            split_admissions: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_split_expiry(&self, key: [u8; 32], nonce: u64, deadline: Instant) -> Instant {
        self.identity_nonce_attempts
            .lock()
            .unwrap()
            .identities
            .get_mut(&key)
            .and_then(|attempts| attempts.attempted_nonces.get_mut(&nonce))
            .and_then(|attempt| match &mut attempt.split_deadline {
                Some(SplitDeadline::Reservation(expires)) => {
                    Some(std::mem::replace(expires, deadline))
                }
                _ => None,
            })
            .expect("existing split reservation")
    }

    #[cfg(test)]
    pub(crate) fn evict_split_admission(&self, id: [u8; 32], version: u32) {
        assert!(self.admitted_keys(id, version).is_some());
        for index in 0..self.identity_cache_limit {
            let mut other = [0; 32];
            other[..8].copy_from_slice(&(index as u64).to_le_bytes());
            self.admit_split(other, ResolvedKeys::default(), version);
        }
        assert!(self.admitted_keys(id, version).is_none());
    }

    pub(crate) fn admitted_keys(&self, id: [u8; 32], version: u32) -> Option<ResolvedKeys> {
        let cache = self
            .split_admissions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.version != version {
            return None;
        }
        cache.keys.get(&id).copied()
    }

    pub(crate) fn admit_split(&self, id: [u8; 32], keys: ResolvedKeys, version: u32) {
        let mut cache = self
            .split_admissions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.version > version {
            return;
        }
        if cache.version != version {
            *cache = SplitAdmissions {
                version,
                ..Default::default()
            };
        }
        if cache.keys.insert(id, keys).is_none() {
            cache.order.push_back(id);
            if cache.keys.len() > self.identity_cache_limit {
                if let Some(oldest) = cache.order.pop_front() {
                    cache.keys.remove(&oldest);
                }
            }
        }
    }

    /// Extend only a live split reservation verified for this exact pair and version.
    pub(crate) fn renew_verified_split(
        &self,
        key: [u8; 32],
        nonce: u64,
        id: [u8; 32],
        version: u32,
    ) -> bool {
        let mut cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = cache.now();
        let Some(attempt) = cache
            .identities
            .get_mut(&key)
            .and_then(|attempts| attempts.attempted_nonces.get_mut(&nonce))
        else {
            return false;
        };
        let proof = VerifiedIdentityProof {
            transaction_hash: id,
            protocol_version: version,
        };
        let Some(SplitDeadline::Reservation(expires)) = &mut attempt.split_deadline else {
            return false;
        };
        if attempt.verified != Some(proof) || now >= *expires {
            return false;
        }
        let Some(deadline) = now.checked_add(SPLIT_RESERVATION_LIFETIME) else {
            return false;
        };
        *expires = deadline;
        true
    }

    /// A failed recheck can release only this exact successful pair. Neither
    /// malformed copies nor other attempts on the same nonce can evict it.
    pub(crate) fn release_split(&self, key: [u8; 32], nonce: u64, id: [u8; 32], version: u32) {
        let mut cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(attempts) = cache.identities.get_mut(&key) {
            let proof = VerifiedIdentityProof {
                transaction_hash: id,
                protocol_version: version,
            };
            if attempts.attempted_nonces.get(&nonce).is_some_and(|a| {
                matches!(a.split_deadline, Some(SplitDeadline::Reservation(_)))
                    && a.verified == Some(proof)
            }) {
                attempts.attempted_nonces.remove(&nonce);
            }
        }
    }

    pub(crate) fn try_acquire(
        &self,
        action_count: usize,
    ) -> Option<CheckTxProofVerifierPermit<'_>> {
        let weight = action_count.max(1).div_ceil(2).min(self.limit);
        let mut current = self.in_flight_weight.load(Ordering::Acquire);
        loop {
            if current.saturating_add(weight) > self.limit {
                return None;
            }
            match self.in_flight_weight.compare_exchange_weak(
                current,
                current + weight,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(CheckTxProofVerifierPermit {
                        verifier: self,
                        weight,
                        identity: None,
                        previous: None,
                        split_verified: None,
                    })
                }
                Err(observed) => current = observed,
            }
        }
    }

    /// Reuse an exact, previously successful proof without consuming capacity.
    /// The caller must still validate current signatures, nonce, state and fees
    /// before using this cache. Once a legacy verification starts for `(identity_id, nonce)`,
    /// other bytes or retries after failure wait out a doubling cooldown (capped
    /// at 64 minutes) and concurrent attempts are excluded while an earlier permit
    /// is still held. Inactive LRU eviction can reopen a slot, but every new
    /// verification must still acquire a weighted concurrent proof permit. A completed
    /// split attempt instead reserves the nonce until its own deadline.
    pub(crate) fn try_acquire_identity_nonce(
        &self,
        identity_id: [u8; 32],
        committed_nonce: Option<u64>,
        nonce: u64,
        transaction_hash: [u8; 32],
        action_count: usize,
        protocol_version: u32,
    ) -> Result<IdentityProofVerification<'_>, IdentityNonceRefusal> {
        self.try_acquire_identity_nonce_with_clock(
            identity_id,
            committed_nonce,
            nonce,
            VerifiedIdentityProof {
                transaction_hash,
                protocol_version,
            },
            ProofRequest::Legacy(action_count),
            IdentityNonceCache::now,
        )
    }

    /// A first-time split check has no pending actions only on an exact,
    /// version-matched admission hit. It still needs an exclusive nonce.
    pub(crate) fn try_acquire_split_identity_nonce(
        &self,
        identity_id: [u8; 32],
        committed_nonce: Option<u64>,
        nonce: u64,
        transaction_hash: [u8; 32],
        pending_actions: Option<usize>,
        protocol_version: u32,
    ) -> Result<IdentityProofVerification<'_>, IdentityNonceRefusal> {
        self.try_acquire_identity_nonce_with_clock(
            identity_id,
            committed_nonce,
            nonce,
            VerifiedIdentityProof {
                transaction_hash,
                protocol_version,
            },
            pending_actions.map_or(ProofRequest::CachedSplit, ProofRequest::Split),
            IdentityNonceCache::now,
        )
    }

    pub(crate) fn rejected_split(&self, hash: [u8; 32], version: u32) -> Option<ConsensusError> {
        let cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (at, error) = cache.rejected.get(&(version, hash))?;
        (cache.now().saturating_duration_since(*at) < SPLIT_RESERVATION_LIFETIME)
            .then(|| error.clone())
    }

    pub(crate) fn reject_split(&self, hash: [u8; 32], version: u32, error: ConsensusError) {
        let mut cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = cache.now();
        let key = (version, hash);
        if cache.rejected.len() >= self.identity_cache_limit && !cache.rejected.contains_key(&key) {
            cache.rejected.retain(|_, (at, _)| {
                now.saturating_duration_since(*at) < SPLIT_RESERVATION_LIFETIME
            });
            if cache.rejected.len() >= self.identity_cache_limit {
                if let Some(oldest) = cache
                    .rejected
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(key, _)| *key)
                {
                    cache.rejected.remove(&oldest);
                }
            }
        }
        cache.rejected.insert(key, (now, error));
    }

    #[cfg(test)]
    fn try_acquire_identity_nonce_at(
        &self,
        identity_id: [u8; 32],
        committed_nonce: Option<u64>,
        nonce: u64,
        proof: VerifiedIdentityProof,
        action_count: usize,
        now: Instant,
    ) -> Result<IdentityProofVerification<'_>, IdentityNonceRefusal> {
        self.try_acquire_identity_nonce_with_clock(
            identity_id,
            committed_nonce,
            nonce,
            proof,
            ProofRequest::Legacy(action_count),
            |_| now,
        )
    }

    fn try_acquire_identity_nonce_with_clock(
        &self,
        identity_id: [u8; 32],
        committed_nonce: Option<u64>,
        nonce: u64,
        proof: VerifiedIdentityProof,
        request: ProofRequest,
        clock: impl FnOnce(&IdentityNonceCache) -> Instant,
    ) -> Result<IdentityProofVerification<'_>, IdentityNonceRefusal> {
        let identifier = Identifier::new(identity_id);
        let nonce_valid = |attempted| {
            committed_nonce
                .map(|committed| validate_identity_nonce_update(committed, attempted, identifier))
                .unwrap_or_else(|| validate_new_identity_nonce(attempted, identifier))
                .is_valid()
        };
        // Also enforce the finite nonce window here so every insertion preserves
        // the memory bound, independently of the caller's admission checks.
        if !nonce_valid(nonce) {
            return Err(IdentityNonceRefusal::Busy);
        }
        let mut cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = clock(&cache);
        if let Some(attempts) = cache.identities.get_mut(&identity_id) {
            if proof.protocol_version < attempts.protocol_version {
                return Err(IdentityNonceRefusal::Busy);
            }
            if proof.protocol_version > attempts.protocol_version {
                if !attempts.active.is_empty() {
                    return Err(IdentityNonceRefusal::Busy);
                }
                // A new active protocol may change proof rules. Reverify once
                // under that version; stale callers cannot toggle back and
                // repeatedly reopen the old nonce window.
                attempts.protocol_version = proof.protocol_version;
                attempts.attempted_nonces.clear();
            }
            if attempts.committed_nonce != committed_nonce {
                attempts
                    .attempted_nonces
                    .retain(|attempted, _| nonce_valid(*attempted));
                attempts.committed_nonce = committed_nonce;
            }
            let legacy = matches!(request, ProofRequest::Legacy(_));
            let active = attempts.active.contains_key(&nonce);
            if !legacy && active {
                return Err(IdentityNonceRefusal::Busy);
            }
            if let Some(entry) = attempts.attempted_nonces.get_mut(&nonce) {
                if matches!(entry.split_deadline, Some(SplitDeadline::Cooldown { until, has_legacy: true }) if now >= until)
                {
                    entry.split_deadline = None;
                    entry.split_retry_ready = true;
                }
                match entry.split_deadline {
                    Some(SplitDeadline::Reservation(expires)) if now >= expires => {
                        attempts.attempted_nonces.remove(&nonce);
                    }
                    _ if legacy && entry.verified == Some(proof) => {
                        if let Some(SplitDeadline::Reservation(expires)) = &mut entry.split_deadline
                        {
                            *expires = now
                                .checked_add(SPLIT_RESERVATION_LIFETIME)
                                .unwrap_or(*expires);
                        }
                        attempts.last_access = now;
                        return Ok(IdentityProofVerification::Cached);
                    }
                    Some(SplitDeadline::Cooldown { until, .. }) if now >= until => {
                        attempts.attempted_nonces.remove(&nonce);
                    }
                    Some(SplitDeadline::Cooldown { .. }) => return Err(IdentityNonceRefusal::Busy),
                    _ if entry.verified == Some(proof) => {}
                    Some(SplitDeadline::Reservation(_)) => return Err(IdentityNonceRefusal::Busy),
                    None if !legacy && entry.split_retry_ready => {}
                    None => {
                        let wait = identity_nonce_cooldown(entry.started);
                        let elapsed = now.saturating_duration_since(entry.last_started);
                        if elapsed < wait {
                            // Refused repeats do not refresh `last_access` or extend the cooldown.
                            return Err(IdentityNonceRefusal::Cooldown {
                                retry_after: wait - elapsed,
                                started: entry.started,
                                previously_verified: entry.verified.is_some(),
                            });
                        }
                    }
                }
            }
            if active {
                return Err(IdentityNonceRefusal::Busy);
            }
        }

        // Reject busy work or an all-active cache without mutating history or
        // reserving a nonce. The temporary permit is not identity-bound yet.
        let permit = match request {
            ProofRequest::Legacy(count) | ProofRequest::Split(count) => {
                Some(self.try_acquire(count).ok_or(IdentityNonceRefusal::Busy)?)
            }
            ProofRequest::CachedSplit => None,
        };
        let victim = if !cache.identities.contains_key(&identity_id)
            && cache.identities.len() >= self.identity_cache_limit
        {
            Some(
                cache
                    .identities
                    .iter()
                    .filter(|(_, attempts)| attempts.active.is_empty())
                    .min_by_key(|(_, attempts)| attempts.last_access)
                    .map(|(id, _)| *id)
                    .ok_or(IdentityNonceRefusal::Busy)?,
            )
        } else {
            None
        };
        if let Some(victim) = victim {
            cache.identities.remove(&victim);
        }
        let attempt_id = cache.next_attempt;
        cache.next_attempt = cache.next_attempt.wrapping_add(1);
        let attempts =
            cache
                .identities
                .entry(identity_id)
                .or_insert_with(|| IdentityNonceAttempts {
                    protocol_version: proof.protocol_version,
                    committed_nonce,
                    attempted_nonces: BTreeMap::new(),
                    active: BTreeMap::new(),
                    last_access: now,
                });
        attempts.last_access = now;
        let initial = NonceAttempt {
            verified: None,
            split_deadline: None,
            split_retry_ready: false,
            started: 1,
            last_started: now,
            last_attempt: attempt_id,
        };
        let Some(mut permit) = permit else {
            let expires = now
                .checked_add(SPLIT_RESERVATION_LIFETIME)
                .ok_or(IdentityNonceRefusal::Busy)?;
            let entry = attempts.attempted_nonces.entry(nonce).or_insert(initial);
            entry.verified = Some(proof);
            entry.split_deadline = Some(SplitDeadline::Reservation(expires));
            entry.split_retry_ready = false;
            return Ok(IdentityProofVerification::Cached);
        };
        attempts
            .attempted_nonces
            .entry(nonce)
            .and_modify(|entry| {
                // A pending split proof may reverify its own reservation. Only
                // legacy history survives a failed attempt beyond the cooldown.
                permit.previous = entry.split_deadline.is_none().then_some(*entry);
                entry.split_deadline = None;
                entry.split_retry_ready = false;
                entry.started = entry.started.saturating_add(1);
                entry.last_started = now;
                entry.last_attempt = attempt_id;
            })
            .or_insert(initial);
        attempts.active.insert(nonce, attempt_id);
        permit.identity = Some((identity_id, nonce, proof, attempt_id));
        if matches!(request, ProofRequest::Split(_)) {
            permit.bound_split_lifetime();
        }
        Ok(IdentityProofVerification::Required(permit))
    }

    #[cfg(test)]
    pub(crate) fn age_identity_nonce_attempts(&self, by: Duration) {
        let mut cache = self
            .identity_nonce_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.clock_advance = cache.clock_advance.saturating_add(by);
    }
}

pub(crate) struct CheckTxProofVerifierPermit<'a> {
    verifier: &'a CheckTxProofVerifier,
    weight: usize,
    identity: Option<([u8; 32], u64, VerifiedIdentityProof, u64)>,
    previous: Option<NonceAttempt>,
    split_verified: Option<Cell<bool>>,
}

impl CheckTxProofVerifierPermit<'_> {
    fn bound_split_lifetime(&mut self) {
        self.split_verified = Some(Cell::new(false));
    }

    /// Record success only after Halo 2 verification of this exact transaction
    /// at this protocol version.
    /// A split permit publishes success and its expiry together on drop. Dropping
    /// it unmarked starts the failure cooldown. Legacy success is visible immediately.
    pub(crate) fn mark_verified(&self) {
        if let Some(verified) = &self.split_verified {
            verified.set(true);
            return;
        }
        if let Some((identity_id, nonce, proof, attempt_id)) = self.identity {
            let mut cache = self
                .verifier
                .identity_nonce_attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(attempt) = cache
                .identities
                .get_mut(&identity_id)
                .and_then(|attempts| attempts.attempted_nonces.get_mut(&nonce))
            {
                if attempt.last_attempt == attempt_id {
                    attempt.verified = Some(proof);
                }
            }
        }
    }
}

impl Drop for CheckTxProofVerifierPermit<'_> {
    fn drop(&mut self) {
        if let Some((identity_id, nonce, proof, attempt_id)) = self.identity {
            let mut cache = self
                .verifier
                .identity_nonce_attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = cache.now();
            let removed = cache.identities.get_mut(&identity_id).and_then(|attempts| {
                match attempts.active.get(&nonce) {
                    Some(&active_id) if active_id == attempt_id => {
                        if let (Some(verified), Some(entry)) = (
                            &self.split_verified,
                            attempts.attempted_nonces.get_mut(&nonce),
                        ) {
                            if entry.last_attempt == attempt_id {
                                entry.split_deadline = if verified.get() {
                                    entry.verified = Some(proof);
                                    now.checked_add(SPLIT_RESERVATION_LIFETIME)
                                        .map(SplitDeadline::Reservation)
                                } else {
                                    // A failed split attempt temporarily blocks retries, but
                                    // neither resets nor advances the legacy backoff.
                                    if let Some(previous) = self.previous {
                                        *entry = previous;
                                    }
                                    now.checked_add(SPLIT_PROOF_COOLDOWN).map(|until| {
                                        SplitDeadline::Cooldown {
                                            until,
                                            has_legacy: self.previous.is_some(),
                                        }
                                    })
                                };
                            }
                        }
                        attempts.active.remove(&nonce)
                    }
                    _ => None,
                }
            });
            debug_assert!(
                removed.is_some(),
                "proof verifier active identity nonce missing on permit drop"
            );
        }
        let previous = self
            .verifier
            .in_flight_weight
            .fetch_sub(self.weight, Ordering::AcqRel);
        debug_assert!(
            previous >= self.weight,
            "proof verifier permit counter underflow"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn should_replace_a_legacy_attempt_with_a_split_reservation_after_cooldown() {
        for verified in [true, false] {
            let verifier = CheckTxProofVerifier::new(1);
            let key = [1; 32];
            let acquire =
                |id| verifier.try_acquire_split_identity_nonce(key, None, 1, [id; 32], Some(1), 16);
            let IdentityProofVerification::Required(legacy) = verifier
                .try_acquire_identity_nonce(key, None, 1, [1; 32], 1, 16)
                .unwrap()
            else {
                panic!("fresh legacy attempt")
            };
            legacy.mark_verified();
            drop(legacy);
            assert!(matches!(
                acquire(2),
                Err(IdentityNonceRefusal::Cooldown { .. })
            ));
            verifier.age_identity_nonce_attempts(IDENTITY_NONCE_BASE_COOLDOWN);
            let IdentityProofVerification::Required(split) = acquire(2).unwrap() else {
                panic!("first split attempt")
            };
            if verified {
                split.mark_verified();
            }
            drop(split);
            verifier.release_split(key, 1, [3; 32], 16);
            verifier.release_split(key, 1, [2; 32], 17);
            assert!(matches!(acquire(3), Err(IdentityNonceRefusal::Busy)));
            let lifetime = if verified {
                SPLIT_RESERVATION_LIFETIME
            } else {
                SPLIT_PROOF_COOLDOWN
            };
            verifier.age_identity_nonce_attempts(lifetime - Duration::from_secs(1));
            assert!(matches!(acquire(3), Err(IdentityNonceRefusal::Busy)));
            verifier.age_identity_nonce_attempts(Duration::from_secs(1));
            assert!(!verifier.renew_verified_split(key, 1, [2; 32], 16));
            assert!(matches!(
                acquire(3),
                Ok(IdentityProofVerification::Required(_))
            ));
        }
    }

    #[test]
    fn should_preserve_recent_split_rejections_at_capacity() {
        let mut verifier = CheckTxProofVerifier::new(1);
        verifier.identity_cache_limit = 2;
        let error = InvalidShieldedProofError::new("bad proof".to_owned());
        for id in 1..=3 {
            verifier.reject_split([id; 32], 16, error.clone().into());
            verifier.age_identity_nonce_attempts(Duration::from_secs(1));
        }
        assert!(verifier.rejected_split([1; 32], 16).is_none());
        assert!(verifier.rejected_split([2; 32], 16).is_some());
        assert!(verifier.rejected_split([3; 32], 16).is_some());
        verifier.reject_split([3; 32], 16, error.into());
        assert!(verifier.rejected_split([2; 32], 16).is_some());
    }

    #[test]
    fn should_expire_split_failures_and_successes_and_only_release_the_matching_id() {
        for verified in [true, false] {
            let verifier = CheckTxProofVerifier::new(1);
            let acquire = |id, now| {
                verifier.try_acquire_identity_nonce_at(
                    [7; 32],
                    None,
                    1,
                    VerifiedIdentityProof {
                        transaction_hash: [id; 32],
                        protocol_version: 1,
                    },
                    1,
                    now,
                )
            };
            let IdentityProofVerification::Required(mut permit) =
                acquire(1, Instant::now()).unwrap()
            else {
                panic!("fresh nonce")
            };
            permit.bound_split_lifetime();
            assert!(!verifier.renew_verified_split([7; 32], 1, [1; 32], 1));
            if verified {
                permit.mark_verified();
            }
            drop(permit);
            assert!(!verifier.renew_verified_split([7; 32], 1, [1; 32], 2));
            assert!(!verifier.renew_verified_split([7; 32], 1, [2; 32], 1));
            assert_eq!(
                verifier.renew_verified_split([7; 32], 1, [1; 32], 1),
                verified
            );
            let now = Instant::now();
            verifier.release_split([7; 32], 1, [2; 32], 1);
            assert!(acquire(2, now).is_err());
            if verified {
                assert!(matches!(
                    acquire(1, now),
                    Ok(IdentityProofVerification::Cached)
                ));
                assert!(acquire(2, now + SPLIT_PROOF_COOLDOWN).is_err());
                assert!(acquire(2, now + SPLIT_RESERVATION_LIFETIME).is_ok());
            } else {
                assert!(acquire(1, now).is_err());
                assert!(acquire(2, now + SPLIT_PROOF_COOLDOWN).is_ok());
            }
        }
    }

    #[test]
    fn should_keep_legacy_backoff_after_an_unverified_split_attempt() {
        let verifier = CheckTxProofVerifier::new(1);
        let acquire = |id| verifier.try_acquire_identity_nonce([7; 32], None, 1, [id; 32], 1, 1);
        drop(acquire(1).unwrap());
        verifier.age_identity_nonce_attempts(IDENTITY_NONCE_BASE_COOLDOWN);
        let IdentityProofVerification::Required(mut split) = acquire(2).unwrap() else {
            panic!("fresh split attempt")
        };
        split.bound_split_lifetime();
        drop(split);
        assert!(matches!(acquire(3), Err(IdentityNonceRefusal::Busy)));
        verifier.age_identity_nonce_attempts(SPLIT_PROOF_COOLDOWN);
        drop(acquire(3).unwrap());
        assert!(matches!(
            acquire(4),
            Err(IdentityNonceRefusal::Cooldown { started: 2, .. })
        ));
    }

    #[test]
    fn should_keep_a_legacy_success_when_a_split_proof_fails() {
        let verifier = CheckTxProofVerifier::new(1);
        let key = [7; 32];
        let acquire = |id| verifier.try_acquire_identity_nonce(key, None, 1, [id; 32], 1, 1);
        let Ok(IdentityProofVerification::Required(legacy)) = acquire(1) else {
            panic!("first legacy attempt")
        };
        legacy.mark_verified();
        drop(legacy);
        verifier.age_identity_nonce_attempts(IDENTITY_NONCE_BASE_COOLDOWN);

        let Ok(IdentityProofVerification::Required(mut split)) = acquire(2) else {
            panic!("split attempt after the legacy cooldown")
        };
        split.bound_split_lifetime();
        drop(split);
        assert!(!verifier.renew_verified_split(key, 1, [1; 32], 1));
        verifier.release_split(key, 1, [1; 32], 1);
        assert!(matches!(acquire(2), Err(IdentityNonceRefusal::Busy)));
        assert!(matches!(acquire(1), Ok(IdentityProofVerification::Cached)));
    }

    #[test]
    fn should_not_turn_a_split_reservation_into_legacy_history_on_failed_reverification() {
        let verifier = CheckTxProofVerifier::new(1);
        let key = [7; 32];
        let acquire =
            |pending| verifier.try_acquire_split_identity_nonce(key, None, 1, [1; 32], pending, 1);
        assert!(matches!(
            acquire(None),
            Ok(IdentityProofVerification::Cached)
        ));
        let IdentityProofVerification::Required(split) = acquire(Some(1)).unwrap() else {
            panic!("pending proof needs a permit")
        };
        drop(split);
        verifier.age_identity_nonce_attempts(SPLIT_PROOF_COOLDOWN);
        let legacy = || verifier.try_acquire_identity_nonce(key, None, 1, [2; 32], 1, 1);
        drop(legacy().unwrap());
        assert!(matches!(
            legacy(),
            Err(IdentityNonceRefusal::Cooldown { started: 1, .. })
        ));
    }

    #[test]
    fn should_preserve_legacy_backoff_after_a_split_cooldown() {
        let verifier = CheckTxProofVerifier::new(1);
        let key = [7; 32];
        let acquire = |id, request, now| {
            verifier.try_acquire_identity_nonce_with_clock(
                key,
                None,
                1,
                VerifiedIdentityProof {
                    transaction_hash: [id; 32],
                    protocol_version: 1,
                },
                request,
                |_| now,
            )
        };
        let legacy_request = ProofRequest::Legacy(1);
        let split_request = ProofRequest::Split(1);
        let now = || verifier.identity_nonce_attempts.lock().unwrap().now();
        drop(acquire(0, legacy_request, now()).unwrap());
        verifier.age_identity_nonce_attempts(IDENTITY_NONCE_BASE_COOLDOWN);
        let started = now();
        let IdentityProofVerification::Required(legacy) =
            acquire(1, legacy_request, started).unwrap()
        else {
            panic!("second legacy attempt")
        };
        legacy.mark_verified();
        drop(legacy);
        // A pending proof for the same hash still requires verification.
        // Its failure must leave the second legacy delay measured from its original start.
        verifier.age_identity_nonce_attempts(Duration::from_secs(5));
        let IdentityProofVerification::Required(split) = acquire(1, split_request, now()).unwrap()
        else {
            panic!("pending split proof")
        };
        drop(split);
        let retry = now() + SPLIT_PROOF_COOLDOWN;
        assert!(matches!(
            acquire(3, legacy_request, retry),
            Err(IdentityNonceRefusal::Cooldown {
                retry_after, started: 2, previously_verified: true,
            }) if retry_after == identity_nonce_cooldown(2) - retry.duration_since(started)
        ));
        assert!(matches!(
            acquire(1, legacy_request, retry),
            Ok(IdentityProofVerification::Cached)
        ));
        assert!(matches!(
            acquire(2, split_request, retry),
            Ok(IdentityProofVerification::Required(_))
        ));
    }

    #[test]
    fn should_bound_split_admissions_and_forget_them_on_upgrade() {
        let mut verifier = CheckTxProofVerifier::new(1);
        verifier.identity_cache_limit = 2;
        for id in [1, 2, 2, 3] {
            verifier.admit_split([id; 32], ResolvedKeys::default(), 7);
        }
        assert!(verifier.admitted_keys([1; 32], 7).is_none());
        assert!(verifier.admitted_keys([2; 32], 7).is_some());
        assert!(verifier.admitted_keys([2; 32], 8).is_none());
        verifier.admit_split([4; 32], ResolvedKeys::default(), 8);
        verifier.admit_split([2; 32], ResolvedKeys::default(), 7);
        assert!(verifier.admitted_keys([2; 32], 7).is_none());
        assert!(verifier.admitted_keys([4; 32], 8).is_some());
    }

    #[test]
    fn bounds_and_releases_admitted_work() {
        let verifier = CheckTxProofVerifier::new(3);
        let first = verifier.try_acquire(1).expect("first permit");
        let second = verifier.try_acquire(4).expect("weighted second permit");

        assert!(verifier.try_acquire(1).is_none());

        drop(first);
        assert!(verifier.try_acquire(1).is_some());

        drop(second);
    }

    #[test]
    fn bounds_concurrent_admission_and_releases_all_capacity() {
        const LIMIT: usize = 3;
        const CALLERS: usize = 24;

        let verifier = Arc::new(CheckTxProofVerifier::new(LIMIT));
        let start = Arc::new(Barrier::new(CALLERS));
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));

        thread::scope(|scope| {
            for _ in 0..CALLERS {
                let verifier = Arc::clone(&verifier);
                let start = Arc::clone(&start);
                let active = Arc::clone(&active);
                let maximum = Arc::clone(&maximum);
                scope.spawn(move || {
                    start.wait();
                    if let Some(permit) = verifier.try_acquire(1) {
                        let simultaneous = active.fetch_add(1, Ordering::AcqRel) + 1;
                        maximum.fetch_max(simultaneous, Ordering::AcqRel);
                        thread::sleep(Duration::from_millis(10));
                        active.fetch_sub(1, Ordering::AcqRel);
                        drop(permit);
                    }
                });
            }
        });

        assert!(maximum.load(Ordering::Acquire) <= LIMIT);
        assert_eq!(active.load(Ordering::Acquire), 0);

        let permits: Vec<_> = (0..LIMIT)
            .map(|_| verifier.try_acquire(1).expect("released capacity"))
            .collect();
        assert!(verifier.try_acquire(1).is_none());
        drop(permits);
        assert!(verifier.try_acquire(LIMIT * 2).is_some());
    }

    #[test]
    fn rejects_repeated_identity_nonce_attempts_without_blocking_new_nonces() {
        let verifier = CheckTxProofVerifier::new(3);
        let identity_id = [7; 32];

        let first = verifier
            .try_acquire_identity_nonce(identity_id, Some(3), 4, [0; 32], 1, 1)
            .expect("first identity nonce attempt");
        drop(first);

        assert!(
            matches!(
                verifier.try_acquire_identity_nonce(identity_id, Some(3), 4, [0; 32], 1, 1),
                Err(IdentityNonceRefusal::Cooldown {
                    started: 1,
                    previously_verified: false,
                    ..
                })
            ),
            "the same identity nonce must not repeatedly consume proof capacity within the cooldown"
        );
        assert!(
            verifier
                .try_acquire_identity_nonce(identity_id, Some(3), 5, [0; 32], 1, 1)
                .is_ok(),
            "an advanced nonce remains admissible"
        );
        assert!(
            verifier
                .try_acquire_identity_nonce([8; 32], Some(3), 4, [0; 32], 1, 1)
                .is_ok(),
            "another identity remains admissible"
        );
    }

    #[test]
    fn rejects_alternating_future_nonces_until_committed_state_invalidates_them() {
        let verifier = CheckTxProofVerifier::new(3);
        let identity_id = [7; 32];

        drop(
            verifier
                .try_acquire_identity_nonce(identity_id, Some(3), 4, [0; 32], 1, 1)
                .expect("first future nonce"),
        );
        drop(
            verifier
                .try_acquire_identity_nonce(identity_id, Some(3), 5, [0; 32], 1, 1)
                .expect("second future nonce"),
        );

        assert!(
            matches!(
                verifier.try_acquire_identity_nonce(identity_id, Some(3), 4, [0; 32], 1, 1),
                Err(IdentityNonceRefusal::Cooldown {
                    started: 1,
                    previously_verified: false,
                    ..
                })
            ),
            "alternating back to an earlier attempted nonce within the cooldown must not repeat proof work"
        );

        drop(
            verifier
                .try_acquire_identity_nonce(identity_id, Some(5), 6, [0; 32], 1, 1)
                .expect("new nonce after committed state advances"),
        );
        let attempts = verifier
            .identity_nonce_attempts
            .lock()
            .expect("attempts lock");
        let tracked = attempts
            .identities
            .get(&identity_id)
            .expect("identity attempts");
        let pruned_keys: Vec<u64> = tracked.attempted_nonces.keys().copied().collect();
        assert_eq!(
            pruned_keys,
            vec![6],
            "nonces that committed state now rejects must be pruned"
        );
        assert_eq!(tracked.attempted_nonces[&6].verified, None);
    }

    #[test]
    fn retains_attempted_missing_nonce_that_committed_state_still_accepts() {
        let verifier = CheckTxProofVerifier::new(3);
        let identity_id = [7; 32];

        drop(
            verifier
                .try_acquire_identity_nonce(identity_id, Some(3), 4, [0; 32], 1, 1)
                .expect("future nonce"),
        );

        let committed_with_four_missing = 5 | (1 << 40);
        assert!(
            matches!(
                verifier.try_acquire_identity_nonce(
                    identity_id,
                    Some(committed_with_four_missing),
                    4,
                    [0; 32],
                    1,
                    1,
                ),
                Err(IdentityNonceRefusal::Cooldown {
                    started: 1,
                    previously_verified: false,
                    ..
                })
            ),
            "a still-admissible missing nonce must remain protected within the cooldown after state advances"
        );
    }

    #[test]
    fn admits_only_one_concurrent_attempt_for_an_identity_nonce() {
        const CALLERS: usize = 16;
        let verifier = Arc::new(CheckTxProofVerifier::new(CALLERS));
        let start = Arc::new(Barrier::new(CALLERS));
        let admitted = Arc::new(AtomicUsize::new(0));
        let cooled_down = Arc::new(AtomicUsize::new(0));

        thread::scope(|scope| {
            for _ in 0..CALLERS {
                let verifier = Arc::clone(&verifier);
                let start = Arc::clone(&start);
                let admitted = Arc::clone(&admitted);
                let cooled_down = Arc::clone(&cooled_down);
                scope.spawn(move || {
                    start.wait();
                    match verifier.try_acquire_identity_nonce([7; 32], Some(3), 4, [0; 32], 1, 1) {
                        Ok(IdentityProofVerification::Required(permit)) => {
                            admitted.fetch_add(1, Ordering::AcqRel);
                            drop(permit);
                        }
                        Err(IdentityNonceRefusal::Cooldown { .. }) => {
                            cooled_down.fetch_add(1, Ordering::AcqRel);
                        }
                        other => {
                            panic!("unexpected concurrent admission outcome: {:?}", other.err())
                        }
                    }
                });
            }
        });

        assert_eq!(admitted.load(Ordering::Acquire), 1);
        assert_eq!(cooled_down.load(Ordering::Acquire), CALLERS - 1);
        assert_eq!(verifier.in_flight_weight.load(Ordering::Acquire), 0);
        let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
        assert!(cache.identities[&[7; 32]].active.is_empty());
    }

    #[test]
    fn busy_capacity_does_not_reserve_identity_nonce() {
        let verifier = CheckTxProofVerifier::new(1);
        let occupied = verifier.try_acquire(1).expect("occupied capacity");

        assert!(matches!(
            verifier.try_acquire_identity_nonce([10; 32], None, 1, [0; 32], 1, 1),
            Err(IdentityNonceRefusal::Busy)
        ));
        drop(occupied);
        assert!(
            verifier
                .try_acquire_identity_nonce([10; 32], None, 1, [0; 32], 1, 1)
                .is_ok(),
            "capacity rejection must not consume the identity nonce attempt"
        );
    }

    #[test]
    fn should_reuse_only_exact_successful_proofs_without_capacity() {
        let verifier = CheckTxProofVerifier::new(1);
        let version = dpp::version::PlatformVersion::latest().protocol_version;
        let required = verifier
            .try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 2, version)
            .unwrap();
        let IdentityProofVerification::Required(permit) = required else {
            panic!("first proof must verify")
        };
        permit.mark_verified();
        drop(permit);
        let occupied = verifier.try_acquire(2).unwrap();
        assert!(matches!(
            verifier.try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 2, version),
            Ok(IdentityProofVerification::Cached)
        ));
        assert!(
            matches!(
                verifier.try_acquire_identity_nonce([1; 32], None, 1, [3; 32], 2, version),
                Err(IdentityNonceRefusal::Cooldown {
                    started: 1,
                    previously_verified: true,
                    ..
                })
            ),
            "different bytes must not reuse success within the cooldown"
        );
        assert!(
            matches!(
                verifier.try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 2, version + 1),
                Err(IdentityNonceRefusal::Busy)
            ),
            "another protocol version must not reuse success"
        );
        assert!(
            matches!(
                verifier.try_acquire_identity_nonce([1; 32], Some(1), 1, [2; 32], 2, version),
                Err(IdentityNonceRefusal::Busy)
            ),
            "committed nonce must still reject exact bytes"
        );
        drop(occupied);
    }

    #[test]
    fn should_admit_sequential_newcomers_while_proof_capacity_is_idle() {
        let mut verifier = CheckTxProofVerifier::new(1);
        verifier.identity_cache_limit = 2;
        let proof = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: dpp::version::PlatformVersion::latest().protocol_version,
        };
        let now = Instant::now();
        // More than the former four-wave burst remains admissible because each
        // preceding proof permit has already released the actual CPU capacity.
        for id in 1..=10 {
            drop(
                verifier
                    .try_acquire_identity_nonce_at([id; 32], None, 1, proof, 1, now)
                    .expect("idle proof capacity must admit each newcomer"),
            );
        }
        assert_eq!(
            verifier
                .identity_nonce_attempts
                .lock()
                .unwrap()
                .identities
                .len(),
            2
        );
    }

    #[test]
    fn should_not_refresh_failed_entries_and_should_reuse_cached_successes() {
        let mut verifier = CheckTxProofVerifier::new(1);
        verifier.identity_cache_limit = 2;
        let proof = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: dpp::version::PlatformVersion::latest().protocol_version,
        };
        let now = Instant::now();
        drop(
            verifier
                .try_acquire_identity_nonce_at([1; 32], None, 1, proof, 1, now)
                .unwrap(),
        );
        let IdentityProofVerification::Required(success) = verifier
            .try_acquire_identity_nonce_at(
                [2; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_millis(1),
            )
            .unwrap()
        else {
            panic!("first proof")
        };
        success.mark_verified();
        drop(success);
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [1; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_millis(2),
            ),
            Err(IdentityNonceRefusal::Cooldown {
                started: 1,
                previously_verified: false,
                ..
            })
        ));
        drop(
            verifier
                .try_acquire_identity_nonce_at(
                    [3; 32],
                    None,
                    1,
                    proof,
                    1,
                    now + Duration::from_millis(3),
                )
                .unwrap(),
        );
        assert!(!verifier
            .identity_nonce_attempts
            .lock()
            .unwrap()
            .identities
            .contains_key(&[1; 32]));
        drop(
            verifier
                .try_acquire_identity_nonce_at(
                    [3; 32],
                    None,
                    2,
                    proof,
                    1,
                    now + Duration::from_millis(4),
                )
                .unwrap(),
        );
        let occupied = verifier.try_acquire(1).unwrap();
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [2; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_millis(5),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
        drop(occupied);
    }

    #[test]
    fn should_not_evict_in_flight_identity_when_proof_capacity_is_busy() {
        let mut verifier = CheckTxProofVerifier::new(2);
        verifier.identity_cache_limit = 1;
        let proof = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: dpp::version::PlatformVersion::latest().protocol_version,
        };
        let now = Instant::now();
        let first = verifier
            .try_acquire_identity_nonce_at([1; 32], None, 1, proof, 1, now)
            .unwrap();
        assert!(
            matches!(
                verifier.try_acquire_identity_nonce_at([2; 32], None, 1, proof, 1, now),
                Err(IdentityNonceRefusal::Busy)
            ),
            "active identity cannot be evicted"
        );
        drop(first);
        let occupied = verifier.try_acquire(4).unwrap();
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([2; 32], None, 1, proof, 1, now),
            Err(IdentityNonceRefusal::Busy)
        ));
        drop(occupied);
        assert!(
            verifier
                .try_acquire_identity_nonce_at([2; 32], None, 1, proof, 1, now)
                .is_ok(),
            "admission must resume as soon as proof capacity is released"
        );
    }

    #[test]
    fn should_reverify_after_protocol_advance_without_allowing_version_oscillation() {
        let verifier = CheckTxProofVerifier::new(1);
        let version = dpp::version::PlatformVersion::latest().protocol_version;
        for active_version in [version, version + 1] {
            let Ok(IdentityProofVerification::Required(permit)) =
                verifier.try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 1, active_version)
            else {
                panic!("each new protocol must verify")
            };
            permit.mark_verified();
            drop(permit);
            assert!(matches!(
                verifier.try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 1, active_version),
                Ok(IdentityProofVerification::Cached)
            ));
        }
        assert!(matches!(
            verifier.try_acquire_identity_nonce([1; 32], None, 1, [2; 32], 1, version),
            Err(IdentityNonceRefusal::Busy)
        ));
    }

    #[test]
    fn should_reopen_a_failed_nonce_after_the_base_cooldown() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };

        let first = verifier
            .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now)
            .expect("first attempt must be admitted");
        drop(first);

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_secs(59),
            ),
            Err(IdentityNonceRefusal::Cooldown {
                retry_after,
                started: 1,
                previously_verified: false,
            }) if retry_after == Duration::from_secs(1)
        ));

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_secs(60),
            ),
            Ok(IdentityProofVerification::Required(_))
        ));
    }

    #[test]
    fn should_reopen_a_verified_nonce_for_other_bytes_after_the_cooldown() {
        let verifier = CheckTxProofVerifier::new(2);
        let now = Instant::now();
        let proof_a = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };
        let proof_b = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: 1,
        };

        let Ok(IdentityProofVerification::Required(permit_a)) =
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_a, 1, now)
        else {
            panic!("first attempt must require verification");
        };
        permit_a.mark_verified();
        drop(permit_a);

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_a,
                1,
                now + Duration::from_secs(30),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(59),
            ),
            Err(IdentityNonceRefusal::Cooldown {
                retry_after,
                started: 1,
                previously_verified: true,
            }) if retry_after == Duration::from_secs(1)
        ));

        let Ok(IdentityProofVerification::Required(permit_b)) = verifier
            .try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(60),
            )
        else {
            panic!("other bytes must reopen after base cooldown");
        };
        // Exact previously verified bytes stay cached even while another attempt is active.
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_a,
                1,
                now + Duration::from_secs(60),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
        drop(permit_b);
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_a,
                1,
                now + Duration::from_secs(61),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
    }

    #[test]
    fn should_double_the_cooldown_per_started_verification_up_to_the_cap() {
        let verifier = CheckTxProofVerifier::new(1);
        let mut clock = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [9; 32],
            protocol_version: 1,
        };

        let expected_waits = [60, 120, 240, 480, 960, 1_920, 3_840, 3_840];
        for (index, wait_secs) in expected_waits.into_iter().enumerate() {
            let started = (index + 1) as u32;
            let permit = verifier
                .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, clock)
                .expect("start must be admitted");
            drop(permit);

            assert!(matches!(
                verifier.try_acquire_identity_nonce_at(
                    [7; 32],
                    None,
                    1,
                    proof,
                    1,
                    clock + Duration::from_secs(wait_secs - 1),
                ),
                Err(IdentityNonceRefusal::Cooldown {
                    retry_after,
                    started: observed,
                    previously_verified: false,
                }) if retry_after == Duration::from_secs(1) && observed == started
            ));

            clock += Duration::from_secs(wait_secs);
        }

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, clock),
            Ok(IdentityProofVerification::Required(_))
        ));
    }

    #[test]
    fn should_not_extend_or_count_refused_repeats() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [4; 32],
            protocol_version: 1,
        };

        drop(
            verifier
                .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now)
                .expect("first start"),
        );

        for i in 0..1_000u64 {
            let offset = Duration::from_millis((i * 59) % 59_999);
            assert!(matches!(
                verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now + offset),
                Err(IdentityNonceRefusal::Cooldown { started: 1, .. })
            ));
        }

        let second = verifier
            .try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_secs(60),
            )
            .expect("slot must open at exactly +60 s");
        drop(second);

        let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
        assert_eq!(cache.identities[&[7; 32]].attempted_nonces[&1].started, 2);
    }

    #[test]
    fn should_keep_a_verified_hash_when_a_later_attempt_fails() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof_a = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };
        let proof_b = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: 1,
        };

        let Ok(IdentityProofVerification::Required(permit_a)) =
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_a, 1, now)
        else {
            panic!("first start");
        };
        permit_a.mark_verified();
        drop(permit_a);

        let Ok(IdentityProofVerification::Required(permit_b)) = verifier
            .try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(60),
            )
        else {
            panic!("second start");
        };
        // Drop without marking verified to simulate proof failure.
        drop(permit_b);

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_a,
                1,
                now + Duration::from_secs(61),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(61),
            ),
            Err(IdentityNonceRefusal::Cooldown {
                started: 2,
                previously_verified: true,
                ..
            })
        ));
    }

    #[test]
    fn should_replace_it_when_a_later_attempt_verifies() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof_a = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };
        let proof_b = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: 1,
        };

        let Ok(IdentityProofVerification::Required(permit_a)) =
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_a, 1, now)
        else {
            panic!("first start");
        };
        permit_a.mark_verified();
        drop(permit_a);

        let Ok(IdentityProofVerification::Required(permit_b)) = verifier
            .try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(60),
            )
        else {
            panic!("second start");
        };
        permit_b.mark_verified();
        drop(permit_b);

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_b,
                1,
                now + Duration::from_secs(61),
            ),
            Ok(IdentityProofVerification::Cached)
        ));
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof_a,
                1,
                now + Duration::from_secs(61),
            ),
            Err(IdentityNonceRefusal::Cooldown {
                started: 2,
                previously_verified: true,
                ..
            })
        ));
    }

    #[test]
    fn should_answer_busy_without_reserving_when_capacity_is_exhausted() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };

        drop(
            verifier
                .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now)
                .expect("first start"),
        );

        let occupied = verifier.try_acquire(1).expect("occupy all capacity");
        let after_cooldown = now + Duration::from_secs(60);
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, after_cooldown),
            Err(IdentityNonceRefusal::Busy)
        ));
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            let attempts = &cache.identities[&[7; 32]];
            let entry = &attempts.attempted_nonces[&1];
            assert_eq!(entry.started, 1);
            assert_eq!(entry.last_started, now);
            assert!(attempts.active.is_empty());
        }

        drop(occupied);
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, after_cooldown),
            Ok(IdentityProofVerification::Required(_))
        ));
    }

    #[test]
    fn should_answer_cooldown_without_taking_a_permit() {
        let verifier = CheckTxProofVerifier::new(2);
        let now = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };

        drop(
            verifier
                .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now)
                .expect("first start"),
        );
        assert_eq!(verifier.in_flight_weight.load(Ordering::Acquire), 0);

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                [7; 32],
                None,
                1,
                proof,
                1,
                now + Duration::from_secs(10),
            ),
            Err(IdentityNonceRefusal::Cooldown { .. })
        ));
        assert_eq!(verifier.in_flight_weight.load(Ordering::Acquire), 0);
    }

    #[test]
    fn should_refuse_a_nonce_whose_verification_outlives_its_cooldown() {
        let verifier = CheckTxProofVerifier::new(2);
        let now = Instant::now();
        let proof_a = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };
        let proof_b = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: 1,
        };

        let first = verifier
            .try_acquire_identity_nonce_at([7; 32], None, 1, proof_a, 1, now)
            .expect("first start");

        let expired = now + Duration::from_secs(60);
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_b, 1, expired),
            Err(IdentityNonceRefusal::Busy)
        ));
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_a, 1, expired),
            Err(IdentityNonceRefusal::Busy)
        ));

        drop(first);
        let second = verifier
            .try_acquire_identity_nonce_at([7; 32], None, 1, proof_b, 1, expired)
            .expect("must admit once earlier permit is dropped");
        drop(second);

        let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
        assert_eq!(cache.identities[&[7; 32]].attempted_nonces[&1].started, 2);
    }

    #[test]
    fn should_refuse_a_pruned_nonce_that_returns_while_its_verification_is_outstanding() {
        let verifier = CheckTxProofVerifier::new(2);
        let now = Instant::now();
        let proof_a = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: 1,
        };
        let proof_b = VerifiedIdentityProof {
            transaction_hash: [2; 32],
            protocol_version: 1,
        };

        let Ok(IdentityProofVerification::Required(first_permit)) =
            verifier.try_acquire_identity_nonce_at([7; 32], Some(3), 4, proof_a, 1, now)
        else {
            panic!("first start");
        };

        // Trigger pruning via another admissible nonce under a higher committed nonce.
        drop(
            verifier
                .try_acquire_identity_nonce_at([7; 32], Some(5), 6, proof_b, 1, now)
                .expect("admissible nonce under higher committed state"),
        );
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            assert!(!cache.identities[&[7; 32]].attempted_nonces.contains_key(&4));
            assert!(cache.identities[&[7; 32]].active.contains_key(&4));
        }

        // A stale caller under the earlier committed nonce still sees Busy while active.
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], Some(3), 4, proof_a, 1, now),
            Err(IdentityNonceRefusal::Busy)
        ));

        // Marking the pruned attempt verified must not recreate its history entry.
        first_permit.mark_verified();
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            assert!(!cache.identities[&[7; 32]].attempted_nonces.contains_key(&4));
        }

        drop(first_permit);

        let second = verifier
            .try_acquire_identity_nonce_at([7; 32], Some(3), 4, proof_a, 1, now)
            .expect("must admit after outstanding permit drops");
        drop(second);

        let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
        assert_eq!(cache.identities[&[7; 32]].attempted_nonces[&4].started, 1);
    }

    #[test]
    fn should_hold_a_protocol_advance_until_outstanding_work_is_released() {
        let verifier = CheckTxProofVerifier::new(2);
        let now = Instant::now();
        let version = dpp::version::PlatformVersion::latest().protocol_version;
        let proof_v = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: version,
        };
        let proof_next = VerifiedIdentityProof {
            transaction_hash: [1; 32],
            protocol_version: version + 1,
        };

        let first = verifier
            .try_acquire_identity_nonce_at([7; 32], None, 1, proof_v, 1, now)
            .expect("initial version attempt");

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof_next, 1, now),
            Err(IdentityNonceRefusal::Busy)
        ));
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            let attempts = &cache.identities[&[7; 32]];
            assert_eq!(attempts.protocol_version, version);
            assert!(attempts.attempted_nonces.contains_key(&1));
        }

        drop(first);

        let upgraded = verifier
            .try_acquire_identity_nonce_at([7; 32], None, 1, proof_next, 1, now)
            .expect("protocol advance must succeed once active work drops");
        drop(upgraded);
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            let attempts = &cache.identities[&[7; 32]];
            assert_eq!(attempts.protocol_version, version + 1);
            assert_eq!(attempts.attempted_nonces[&1].started, 1);
        }
    }

    #[test]
    fn should_not_mark_an_entry_that_belongs_to_another_attempt() {
        let verifier = CheckTxProofVerifier::new(1);
        let now = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [5; 32],
            protocol_version: 1,
        };

        let Ok(IdentityProofVerification::Required(permit)) =
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, now)
        else {
            panic!("first start");
        };

        {
            let mut cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            let entry = cache
                .identities
                .get_mut(&[7; 32])
                .and_then(|attempts| attempts.attempted_nonces.get_mut(&1))
                .expect("history entry exists");
            entry.last_attempt = entry.last_attempt.wrapping_add(99);
        }

        permit.mark_verified();
        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            assert_eq!(
                cache.identities[&[7; 32]].attempted_nonces[&1].verified, None,
                "mark_verified must not update an entry belonging to another attempt id"
            );
        }
        drop(permit);
    }

    #[test]
    fn should_treat_an_earlier_clock_reading_as_no_time_elapsed() {
        let verifier = CheckTxProofVerifier::new(1);
        let base = Instant::now();
        let later = base + Duration::from_secs(10);
        let proof = VerifiedIdentityProof {
            transaction_hash: [6; 32],
            protocol_version: 1,
        };

        drop(
            verifier
                .try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, later)
                .expect("first start"),
        );

        assert!(matches!(
            verifier.try_acquire_identity_nonce_at([7; 32], None, 1, proof, 1, base),
            Err(IdentityNonceRefusal::Cooldown {
                retry_after,
                started: 1,
                previously_verified: false,
            }) if retry_after == IDENTITY_NONCE_BASE_COOLDOWN
        ));
    }

    #[test]
    fn should_bound_tracked_state() {
        let verifier = CheckTxProofVerifier::new(2);
        let base = Instant::now();
        let proof = VerifiedIdentityProof {
            transaction_hash: [8; 32],
            protocol_version: 1,
        };

        let make_key = |i: u32| -> [u8; 32] {
            let mut key = [0u8; 32];
            key[..4].copy_from_slice(&i.to_be_bytes());
            key
        };

        // Keep key 0 active (oldest) so eviction must skip it and pick key 1.
        let active_key_0 = verifier
            .try_acquire_identity_nonce_at(make_key(0), None, 1, proof, 1, base)
            .expect("key 0 active");

        // Fill key 1 across its full 48-slot window (24 missing below tip 25 + 24 forward above tip 25).
        let committed_with_all_24_missing: u64 = 25 | (((1u64 << 24) - 1) << 40);
        let key_1_time = base + Duration::from_millis(1);
        for nonce in 1..=24 {
            drop(
                verifier
                    .try_acquire_identity_nonce_at(
                        make_key(1),
                        Some(committed_with_all_24_missing),
                        nonce,
                        proof,
                        1,
                        key_1_time,
                    )
                    .expect("missing slot in window"),
            );
        }
        for nonce in 26..=49 {
            drop(
                verifier
                    .try_acquire_identity_nonce_at(
                        make_key(1),
                        Some(committed_with_all_24_missing),
                        nonce,
                        proof,
                        1,
                        key_1_time,
                    )
                    .expect("forward slot in window"),
            );
        }
        // Out-of-window nonces must be refused and never grow history beyond 48.
        assert!(matches!(
            verifier.try_acquire_identity_nonce_at(
                make_key(1),
                Some(committed_with_all_24_missing),
                50,
                proof,
                1,
                key_1_time,
            ),
            Err(IdentityNonceRefusal::Busy)
        ));

        for i in 2..MAX_TRACKED_IDENTITIES as u32 {
            drop(
                verifier
                    .try_acquire_identity_nonce_at(
                        make_key(i),
                        None,
                        1,
                        proof,
                        1,
                        base + Duration::from_millis(u64::from(i)),
                    )
                    .expect("fill table to limit"),
            );
        }

        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            assert_eq!(cache.identities.len(), MAX_TRACKED_IDENTITIES);
            assert_eq!(cache.identities[&make_key(1)].attempted_nonces.len(), 48);
            assert!(cache
                .identities
                .values()
                .all(|attempts| attempts.attempted_nonces.len() <= 48));
        }

        // One more key must evict key 1 (LRU with empty active), keeping active key 0.
        let newcomer = make_key(MAX_TRACKED_IDENTITIES as u32);
        drop(
            verifier
                .try_acquire_identity_nonce_at(
                    newcomer,
                    None,
                    1,
                    proof,
                    1,
                    base + Duration::from_millis(MAX_TRACKED_IDENTITIES as u64 + 1),
                )
                .expect("newcomer evicts inactive LRU key"),
        );

        {
            let cache = verifier.identity_nonce_attempts.lock().expect("cache lock");
            assert_eq!(cache.identities.len(), MAX_TRACKED_IDENTITIES);
            assert!(cache.identities.contains_key(&make_key(0)));
            assert!(!cache.identities.contains_key(&make_key(1)));
            assert!(cache.identities.contains_key(&newcomer));
        }

        drop(active_key_0);
    }

    #[test]
    fn should_round_up_cooldown_retry_after_secs_and_preserve_busy() {
        assert!(matches!(
            ExecutionError::from(IdentityNonceRefusal::Busy),
            ExecutionError::CheckTxProofVerificationBusy
        ));

        let cases = [
            (Duration::from_nanos(1), 1),
            (Duration::from_secs(1), 1),
            (Duration::new(1, 1), 2),
        ];
        for (retry_after, expected_secs) in cases {
            assert!(matches!(
                ExecutionError::from(IdentityNonceRefusal::Cooldown {
                    retry_after,
                    started: 3,
                    previously_verified: true,
                }),
                ExecutionError::CheckTxIdentityNonceCooldown {
                    retry_after_secs,
                    started: 3,
                    previously_verified: true,
                } if retry_after_secs == expected_secs
            ));
        }
    }
}
