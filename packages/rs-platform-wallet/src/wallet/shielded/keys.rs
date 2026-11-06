//! Orchard key management for the shielded wallet.

use dashcore::Network;
use grovedb_commitment_tree::{
    FullViewingKey, IncomingViewingKey, OutgoingViewingKey, PaymentAddress,
    PreparedIncomingViewingKey, Scope, SpendAuthorizingKey, SpendingKey,
};
use platform_encryption::{
    is_shielded_contact_index, shielded_contact_index, shielded_contact_index_key,
    SHIELDED_DIVERSIFIER_INDEX_LEN,
};
use zip32::{AccountId, DiversifierIndex};

use crate::error::PlatformWalletError;

const DASH_COIN_TYPE_MAINNET: u32 = 5;
const DASH_COIN_TYPE_TESTNET: u32 = 1;

/// Scrub-on-drop containment for an Orchard SECRET that provides no
/// `Zeroize` support — orchard 0.14's [`SpendingKey`] and
/// [`SpendAuthorizingKey`] are `Copy` types with neither a `Zeroize` impl
/// nor a scrubbing `Drop`, so a plain local holding one leaves the complete
/// spend-authority representation in its stack frame after use (#4204
/// review finding 1ee08ba70627).
///
/// The guard owns the value (`Deref` for use) and volatile-overwrites its
/// raw bytes on drop, then fences, so the scrub is not elided as a dead
/// store and runs on EVERY exit path (`?`, early return, panic-unwind).
/// Call sites additionally `drop()` the guard right after the secret's
/// final use so it never survives into long-lived async frames across
/// network awaits.
///
/// The safety argument has two halves. The first is the
/// [`ScrubbableSecret`] bound: the guard is instantiable ONLY over the two
/// audited Orchard key types, each of which is a fixed-size plain-old-data
/// representation with no owned indirections and no drop glue, so
/// overwriting its bytes in place cannot double-free, leave a dangling
/// pointer, or skip a destructor that had to run (#4313 review finding
/// keys.rs:64 — a blanket `impl<T>` made the guard silently applicable to
/// any type, including ones for which byte-scrubbing is unsound). The
/// second is the `needs_drop` gate below, kept as defence in depth against
/// an orchard upgrade that adds `Drop` to one of them: the scrub is skipped
/// rather than made unsound, and `orchard_secret_types_have_no_drop_glue`
/// turns that silent no-scrub into a test failure.
///
/// (What no bound can rule out is the caller having made further copies —
/// the guard contains the representation it owns; avoiding stray copies is
/// the call site's job.)
pub(crate) struct ScrubOnDrop<T: ScrubbableSecret>(pub(crate) T);

/// Marker for the secret types [`ScrubOnDrop`] is audited to byte-scrub.
///
/// Implemented for exactly two types — orchard 0.14's [`SpendingKey`] and
/// [`SpendAuthorizingKey`] — and deliberately NOT blanket-implemented. It is
/// the bound that keeps the guard's `write_volatile` loop sound: an
/// implementor must be a fixed-size value whose entire representation is
/// plain data (no heap pointers, no file descriptors, no `Drop`), so zeroing
/// it in place destroys the secret and nothing else.
///
/// Adding an impl is therefore an explicit audit step, not an accident of
/// generic inference. The trait is crate-private, so no downstream crate can
/// widen it at all.
///
/// # Safety
///
/// The trait is `unsafe` because [`ScrubOnDrop`]'s `Drop` implementation
/// dereferences the bound into raw `write_volatile` writes over the whole
/// representation of `T`. An implementor must therefore guarantee that its
/// entire in-memory representation is plain data that may be overwritten
/// bytewise:
///
/// - no owned indirections (heap pointers, `Box`/`Vec`/`String`, file
///   descriptors, handles) — byte-scrubbing one leaks or corrupts the owned
///   resource;
/// - no drop glue that must observe the live value (`needs_drop::<T>()` is
///   `false`) — the guard defensively skips the scrub otherwise, so an
///   implementor with `Drop` silently gets no scrubbing;
/// - no validity invariant violated by the all-zero bit pattern, since the
///   value is left zeroed until its storage is released.
///
/// Implementing this trait is an explicit statement that byte-zeroing a
/// value of the type destroys the secret and nothing else (#4313 review
/// finding keys.rs:76).
pub(crate) unsafe trait ScrubbableSecret {}

// The complete audited set. `SpendingKey` is a `Copy` 32-byte array wrapper;
// `SpendAuthorizingKey` is a `Copy` scalar wrapper. Neither has a `Zeroize`
// impl nor a scrubbing `Drop`, which is why the guard exists at all.
//
// SAFETY: both are `Copy`, fixed-size, pointer-free plain-data wrappers with
// no drop glue (asserted by `orchard_secret_types_have_no_drop_glue`), and
// neither carries a validity invariant that the all-zero bit pattern breaks:
// the zeroed value is never read back, only dropped. Byte-zeroing them
// therefore destroys the spend authority and releases nothing else.
unsafe impl ScrubbableSecret for SpendingKey {}
unsafe impl ScrubbableSecret for SpendAuthorizingKey {}

impl<T: ScrubbableSecret> Drop for ScrubOnDrop<T> {
    fn drop(&mut self) {
        // Const-folded: for the Orchard key types this is `false` and the
        // scrub always runs. Overwriting a value that still has drop glue
        // to execute would be unsound — skip (see the type-level docs).
        if core::mem::needs_drop::<T>() {
            return;
        }
        let ptr = &mut self.0 as *mut T as *mut u8;
        for i in 0..core::mem::size_of::<T>() {
            // Volatile per-byte overwrite: not removable as a dead store.
            unsafe { core::ptr::write_volatile(ptr.add(i), 0) };
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
}

impl<T: ScrubbableSecret> core::ops::Deref for ScrubOnDrop<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

#[cfg(test)]
mod scrub_tests {
    use super::*;

    /// Both Orchard secret types must stay scrubbable: drop glue appearing on
    /// either (an orchard upgrade adding `Drop`) would silently disable the
    /// scrub, and this is the tripwire that turns that into a test failure.
    #[test]
    fn orchard_secret_types_have_no_drop_glue() {
        assert!(!core::mem::needs_drop::<SpendingKey>());
        assert!(!core::mem::needs_drop::<SpendAuthorizingKey>());
    }

    /// The guard is instantiable over the audited types — and, because
    /// [`ScrubbableSecret`] has no blanket impl, over nothing else. A type
    /// with owned indirections (`Vec<u8>`, say) fails to compile here rather
    /// than being byte-scrubbed into a leak or a double free
    /// (#4313 review finding keys.rs:64).
    #[test]
    fn only_audited_secret_types_are_scrubbable() {
        fn assert_scrubbable<T: ScrubbableSecret>() {}
        assert_scrubbable::<SpendingKey>();
        assert_scrubbable::<SpendAuthorizingKey>();
    }
}

/// ZIP-32 derived Orchard key hierarchy.
///
/// Contains the key material needed for shielded sync and address generation. The master
/// `SpendingKey` is intentionally not retained: it is derived inside [`Self::from_seed`] only long
/// enough to extract the FVK / ASK / IVK / OVK and is dropped before this struct is returned. Spend
/// authorization for an actual transaction re-derives the SK transiently from the wallet seed via
/// the host signer.
///
/// - `full_viewing_key` — derived from SK, can view all transactions
/// - `spend_auth_key` — signs individual spend authorizations
/// - `incoming_viewing_key` — detects incoming notes (trial decryption)
/// - `outgoing_viewing_key` — recovers sent notes (wallet recovery)
/// - `default_address` — the default payment address at index 0
pub struct OrchardKeySet {
    /// Full viewing key derived from the spending key.
    pub full_viewing_key: FullViewingKey,
    pub(crate) spend_auth_key: SpendAuthorizingKey,
    /// Incoming viewing key for trial decryption.
    pub incoming_viewing_key: IncomingViewingKey,
    /// Outgoing viewing key for wallet recovery.
    pub outgoing_viewing_key: OutgoingViewingKey,
    /// Default payment address (index 0, external scope).
    pub default_address: PaymentAddress,
}

impl OrchardKeySet {
    /// Derive the full Orchard key set from a wallet seed.
    ///
    /// The `seed` should be the BIP-39 seed bytes (typically 64 bytes).
    /// ZIP-32 requires master seeds of 32-252 bytes; the underlying
    /// `SpendingKey::from_zip32_seed` does not enforce that bound
    /// itself, so it is checked here.
    ///
    /// # Errors
    ///
    /// Returns an error if the seed length is out of range or the
    /// ZIP-32 derivation fails (e.g. the derived key is the zero
    /// scalar).
    pub fn from_seed(
        seed: &[u8],
        network: Network,
        account: u32,
    ) -> Result<Self, PlatformWalletError> {
        if seed.len() < 32 || seed.len() > 252 {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed must be 32..=252 bytes per ZIP-32, got {}",
                seed.len()
            )));
        }

        let coin_type = match network {
            Network::Mainnet => DASH_COIN_TYPE_MAINNET,
            _ => DASH_COIN_TYPE_TESTNET,
        };

        let account_id = AccountId::try_from(account).map_err(|_| {
            PlatformWalletError::ShieldedKeyDerivation(format!(
                "invalid account index: {}",
                account
            ))
        })?;

        let sk = ScrubOnDrop(
            SpendingKey::from_zip32_seed(seed, coin_type, account_id).map_err(|e| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "ZIP-32 derivation failed: {}",
                    e
                ))
            })?,
        );

        let fvk = FullViewingKey::from(&*sk);
        let ask = SpendAuthorizingKey::from(&*sk);
        let ivk = fvk.to_ivk(Scope::External);
        let ovk = fvk.to_ovk(Scope::External);
        let default_address = fvk.address_at(0u32, Scope::External);
        // The master spending key's final use is behind us: scrub its bytes
        // NOW (the [`ScrubOnDrop`] guard volatile-zeroes them) rather than
        // letting the representation ride the rest of this frame. The
        // FVK / ASK / IVK / OVK already capture every quantity the wallet
        // needs; spend authorization is re-derived transiently from the
        // wallet seed via the host signer at sign time.
        drop(sk);

        Ok(Self {
            full_viewing_key: fvk,
            spend_auth_key: ask,
            incoming_viewing_key: ivk,
            outgoing_viewing_key: ovk,
            default_address,
        })
    }

    /// Derive a payment address at the given diversifier index.
    pub fn address_at(&self, index: u32) -> PaymentAddress {
        self.full_viewing_key.address_at(index, Scope::External)
    }

    /// Prepare the incoming viewing key for efficient trial decryption.
    pub fn prepared_ivk(&self) -> PreparedIncomingViewingKey {
        PreparedIncomingViewingKey::new(&self.incoming_viewing_key)
    }

    /// Strip the spend-authorizing key and return only the viewing-grade material. Used to populate
    /// the network-scoped shielded coordinator's account registry — the coordinator runs sync
    /// (trial-decrypt + tree append + nullifier scan), none of which needs spend authority, so
    /// keeping the ASK on the per-wallet side preserves the privilege separation. Spend operations
    /// re-attach the ASK by passing the full [`OrchardKeySet`] back into the coordinator's spend
    /// methods at call time.
    pub fn viewing_keys(&self) -> AccountViewingKeys {
        AccountViewingKeys {
            full_viewing_key: self.full_viewing_key.clone(),
            incoming_viewing_key: self.incoming_viewing_key.clone(),
            prepared_ivk: self.prepared_ivk(),
            outgoing_viewing_key: self.outgoing_viewing_key.clone(),
            default_address: self.default_address,
        }
    }
}

/// Viewing-grade subset of an [`OrchardKeySet`] — the material needed to detect, decrypt, and
/// recover Orchard notes, with no ability to authorize a spend.
///
/// The network-scoped shielded coordinator holds these for every bound `(walletId, accountIndex)`;
/// it never sees a `SpendAuthorizingKey`. Spend operations re-derive the full [`OrchardKeySet`]
/// (ASK included) from the wallet seed for the duration of that call only.
#[derive(Clone)]
pub struct AccountViewingKeys {
    pub full_viewing_key: FullViewingKey,
    pub incoming_viewing_key: IncomingViewingKey,
    /// Pre-computed for fast trial-decrypt across many notes per
    /// sync pass.
    pub prepared_ivk: PreparedIncomingViewingKey,
    pub outgoing_viewing_key: OutgoingViewingKey,
    pub default_address: PaymentAddress,
}

impl AccountViewingKeys {
    /// Derive the full viewing-grade set from an Orchard
    /// `FullViewingKey`.
    pub fn from_full_viewing_key(fvk: FullViewingKey) -> Self {
        let ivk = fvk.to_ivk(Scope::External);
        let ovk = fvk.to_ovk(Scope::External);
        let default_address = fvk.address_at(0u32, Scope::External);
        let prepared_ivk = PreparedIncomingViewingKey::new(&ivk);
        Self {
            full_viewing_key: fvk,
            incoming_viewing_key: ivk,
            prepared_ivk,
            outgoing_viewing_key: ovk,
            default_address,
        }
    }

    /// The raw 96-byte FVK encoding (`ak ‖ nk ‖ rivk`) — the only
    /// bytes a host has to persist to reconstruct this struct.
    pub fn to_fvk_bytes(&self) -> [u8; 96] {
        self.full_viewing_key.to_bytes()
    }

    /// Reconstruct from a persisted raw 96-byte FVK encoding.
    ///
    /// # Errors
    ///
    /// Returns an error when the bytes are not a canonical FVK
    /// encoding (any component fails its curve / field check).
    pub fn from_fvk_bytes(bytes: &[u8; 96]) -> Result<Self, PlatformWalletError> {
        let fvk = FullViewingKey::from_bytes(bytes).ok_or_else(|| {
            PlatformWalletError::ShieldedKeyDerivation(
                "persisted Orchard full viewing key bytes are not a canonical encoding".to_string(),
            )
        })?;
        Ok(Self::from_full_viewing_key(fvk))
    }

    /// An external-scope payment address at a uniformly random diversifier
    /// index below 2^87, drawn from the OS CSPRNG. Index 0 (the default
    /// address) and every index of 2^87 or above (reserved for
    /// [`Self::contact_address`]) are redrawn, so the result is never the
    /// default address or a contact address.
    /// Every 11-byte Orchard diversifier index yields a valid address, so
    /// no other retry is needed. Writes no state: the scan finds notes to
    /// the returned address through the IVK, whatever its index.
    ///
    /// # Errors
    ///
    /// Returns an error when the OS CSPRNG fails.
    pub fn fresh_address(&self) -> Result<PaymentAddress, PlatformWalletError> {
        self.fresh_address_from(&mut dpp::dashcore::key::rand::rngs::OsRng)
    }

    fn fresh_address_from<R: dpp::dashcore::key::rand::TryRngCore>(
        &self,
        rng: &mut R,
    ) -> Result<PaymentAddress, PlatformWalletError> {
        let mut index = [0u8; 11];
        while index == [0u8; 11] || is_shielded_contact_index(&index) {
            rng.try_fill_bytes(&mut index).map_err(|_| {
                PlatformWalletError::ShieldedKeyDerivation(
                    "shielded fresh address: randomness unavailable".to_string(),
                )
            })?;
        }
        Ok(self
            .full_viewing_key
            .address_at(zip32::DiversifierIndex::from(index), Scope::External))
    }

    pub(crate) fn is_own_recipient(&self, recipient: &[u8]) -> bool {
        let raw: [u8; 43] = match recipient.try_into() {
            Ok(b) => b,
            Err(_) => return false,
        };
        let Some(addr) =
            Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(&raw))
        else {
            return false;
        };
        self.incoming_viewing_key.diversifier_index(&addr).is_some()
    }

    /// The shielded payment address this account gives the contact of one DashPay
    /// contact request: the external address at the diversifier index that the
    /// request's unique key (`owner_id`, `to_user_id`, `account_reference`) hashes to
    /// under this account's full viewing key ([`shielded_contact_index`]).
    pub fn contact_address(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> PaymentAddress {
        let index = self.contact_index(owner_id, to_user_id, account_reference);
        self.full_viewing_key
            .address_at(DiversifierIndex::from(index), Scope::External)
    }

    /// The diversifier index of [`Self::contact_address`] for the same request.
    pub fn contact_index(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> [u8; SHIELDED_DIVERSIFIER_INDEX_LEN] {
        let index_key = shielded_contact_index_key(&self.to_fvk_bytes());
        shielded_contact_index(&index_key, owner_id, to_user_id, account_reference)
    }

    /// The diversifier index a payment address sits at in this account, when it lies
    /// in the range per-contact addresses use: `None` for an address of another
    /// account and for one below that range, such as the profile address.
    ///
    /// The index belongs to a contact only if [`Self::contact_address`] gives it for one of this
    /// account's contact requests; [`Self::fresh_address`] never returns an address in the range. A
    /// payment on a matching address is attributed to that contact, which is not proof of who paid:
    /// anyone who has learned the address can pay it.
    pub fn contact_index_of(
        &self,
        address: &PaymentAddress,
    ) -> Option<[u8; SHIELDED_DIVERSIFIER_INDEX_LEN]> {
        self.incoming_viewing_key
            .diversifier_index(address)
            .map(|index| *index.as_bytes())
            .filter(is_shielded_contact_index)
    }
}

/// Length in bytes of a raw Orchard payment address: an 11-byte
/// diversifier concatenated with a 32-byte `pk_d`. This is the encoding
/// [`PaymentAddress::to_raw_address_bytes`] produces and the one
/// `platform_wallet_manager_shielded_default_address` /
/// `identity_create_from_one_time_key` speak.
pub const ORCHARD_RAW_ADDRESS_LEN: usize = 43;

/// Derive the default raw Orchard payment address (diversifier index 0,
/// external scope) from a 32-byte Orchard spending key.
///
/// This is the standalone, RNG-free deriver behind
/// [`generate_one_time_orchard_key`]. It runs the exact SK → FVK →
/// default-address pipeline that [`OrchardKeySet::from_seed`] uses
/// (`FullViewingKey::from(&sk)` then `address_at(0, External)`), and
/// returns the same 43-byte raw encoding
/// (`super::operations::identity_create_from_one_time_key` derives its
/// scan key from `SpendingKey::from_bytes(sk)` identically). The *inviter*
/// side of an L2 shielded invitation calls this to compute the Orchard
/// recipient it must fund a note to for a given one-time spending key; it
/// is also the cheap round-trip check for [`generate_one_time_orchard_key`].
///
/// # Errors
///
/// Returns [`PlatformWalletError::ShieldedKeyDerivation`] when `sk_bytes`
/// is not a valid Orchard `SpendingKey` scalar — the same validity gate
/// `identity_create_from_one_time_key` applies to a claimed key.
pub fn orchard_address_from_spending_key(
    sk_bytes: &[u8; 32],
) -> Result<[u8; ORCHARD_RAW_ADDRESS_LEN], PlatformWalletError> {
    // By-reference parameter: the caller's (typically `Zeroizing`) buffer is
    // not repeated as a plain by-value array at this boundary. The one
    // unavoidable transient copy is the `from_bytes` argument itself
    // (orchard's API takes the array by value); the RESULT is contained in a
    // [`ScrubOnDrop`] guard so the non-zeroizing `SpendingKey` representation
    // is volatile-scrubbed on every exit path (#4204 finding 1ee08ba70627).
    let sk = ScrubOnDrop(
        Option::<SpendingKey>::from(SpendingKey::from_bytes(*sk_bytes)).ok_or_else(|| {
            PlatformWalletError::ShieldedKeyDerivation(
                "spending key is not a valid Orchard SpendingKey".to_string(),
            )
        })?,
    );
    let fvk = FullViewingKey::from(&*sk);
    Ok(fvk.address_at(0u32, Scope::External).to_raw_address_bytes())
}

/// Generate a fresh one-time Orchard spending key together with its default
/// raw payment address.
///
/// Returns `(spending_key_32, default_address_43)`:
/// - `spending_key_32` — a uniformly random, valid 32-byte Orchard
///   `SpendingKey` scalar, wrapped in [`zeroize::Zeroizing`] so the bearer
///   secret is scrubbed when the caller drops it. These are exactly the bytes
///   `identity_create_from_one_time_key` accepts as its one-time key: both
///   sides round-trip through `SpendingKey::from_bytes`, which stores the
///   scalar bytes verbatim, so `spending_key_32 == sk.to_bytes()`.
/// - `default_address_43` — the address
///   [`orchard_address_from_spending_key`] derives for that key (raw
///   11-byte diversifier ‖ 32-byte `pk_d`).
///
/// This keeps all Orchard key material in Rust: the *inviter* funds a note
/// to `default_address_43`, and a *claimer* handed `spending_key_32`
/// re-derives the viewing keys and spends it.
///
/// The scalar is drawn from the OS CSPRNG ([`OsRng`](rand::rngs::OsRng))
/// and re-rolled until it is a valid Orchard key — an invalid draw is
/// negligibly rare and the same acceptance loop the `orchard` crate's own
/// dummy-key generator runs.
///
/// Uses [`RngCore::try_fill_bytes`] rather than `fill_bytes`: the latter
/// *panics* when the OS entropy source fails. This function is called from a
/// `#[no_mangle] extern "C"` FFI export, where a panic cannot unwind across
/// the C ABI and would abort the whole process before the JNI panic guard can
/// run. Surfacing the entropy failure as a typed
/// [`PlatformWalletError::ShieldedKeyDerivation`] instead lets the FFI layer
/// return a normal error to the host.
pub fn generate_one_time_orchard_key(
) -> Result<(zeroize::Zeroizing<[u8; 32]>, [u8; ORCHARD_RAW_ADDRESS_LEN]), PlatformWalletError> {
    use rand::{rngs::OsRng, RngCore};

    let mut rng = OsRng;
    loop {
        // `Zeroizing` inside the loop, not just on the accepted draw: the
        // acceptance loop can REJECT a draw, and a rejected 32-byte scalar is
        // still fresh CSPRNG key material. A plain `[u8; 32]` would drop at the
        // end of the iteration unscrubbed, leaving discarded near-keys in the
        // stack frame. Wrapping here scrubs every draw — rejected and accepted
        // alike — and carries the accepted one out to the caller still wrapped.
        let mut sk_bytes = zeroize::Zeroizing::new([0u8; 32]);
        rng.try_fill_bytes(sk_bytes.as_mut_slice()).map_err(|e| {
            PlatformWalletError::ShieldedKeyDerivation(format!(
                "OS RNG entropy source failed while generating a one-time Orchard key: {e}"
            ))
        })?;
        if let Some(sk) = Option::<SpendingKey>::from(SpendingKey::from_bytes(*sk_bytes)) {
            // Contain the accepted draw's non-zeroizing `SpendingKey`
            // representation too — the byte buffer is already `Zeroizing`,
            // but this derived form would otherwise die unscrubbed
            // (#4204 finding 1ee08ba70627).
            let sk = ScrubOnDrop(sk);
            let fvk = FullViewingKey::from(&*sk);
            let address = fvk.address_at(0u32, Scope::External).to_raw_address_bytes();
            return Ok((sk_bytes, address));
        }
    }
}

#[cfg(test)]
mod tests;
