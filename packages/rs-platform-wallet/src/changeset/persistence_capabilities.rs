//! Versioned, feature-specific persistence capability contract.
//!
//! Persistence implementations attest only the features they can actually
//! round-trip. Callers compose the bits required by an operation and fail
//! closed when any bit is absent; a generic "durable" boolean cannot express
//! that an otherwise transactional backend is missing one feature callback.

/// Version of the bit assignments in [`PersistenceCapabilities`].
///
/// Bit meanings are append-only within a version. Existing values must never
/// be renumbered or reused, including after a capability is retired.
pub const PERSISTENCE_CAPABILITIES_VERSION: u32 = 1;

/// Feature-specific persistence capabilities.
///
/// This is a transparent `u64` wrapper rather than a Rust enum so unknown bits
/// survive additive upgrades. Bits describe persistence contracts, not product
/// feature flags: hosts must not set a bit merely because a schema/table exists
/// when the corresponding contract's required paths are not all reachable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct PersistenceCapabilities(u64);

impl PersistenceCapabilities {
    pub const NONE: Self = Self(0);

    /// A changeset is committed or rolled back as one unit.
    pub const ATOMIC_CHANGESETS: Self = Self(1 << 0);
    /// Invitation records can be persisted.
    pub const INVITATIONS: Self = Self(1 << 1);
    /// Asset-lock funding indices and their owning account/address-pool state
    /// can be persisted. Restart hydration is the separate `WALLET_RESTORE`
    /// contract and operation composites require it where needed.
    pub const ASSET_LOCK_FUNDING_INDICES: Self = Self(1 << 2);
    /// Source-compatible alias for the original capability name.
    pub const ACCOUNT_ADDRESS_POOLS: Self = Self::ASSET_LOCK_FUNDING_INDICES;
    /// Orchard FVKs have paired persist, load, and load-allocation-free paths.
    pub const SHIELDED_VIEWING_KEYS: Self = Self(1 << 3);
    /// Provider special transactions have persist and wallet-restore paths.
    pub const PROVIDER_TRANSACTIONS: Self = Self(1 << 4);
    /// Token balances are stored through a lossless unsigned-`u64` contract.
    pub const UNSIGNED_TOKEN_STORAGE: Self = Self(1 << 5);
    /// Pending contact-crypto queue additions and removals survive restart.
    pub const PENDING_CONTACT_CRYPTO: Self = Self(1 << 6);
    /// Source-compatible alias for the original capability name.
    pub const DEFERRED_CONTACT_CRYPTO: Self = Self::PENDING_CONTACT_CRYPTO;
    /// A persisted core wallet snapshot can be loaded after process restart.
    pub const WALLET_RESTORE: Self = Self(1 << 7);
    /// DPNS name-state (username marketplace) rows can be persisted.
    pub const DPNS_NAME_STATES: Self = Self(1 << 8);
    /// Tracked asset-lock rows, including status and proof updates, can be
    /// persisted. Restart hydration is the separate `WALLET_RESTORE` contract.
    pub const TRACKED_ASSET_LOCKS: Self = Self(1 << 9);
    /// Tracked (wallet-independent) masternodes are persisted AND restored
    /// across restarts
    /// ([`persist_tracked_masternodes`](super::PlatformWalletPersistence::persist_tracked_masternodes)
    /// / [`load_tracked_masternodes`](super::PlatformWalletPersistence::load_tracked_masternodes)).
    /// Without this bit, tracking is session-scoped.
    pub const TRACKED_MASTERNODES: Self = Self(1 << 10);
    /// A stored `CoreChangeSet` whose `sweeps` are non-empty is durably
    /// applied batch by batch and in order: each swept transaction and its
    /// outputs are excluded from every restore and enumeration path (whether
    /// by physical deletion or a durable marker), each released outpoint is
    /// freed unless a later surviving claim supersedes that release, and each
    /// non-released input retains a durable spend claim even when its funding
    /// TXO has not materialized yet. Physical row deletion is an
    /// implementation detail, not the contract — the in-tree stores keep an
    /// inert globally-swept row until every wallet's scoped cleanup lands,
    /// and a detached tombstone MUST outlive its loser or the consumed coin
    /// later reads unspent. On the FFI surface sweeps travel through the
    /// persistence extension's size-negotiated sweep callback — a slot Rust
    /// never reads unless the host's declared `struct_size` proved it exists
    /// — so an older host processes the rest of the round, returns success,
    /// and never sees the sweeps at all; this bit tells the wallet that the
    /// removal half was implemented rather than silently truncated.
    ///
    /// # What this bit does NOT cover: collection
    ///
    /// Retention is in the contract, collection is not. A tombstone stamped
    /// with its winner's mined height becomes collectible at
    /// `min(chainlock_height, synced_height)`, and a non-Rust host learns
    /// the chainlock half only through the extension's separate
    /// chain-lock-height slot. That slot is deliberately NOT required here:
    /// gating removal on it would refuse the rounds of a host that
    /// implements removal but not collection, freezing its watermark over
    /// what is only unbounded retention. Such a host is correct but keeps
    /// stamped tombstones forever — holding a coin spent is the safe
    /// direction, and never leaks one back into the unspent set. A host
    /// that wants the rows collected must wire the chain-lock-height slot
    /// as well; both in-tree mobile persisters do.
    pub const CORE_SWEEP_REMOVAL: Self = Self(1 << 11);
    /// A stored changeset's `dashpay_payments_overlay` rows are durably
    /// applied. This is what lets the wallet-event adapter couple a sweep's
    /// payment consequence (`Pending → Failed` for the losers' sent
    /// entries) to the sweep's own atomic store round: the flip is staged
    /// onto the round ONLY for a backend attesting this bit, because a
    /// sweep never re-emits once its round is durable — an
    /// accepted-and-ignored overlay would leave the adapter believing a
    /// flip persisted that a host without a payments store silently
    /// dropped. A non-attesting backend keeps the in-memory flip (the
    /// truthful session state; the transaction IS dead) with nothing
    /// round-coupled — funds-safe, since payment entries are display
    /// metadata; the funds-critical half of the sweep still gates on
    /// `CORE_SWEEP_REMOVAL`. On the FFI surface Rust honours the
    /// declaration only when `on_persist_dashpay_payments_fn` is actually
    /// wired.
    pub const DASHPAY_PAYMENTS: Self = Self(1 << 12);
    /// Asset-lock operation UUIDs survive store/load, including consumed tombstones.
    /// Missing or malformed persistence data fails load rather than becoming an
    /// empty result. Required before a wallet drain can treat absence as not sent.
    pub const ASSET_LOCK_OPERATION_IDS: Self = Self(1 << 13);

    /// The Orchard recipient of a shielded asset-lock funding survives
    /// store/load with its row, so a resume after restart pays the recipient
    /// the user confirmed. Reported, not required: a backend without it loads
    /// such rows with no recipient, and a resume then accepts the caller's
    /// (the pre-recipient behaviour).
    pub const ASSET_LOCK_SHIELDED_RECIPIENTS: Self = Self(1 << 14);

    /// The private contact request sync's scan state round-trips: each
    /// identity's read position in DashPay's private contact request store
    /// (`ContactChangeSet::private_contact_requests_positions`) and each
    /// private contact's shielded address
    /// (`ContactChangeSet::private_shielded_addresses`, with its removals)
    /// are stored, and loading restores them onto each `ManagedIdentity`
    /// (`ManagedIdentity::apply_private_contact_requests_position`,
    /// `ManagedIdentity::apply_private_shielded_address`), so a relaunch
    /// reads the store from where it stopped. Without this bit nothing of
    /// it is written, a restored value is dropped, and each launch reads the
    /// store from its start.
    ///
    /// Honoured only together with [`Self::ATOMIC_CHANGESETS`]
    /// ([`Self::PRIVATE_CONTACT_SCAN_STATE_RESTART`]): the scan state is written
    /// in changesets that must commit whole, so a backend declaring this bit
    /// alone is treated as keeping none of it.
    ///
    /// A backend declaring it keeps a position record whose
    /// `private_payments_unresolved` is set when it removes the record's
    /// wallet or purges that wallet's rows, until a record stored cleared for
    /// the same wallet and owner replaces it, and returns such records for a
    /// wallet it no longer holds in
    /// `ClientStartState::retained_private_contact_scan_states`. The marker
    /// stands for a private payment that may still execute: a wallet
    /// registered again under the id holds the identity it names, in every
    /// build, until a restoration from the shielded store's journal shows the
    /// payment resolved. The wallet itself never asks for a marked record to
    /// be deleted: `PlatformWalletManager::remove_wallet` stores nothing, and
    /// `IdentityManager::remove_identity` refuses while the identity's record
    /// is marked.
    pub const PRIVATE_CONTACT_REQUEST_SCAN_STATE: Self = Self(1 << 15);

    /// Locked outpoints (masternode collateral, and outpoints locked by hand)
    /// are persisted AND restored: a stored `CoreChangeSet`'s
    /// `outpoint_locks` are durably applied, a lock kept whether or not its
    /// coin has a row yet, and a restart hands every stored lock back to the
    /// wallet. Without this bit a lock lasts for the session, and a
    /// collateral is locked again only when the wallet sees its registration
    /// again. On the FFI surface locks travel through the persistence
    /// extension's size-negotiated persist slot and come back through its
    /// load and free slots; all three must be wired.
    pub const OUTPOINT_LOCKS: Self = Self(1 << 16);
    /// The wallet's `P2pqkh` platform addresses are persisted AND restored:
    /// a stored `PlatformAddressChangeSet`'s `p2pqkh_addresses` are durably
    /// applied (each address under where its key is derived, its proven
    /// balance when the entry carries one, its used marker once set), and a
    /// restart hands every stored address back in
    /// `PlatformAddressSyncStartState::p2pqkh`.
    ///
    /// Required, not only reported. Such an address derives from the wallet's
    /// seed alone, which a stored wallet does not hold, so an address that
    /// is not stored is one a restarted wallet no longer watches, and what
    /// is paid to it stays out of sight until the seed is handed in again.
    /// A wallet therefore holds these addresses only on a backend that
    /// declares this bit: without it none is derived at registration, none
    /// can be derived later, and so none is offered to receive at or
    /// accepted as the wallet's own recipient of a funding.
    pub const PLATFORM_P2PQKH_ADDRESSES: Self = Self(1 << 17);

    /// The identity an unbound identity top-up (`IdentityTopUpNotBound`) was
    /// built to pay survives store/load with its row, so a resume after
    /// restart pays that identity and refuses another. Required, unlike
    /// [`Self::ASSET_LOCK_SHIELDED_RECIPIENTS`]: the recipient is not on chain
    /// and an unbound lock without one cannot be resumed until a recipient is
    /// assigned, so the wallet does not build an unbound top-up lock for a
    /// backend that would lose it on restart. A backend attesting it also
    /// implements
    /// [`assign_asset_lock_identity_recipient`](crate::changeset::PlatformWalletPersistence::assign_asset_lock_identity_recipient),
    /// which records an assigned recipient alone on the stored row.
    pub const ASSET_LOCK_IDENTITY_RECIPIENTS: Self = Self(1 << 18);
    /// The Platform addresses an external Platform-address funding
    /// (`fund_from_asset_lock_external`) was built to pay survive store/load
    /// with its row, so a resume after restart pays those recipients or is
    /// refused, and never consumes the lock as an owned top-up. Required, as
    /// [`Self::ASSET_LOCK_IDENTITY_RECIPIENTS`] is: nothing on chain names the
    /// payee, and a backend that lost the record would reload the lock as an
    /// owned one, so the wallet builds no external funding for it.
    pub const ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS: Self = Self(1 << 19);

    /// Index of the highest bit declared above. It lives here, beside the
    /// constants, so adding a bit and bumping this is one edit in one place
    /// — and `every_declared_bit_has_a_stable_name` walks up to it, so a new
    /// bit that never reaches `KNOWN` fails a test instead of gating
    /// behaviour invisibly. The same test asserts nothing above it is named,
    /// which is what catches a bit added without bumping this.
    const HIGHEST_DECLARED_BIT: u32 = 19;

    /// Capabilities required before exporting and funding an invitation voucher.
    pub const INVITATION_CREATION: Self = Self(
        Self::ATOMIC_CHANGESETS.0
            | Self::INVITATIONS.0
            | Self::ASSET_LOCK_FUNDING_INDICES.0
            | Self::WALLET_RESTORE.0,
    );

    /// Capabilities required for seed-backed FVK persistence and seedless rebind.
    pub const SHIELDED_FVK_RESTART: Self =
        Self(Self::ATOMIC_CHANGESETS.0 | Self::SHIELDED_VIEWING_KEYS.0);

    /// Capabilities required for the private contact request scan state to
    /// round-trip, and so for a private contact request to be paid for: the
    /// state itself, and atomic changesets. An un-ignore stores the sender's
    /// removal and the read-position rewind it brings in one changeset; a
    /// backend committing the removal without the rewind would, after a
    /// restart, read on past the requests passed over while the sender was
    /// ignored, and nothing would read them again.
    pub const PRIVATE_CONTACT_SCAN_STATE_RESTART: Self =
        Self(Self::ATOMIC_CHANGESETS.0 | Self::PRIVATE_CONTACT_REQUEST_SCAN_STATE.0);

    /// Capabilities required to atomically persist reconciliation of an
    /// already-loaded tracked asset lock.
    pub const ASSET_LOCK_RECONCILIATION: Self =
        Self(Self::ATOMIC_CHANGESETS.0 | Self::TRACKED_ASSET_LOCKS.0);

    /// Capabilities required to build an unbound identity top-up lock, or
    /// assign one a recipient: the recipient itself, atomic changesets (the
    /// recipient reaches an FFI host in a callback of its own beside the
    /// lock's row, and a crash between two committed writes would restore a
    /// signed lock that records no recipient), and the funding indices (the
    /// stored address pool is the only record of the credit output's key,
    /// which a resume after a restart signs the top-up with).
    pub const IDENTITY_RECIPIENT_TOP_UP: Self = Self(
        Self::ATOMIC_CHANGESETS.0
            | Self::ASSET_LOCK_FUNDING_INDICES.0
            | Self::ASSET_LOCK_IDENTITY_RECIPIENTS.0,
    );

    /// Capabilities required to build an external Platform-address funding,
    /// for the reasons [`Self::IDENTITY_RECIPIENT_TOP_UP`] gives: the
    /// recipients themselves, atomic changesets (they reach an FFI host in a
    /// callback of their own beside the lock's row) and the funding indices
    /// (the only record of the credit output's key a resume signs with).
    /// And whatever finishing the payment needs, so a backend allowed to
    /// fund one can also complete it: the lock's row with its status updates
    /// ([`Self::TRACKED_ASSET_LOCKS`], which every resume of an external
    /// funding requires and without which a `Consumed` status is lost), and
    /// the restore that hands the row back after a restart
    /// ([`Self::WALLET_RESTORE`]).
    pub const EXTERNAL_PLATFORM_ADDRESS_FUNDING: Self = Self(
        Self::ATOMIC_CHANGESETS.0
            | Self::ASSET_LOCK_FUNDING_INDICES.0
            | Self::WALLET_RESTORE.0
            | Self::TRACKED_ASSET_LOCKS.0
            | Self::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS.0,
    );

    /// Durable correlation and funding-key indices required for wallet drain.
    pub const WALLET_DRAIN: Self = Self(
        Self::ASSET_LOCK_RECONCILIATION.0
            | Self::WALLET_RESTORE.0
            | Self::ASSET_LOCK_FUNDING_INDICES.0
            | Self::ASSET_LOCK_OPERATION_IDS.0,
    );

    pub const fn from_bits_retain(bits: u64) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }

    pub const fn missing(self, required: Self) -> Self {
        Self(required.0 & !self.0)
    }

    /// Stable names for diagnostics. Unknown future bits are intentionally
    /// omitted; their numeric mask remains available through [`Self::bits`].
    pub fn names(self) -> Vec<&'static str> {
        const KNOWN: &[(PersistenceCapabilities, &str)] = &[
            (
                PersistenceCapabilities::ATOMIC_CHANGESETS,
                "atomic_changesets",
            ),
            (PersistenceCapabilities::INVITATIONS, "invitations"),
            (
                PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES,
                "asset_lock_funding_indices",
            ),
            (
                PersistenceCapabilities::SHIELDED_VIEWING_KEYS,
                "shielded_viewing_keys",
            ),
            (
                PersistenceCapabilities::PROVIDER_TRANSACTIONS,
                "provider_transactions",
            ),
            (
                PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE,
                "unsigned_token_storage",
            ),
            (
                PersistenceCapabilities::PENDING_CONTACT_CRYPTO,
                "pending_contact_crypto",
            ),
            (PersistenceCapabilities::WALLET_RESTORE, "wallet_restore"),
            (
                PersistenceCapabilities::DPNS_NAME_STATES,
                "dpns_name_states",
            ),
            (
                PersistenceCapabilities::TRACKED_ASSET_LOCKS,
                "tracked_asset_locks",
            ),
            (
                PersistenceCapabilities::TRACKED_MASTERNODES,
                "tracked_masternodes",
            ),
            (
                PersistenceCapabilities::CORE_SWEEP_REMOVAL,
                "core_sweep_removal",
            ),
            (
                PersistenceCapabilities::DASHPAY_PAYMENTS,
                "dashpay_payments",
            ),
            (
                PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS,
                "asset_lock_operation_ids",
            ),
            (
                PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS,
                "asset_lock_shielded_recipients",
            ),
            (
                PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
                "private_contact_request_scan_state",
            ),
            (PersistenceCapabilities::OUTPOINT_LOCKS, "outpoint_locks"),
            (
                PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES,
                "platform_p2pqkh_addresses",
            ),
            (
                PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS,
                "asset_lock_identity_recipients",
            ),
            (
                PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
                "asset_lock_platform_address_recipients",
            ),
        ];

        KNOWN
            .iter()
            .filter_map(|(bit, name)| self.contains(*bit).then_some(*name))
            .collect()
    }
}

/// Ties `HIGHEST_DECLARED_BIT` to the bit that actually is the highest.
///
/// Bumping one without the other stops the build here instead of silently
/// shrinking what `every_declared_bit_has_a_stable_name` walks — the test
/// would then pass while a real bit sat outside its range, which is the
/// failure the test exists to catch. Written as a module-level `const _` so
/// it is evaluated in every build, test or not.
const _: () = assert!(
    PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS.bits()
        == 1u64 << PersistenceCapabilities::HIGHEST_DECLARED_BIT,
    "HIGHEST_DECLARED_BIT must name the highest declared capability bit"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_bit_values_are_stable() {
        assert_eq!(PERSISTENCE_CAPABILITIES_VERSION, 1);
        assert_eq!(PersistenceCapabilities::ATOMIC_CHANGESETS.bits(), 0x01);
        assert_eq!(PersistenceCapabilities::INVITATIONS.bits(), 0x02);
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES.bits(),
            0x04
        );
        assert_eq!(PersistenceCapabilities::SHIELDED_VIEWING_KEYS.bits(), 0x08);
        assert_eq!(PersistenceCapabilities::PROVIDER_TRANSACTIONS.bits(), 0x10);
        assert_eq!(PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE.bits(), 0x20);
        assert_eq!(PersistenceCapabilities::PENDING_CONTACT_CRYPTO.bits(), 0x40);
        assert_eq!(PersistenceCapabilities::WALLET_RESTORE.bits(), 0x80);
        assert_eq!(PersistenceCapabilities::DPNS_NAME_STATES.bits(), 0x100);
        assert_eq!(PersistenceCapabilities::TRACKED_ASSET_LOCKS.bits(), 0x200);
        assert_eq!(PersistenceCapabilities::TRACKED_MASTERNODES.bits(), 0x400);
        assert_eq!(PersistenceCapabilities::CORE_SWEEP_REMOVAL.bits(), 0x800);
        assert_eq!(PersistenceCapabilities::DASHPAY_PAYMENTS.bits(), 0x1000);
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS.bits(),
            0x2000
        );
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS.bits(),
            0x4000
        );
        assert_eq!(
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE.bits(),
            0x8000
        );
        assert_eq!(PersistenceCapabilities::OUTPOINT_LOCKS.bits(), 0x10000);
        assert_eq!(
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES.bits(),
            0x20000
        );
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS.bits(),
            0x40000
        );
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS.bits(),
            0x80000
        );
        assert_eq!(PersistenceCapabilities::WALLET_DRAIN.bits(), 0x2285);
        assert_eq!(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION.bits(),
            0x201
        );
    }

    #[test]
    fn reconciliation_requires_atomic_tracked_asset_lock_persistence() {
        let required = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS);
        assert!(required.contains(PersistenceCapabilities::ASSET_LOCK_RECONCILIATION));
        assert_eq!(required, PersistenceCapabilities::ASSET_LOCK_RECONCILIATION);
        for incomplete in [
            PersistenceCapabilities::NONE,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
            PersistenceCapabilities::TRACKED_ASSET_LOCKS,
            PersistenceCapabilities::WALLET_RESTORE,
        ] {
            assert!(!incomplete.contains(PersistenceCapabilities::ASSET_LOCK_RECONCILIATION));
        }
    }

    #[test]
    fn required_sets_report_only_missing_bits() {
        let actual =
            PersistenceCapabilities::ATOMIC_CHANGESETS.union(PersistenceCapabilities::INVITATIONS);
        let missing = actual.missing(PersistenceCapabilities::INVITATION_CREATION);
        assert_eq!(
            missing.names(),
            vec!["asset_lock_funding_indices", "wallet_restore"]
        );
    }

    /// Every declarable bit must be nameable. A bit missing from `KNOWN`
    /// still gates behaviour but vanishes from every diagnostic that
    /// reports capabilities by name, so a host debugging why its rows
    /// never landed sees nothing about the capability that withheld them
    /// — the shape `DASHPAY_PAYMENTS` would have had if it had shipped
    /// without its `KNOWN` entry, which is what this test now prevents for
    /// every bit added after it.
    #[test]
    fn every_declared_bit_has_a_stable_name() {
        // Derived from the declared set, not hardcoded: a hardcoded bound
        // stops at today's highest bit, so the NEXT bit added without a
        // `KNOWN` entry would gate behaviour while staying invisible to
        // every `names()`-based diagnostic — exactly what this test exists
        // to prevent. Walking the whole width cannot go stale.
        for shift in 0..=PersistenceCapabilities::HIGHEST_DECLARED_BIT {
            let bit = PersistenceCapabilities::from_bits_retain(1u64 << shift);
            assert_eq!(
                bit.names().len(),
                1,
                "bit 1 << {shift} is declarable but has no name in KNOWN"
            );
        }
        // Keeps the bound honest: a bit added above without bumping
        // `HIGHEST_DECLARED_BIT` would otherwise sit outside the loop and
        // stay invisible, which is the very failure the loop guards.
        let above = PersistenceCapabilities::from_bits_retain(
            1u64 << (PersistenceCapabilities::HIGHEST_DECLARED_BIT + 1),
        );
        assert!(
            above.names().is_empty(),
            "bit 1 << {} is named, so HIGHEST_DECLARED_BIT is stale",
            PersistenceCapabilities::HIGHEST_DECLARED_BIT + 1
        );
    }
}
