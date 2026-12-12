//! Versioned, feature-specific persistence capability contract.
//!
//! Backends attest only the contracts they genuinely round-trip; callers fail closed when any
//! required bit is absent.

/// Version of the bit assignments in [`PersistenceCapabilities`]. Append-only within a version.
pub const PERSISTENCE_CAPABILITIES_VERSION: u32 = 1;

/// Feature-specific persistence capabilities (transparent `u64` mask so unknown bits survive
/// additive upgrades).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct PersistenceCapabilities(u64);

macro_rules! define_capabilities {
    (
        bits { $( $(#[$doc:meta])* $name:ident = $bit:expr => $label:literal ),* $(,)? }
        aliases { $( $(#[$adoc:meta])* $alias:ident = $target:ident ),* $(,)? }
        composites { $( $(#[$cdoc:meta])* $cname:ident = $( $part:ident )|* ),* $(,)? }
    ) => {
        impl PersistenceCapabilities {
            pub const NONE: Self = Self(0);

            $(
                $(#[$doc])*
                pub const $name: Self = Self(1u64 << $bit);
            )*

            $(
                $(#[$adoc])*
                pub const $alias: Self = Self::$target;
            )*

            $(
                $(#[$cdoc])*
                pub const $cname: Self = Self(0 $( | Self::$part.0 )*);
            )*

            const KNOWN: &'static [(Self, &'static str)] = &[
                $( (Self::$name, $label), )*
            ];

            #[cfg(test)]
            const HIGHEST_DECLARED_BIT: u32 = {
                let mut max = 0u32;
                $(
                    let bit: u32 = $bit;
                    if bit > max {
                        max = bit;
                    }
                )*
                max
            };
        }

        const _: () = {
            let mut mask = 0u64;
            let mut count = 0u32;
            let mut highest = 0u32;
            $(
                assert!((mask & (1u64 << $bit)) == 0, "duplicate capability bit");
                mask |= 1u64 << $bit;
                count += 1;
                let bit: u32 = $bit;
                if bit > highest {
                    highest = bit;
                }
            )*
            assert!(count == highest + 1, "capability bits must be contiguous from 0");
            assert!(mask == (1u64 << count) - 1, "capability bits must have no gaps");
        };
    };
}

define_capabilities! {
    bits {
        /// Changeset is committed or rolled back as one unit.
        ATOMIC_CHANGESETS = 0 => "atomic_changesets",
        /// Invitation records can be persisted.
        INVITATIONS = 1 => "invitations",
        /// Asset-lock funding indices and owning account/address-pool state can be persisted.
        ASSET_LOCK_FUNDING_INDICES = 2 => "asset_lock_funding_indices",
        /// Orchard FVKs have paired persist, load, and seedless rebind paths.
        SHIELDED_VIEWING_KEYS = 3 => "shielded_viewing_keys",
        /// Provider special transactions have persist and wallet-restore paths.
        PROVIDER_TRANSACTIONS = 4 => "provider_transactions",
        /// Token balances use lossless unsigned-`u64` storage.
        UNSIGNED_TOKEN_STORAGE = 5 => "unsigned_token_storage",
        /// Pending contact-crypto queue additions and removals survive restart.
        PENDING_CONTACT_CRYPTO = 6 => "pending_contact_crypto",
        /// Core wallet snapshot can be restored after restart.
        WALLET_RESTORE = 7 => "wallet_restore",
        /// DPNS name-state (username marketplace) rows can be persisted.
        DPNS_NAME_STATES = 8 => "dpns_name_states",
        /// Tracked asset-lock rows (status + proof updates) can be persisted.
        TRACKED_ASSET_LOCKS = 9 => "tracked_asset_locks",
        /// Wallet-independent tracked masternodes persist and restore across restarts.
        TRACKED_MASTERNODES = 10 => "tracked_masternodes",
        /// `CoreChangeSet::sweeps` are applied durably in batch order (removal + spend claims).
        CORE_SWEEP_REMOVAL = 11 => "core_sweep_removal",
        /// `PlatformWalletChangeSet::dashpay_payments_overlay` rows are durably applied.
        DASHPAY_PAYMENTS = 12 => "dashpay_payments",
        /// Asset-lock operation UUIDs survive store/load (including consumed tombstones).
        ASSET_LOCK_OPERATION_IDS = 13 => "asset_lock_operation_ids",
        /// Orchard recipient of a shielded asset-lock funding survives store/load.
        ASSET_LOCK_SHIELDED_RECIPIENTS = 14 => "asset_lock_shielded_recipients",
        /// Private contact request scan state (`private_contact_requests_positions`,
        /// `private_shielded_addresses`, and unresolved-payment retention) round-trips.
        PRIVATE_CONTACT_REQUEST_SCAN_STATE = 15 => "private_contact_request_scan_state",
        /// Locked outpoints (`CoreChangeSet::outpoint_locks`) persist and restore.
        OUTPOINT_LOCKS = 16 => "outpoint_locks",
        /// Wallet `P2pqkh` platform addresses persist and restore (`PlatformAddressSyncStartState::p2pqkh`).
        PLATFORM_P2PQKH_ADDRESSES = 17 => "platform_p2pqkh_addresses",
    }
    aliases {
        /// Source-compatible alias for `ASSET_LOCK_FUNDING_INDICES`.
        ACCOUNT_ADDRESS_POOLS = ASSET_LOCK_FUNDING_INDICES,
        /// Source-compatible alias for `PENDING_CONTACT_CRYPTO`.
        DEFERRED_CONTACT_CRYPTO = PENDING_CONTACT_CRYPTO,
    }
    composites {
        /// Required before exporting and funding an invitation voucher.
        INVITATION_CREATION = ATOMIC_CHANGESETS | INVITATIONS | ASSET_LOCK_FUNDING_INDICES | WALLET_RESTORE,
        /// Required for seed-backed FVK persistence and seedless rebind.
        SHIELDED_FVK_RESTART = ATOMIC_CHANGESETS | SHIELDED_VIEWING_KEYS,
        /// Required for private contact request scan state round-trip (atomic un-ignore + rewind).
        PRIVATE_CONTACT_SCAN_STATE_RESTART = ATOMIC_CHANGESETS | PRIVATE_CONTACT_REQUEST_SCAN_STATE,
        /// Required to atomically persist reconciliation of an already-loaded tracked asset lock.
        ASSET_LOCK_RECONCILIATION = ATOMIC_CHANGESETS | TRACKED_ASSET_LOCKS,
        /// Required for durable wallet-drain correlation and funding-key indices.
        WALLET_DRAIN = ASSET_LOCK_RECONCILIATION | WALLET_RESTORE | ASSET_LOCK_FUNDING_INDICES | ASSET_LOCK_OPERATION_IDS,
    }
}

impl PersistenceCapabilities {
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

    /// Stable diagnostic names for set known bits; unknown future bits are omitted.
    pub fn names(self) -> Vec<&'static str> {
        Self::KNOWN
            .iter()
            .filter_map(|(bit, name)| self.contains(*bit).then_some(*name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_bit_values_are_stable() {
        assert_eq!(PERSISTENCE_CAPABILITIES_VERSION, 1);
        let expected = [
            (PersistenceCapabilities::ATOMIC_CHANGESETS, 0x01),
            (PersistenceCapabilities::INVITATIONS, 0x02),
            (PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES, 0x04),
            (PersistenceCapabilities::SHIELDED_VIEWING_KEYS, 0x08),
            (PersistenceCapabilities::PROVIDER_TRANSACTIONS, 0x10),
            (PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE, 0x20),
            (PersistenceCapabilities::PENDING_CONTACT_CRYPTO, 0x40),
            (PersistenceCapabilities::WALLET_RESTORE, 0x80),
            (PersistenceCapabilities::DPNS_NAME_STATES, 0x100),
            (PersistenceCapabilities::TRACKED_ASSET_LOCKS, 0x200),
            (PersistenceCapabilities::TRACKED_MASTERNODES, 0x400),
            (PersistenceCapabilities::CORE_SWEEP_REMOVAL, 0x800),
            (PersistenceCapabilities::DASHPAY_PAYMENTS, 0x1000),
            (PersistenceCapabilities::ASSET_LOCK_OPERATION_IDS, 0x2000),
            (
                PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS,
                0x4000,
            ),
            (
                PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
                0x8000,
            ),
            (PersistenceCapabilities::OUTPOINT_LOCKS, 0x10000),
            (PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES, 0x20000),
            (PersistenceCapabilities::WALLET_DRAIN, 0x2285),
            (PersistenceCapabilities::ASSET_LOCK_RECONCILIATION, 0x201),
        ];
        for (cap, bits) in expected {
            assert_eq!(cap.bits(), bits);
        }
    }

    #[test]
    fn reconciliation_and_missing_bits_behave_as_expected() {
        let required = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS);
        assert_eq!(required, PersistenceCapabilities::ASSET_LOCK_RECONCILIATION);
        for incomplete in [
            PersistenceCapabilities::NONE,
            PersistenceCapabilities::ATOMIC_CHANGESETS,
            PersistenceCapabilities::TRACKED_ASSET_LOCKS,
            PersistenceCapabilities::WALLET_RESTORE,
        ] {
            assert!(!incomplete.contains(PersistenceCapabilities::ASSET_LOCK_RECONCILIATION));
        }

        let actual =
            PersistenceCapabilities::ATOMIC_CHANGESETS.union(PersistenceCapabilities::INVITATIONS);
        assert_eq!(
            actual
                .missing(PersistenceCapabilities::INVITATION_CREATION)
                .names(),
            vec!["asset_lock_funding_indices", "wallet_restore"]
        );
    }

    #[test]
    fn every_declared_bit_has_a_stable_name() {
        for shift in 0..=PersistenceCapabilities::HIGHEST_DECLARED_BIT {
            let bit = PersistenceCapabilities::from_bits_retain(1u64 << shift);
            assert_eq!(bit.names().len(), 1, "bit 1 << {shift} has no name");
        }
        let above = PersistenceCapabilities::from_bits_retain(
            1u64 << (PersistenceCapabilities::HIGHEST_DECLARED_BIT + 1),
        );
        assert!(above.names().is_empty());
    }
}
