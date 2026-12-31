use crate::balances::credits::CREDITS_PER_DUFF;
use crate::fee::Credits;
use crate::identity::IdentityPublicKey;
use crate::prelude::UserFeeIncrease;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::state_transitions::identity::identity_create_fee_estimate::{
    estimated_identity_create_fee, ASSET_LOCK_OUTPOINT_STORAGE_BYTES,
};
use crate::state_transition::StateTransitionEstimatedFeeValidation;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

// The lock signature plus the transition header, counts and length prefixes.
const IDENTITY_CREATE_NON_PROOF_FRAMING_BYTES: u64 = 65 + 128;
const DEFAULT_ASSET_LOCK_PROOF_ALLOWANCE_BYTES: u64 = 512 - IDENTITY_CREATE_NON_PROOF_FRAMING_BYTES;

impl StateTransitionEstimatedFeeValidation for IdentityCreateTransition {
    fn calculate_min_required_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match platform_version
            .dpp
            .state_transitions
            .identities
            .calculate_min_required_fee_on_identity_create_transition
        {
            0 => Ok(self.calculate_min_required_fee_v0(platform_version)),
            1 => Ok(self.calculate_min_required_fee_v1(platform_version)),
            v => Err(ProtocolError::UnknownVersionError(format!(
                "Unknown calculate_min_required_fee version for IdentityCreateTransition {v}"
            ))),
        }
    }
}

impl IdentityCreateTransition {
    fn calculate_min_required_fee_v0(&self, platform_version: &PlatformVersion) -> Credits {
        platform_version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .required_asset_lock_duff_balance_for_processing_start_for_identity_create
            * CREDITS_PER_DUFF
    }

    fn calculate_min_required_fee_v1(&self, platform_version: &PlatformVersion) -> Credits {
        let min_fees = &platform_version.fee_version.state_transition_min_fees;
        let base_cost = min_fees.identity_create_base_cost;
        let asset_lock_base_cost = platform_version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .required_asset_lock_duff_balance_for_processing_start_for_identity_create
            * CREDITS_PER_DUFF;
        let keys_in_creation = self.public_keys().len();
        base_cost.saturating_add(
            asset_lock_base_cost.saturating_add(
                min_fees
                    .identity_key_in_creation_cost
                    .saturating_mul(keys_in_creation as u64),
            ),
        )
    }

    /// An estimate, for funding, of the credits Drive takes from the asset lock of an
    /// identity create registering `public_keys`, submitted with `user_fee_increase`, at
    /// `platform_version`: its storage and processing fee, by the model of the identity create
    /// fee estimate (the bytes the create stores, priced by the version's storage schedule, the
    /// processing raised by `user_fee_increase` percent as Drive raises it, with a margin).
    ///
    /// The 512-byte allowance for the proof, lock signature and framing, together with the
    /// margin, covers a ChainLock proof (about 40 bytes) or a typical one- or two-input
    /// InstantSend proof. With a concrete proof, especially a multi-input InstantSend proof,
    /// use [`Self::estimated_fee_for_keys_with_proof_bytes`].
    ///
    /// Not consensus: Drive meters the fee from the operations it runs, and nothing validates
    /// against this number. A client sizes a lock by it ([`Self::estimated_funding_for_keys`]
    /// adds the processing floor), with the fee increase it submits the create with. It errs
    /// high, by 12 to 15 percent for the key sets a wallet registers at no fee increase, and
    /// more as the increase grows, which multiplies the headroom the processing bound keeps for
    /// a live network's deeper trees: by 13 percent at 100 percent for the four `ML_DSA_65` keys
    /// of a new identity, by 28 at 2,000 percent.
    pub fn estimated_fee_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        Self::estimated_fee_for_keys_with_proof_bytes(
            public_keys,
            DEFAULT_ASSET_LOCK_PROOF_ALLOWANCE_BYTES,
            user_fee_increase,
            platform_version,
        )
    }

    /// Like [`Self::estimated_fee_for_keys`], with the proof's actual size from
    /// [`AssetLockProof::serialized_len_in_state_transition`](crate::prelude::AssetLockProof::serialized_len_in_state_transition).
    pub fn estimated_fee_for_keys_with_proof_bytes<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        proof_bytes: u64,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        estimated_identity_create_fee(
            public_keys,
            ASSET_LOCK_OUTPOINT_STORAGE_BYTES,
            proof_bytes.saturating_add(IDENTITY_CREATE_NON_PROOF_FRAMING_BYTES),
            0,
            user_fee_increase,
            platform_version,
        )
    }

    /// An estimate, for funding, of the credits an asset lock must hold for an identity create
    /// registering `public_keys`, submitted with `user_fee_increase`, at `platform_version` to
    /// succeed: the larger of the processing floor the lock must reach before Drive processes
    /// the create
    /// ([`StateTransitionEstimatedFeeValidation::calculate_min_required_fee_with_user_fee_increase`],
    /// the version's own rule, which the fee increase raises from protocol version 16) and the
    /// fee Drive takes
    /// ([`Self::estimated_fee_for_keys`]). The new identity holds what the lock has above the
    /// fee.
    ///
    /// The allowance covers a ChainLock proof (about 40 bytes) or a typical one- or
    /// two-input InstantSend proof. For a concrete proof, especially a multi-input
    /// InstantSend proof, use [`Self::estimated_funding_for_keys_with_proof_bytes`].
    ///
    /// Not consensus, as [`Self::estimated_fee_for_keys`] is not.
    pub fn estimated_funding_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        Self::estimated_funding_for_keys_with_proof_bytes(
            public_keys,
            DEFAULT_ASSET_LOCK_PROOF_ALLOWANCE_BYTES,
            user_fee_increase,
            platform_version,
        )
    }

    /// Like [`Self::estimated_funding_for_keys`], with the serialized proof size used by
    /// [`Self::estimated_fee_for_keys_with_proof_bytes`]. The processing floor is unchanged.
    pub fn estimated_funding_for_keys_with_proof_bytes<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        proof_bytes: u64,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let public_keys: Vec<&IdentityPublicKey> = public_keys.into_iter().collect();
        let floor = IdentityCreateTransition::from(IdentityCreateTransitionV0 {
            public_keys: public_keys.iter().copied().map(Into::into).collect(),
            user_fee_increase,
            ..Default::default()
        })
        .calculate_min_required_fee_with_user_fee_increase(platform_version)?;
        let fee = Self::estimated_fee_for_keys_with_proof_bytes(
            public_keys,
            proof_bytes,
            user_fee_increase,
            platform_version,
        )?;
        Ok(floor.max(fee))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::contract_bounds::ContractBounds;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{KeyType, Purpose, SecurityLevel};
    use crate::prelude::Identifier;
    use crate::serialization::PlatformSerializable;
    use crate::state_transition::state_transitions::identity::identity_create_fee_estimate::{
        ESTIMATE_MARGIN_PERCENT, IDENTITY_STORAGE_BYTES, KEY_STORAGE_OVERHEAD_BYTES,
        PROCESSING_CHARGES_PER_STORED_BYTE,
    };

    fn key(id: u32, key_type: KeyType, bounds: Option<ContractBounds>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: bounds,
            key_type,
            read_only: false,
            data: vec![2; key_type.default_size()].into(),
            disabled_at: None,
        }
        .into()
    }

    /// Drive holds the lock to its minimum raised by the increase from protocol version 16, so
    /// a lock sized by this estimate has to hold that much.
    #[test]
    fn should_fund_the_minimum_raised_by_the_fee_increase_from_protocol_version_16() {
        let public_key = key(0, KeyType::ECDSA_HASH160, None);
        for (version, percent) in [
            (PlatformVersion::get(15).unwrap(), 100),
            (PlatformVersion::latest(), 200),
        ] {
            let fee = |increase| {
                IdentityCreateTransition::estimated_fee_for_keys([&public_key], increase, version)
                    .unwrap()
            };
            let funding = |increase| {
                IdentityCreateTransition::estimated_funding_for_keys(
                    [&public_key],
                    increase,
                    version,
                )
                .unwrap()
            };
            let minimum = 208_500_000;
            assert_eq!(funding(0), minimum.max(fee(0)));
            assert_eq!(funding(100), (minimum * percent / 100).max(fee(100)));
        }
    }

    #[test]
    fn should_charge_no_signature_bytes_for_script_and_eddsa_hash_keys() {
        for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            for kind in [KeyType::BIP13_SCRIPT_HASH, KeyType::EDDSA_25519_HASH160] {
                let public_key = key(0, kind, None);
                let bytes = public_key.serialize_to_bytes().unwrap().len() as u64;
                let stored = IDENTITY_STORAGE_BYTES
                    + ASSET_LOCK_OUTPOINT_STORAGE_BYTES
                    + KEY_STORAGE_OVERHEAD_BYTES
                    + bytes;
                let storage = &version.fee_version.storage;
                let base = stored
                    * (storage.storage_disk_usage_credit_per_byte
                        + storage.storage_processing_credit_per_byte
                            * PROCESSING_CHARGES_PER_STORED_BYTE)
                    + kind.proof_of_possession_verify_cost(version).unwrap();
                let archive = if version.dpp.methods.archive_fee.is_some() {
                    (512 + bytes) * version.fee_version.archive.transaction_credit_per_byte
                } else {
                    0
                };
                assert_eq!(
                    IdentityCreateTransition::estimated_fee_for_keys([&public_key], 0, version)
                        .unwrap(),
                    base + base * ESTIMATE_MARGIN_PERCENT / 100 + archive
                );
            }
        }
    }

    #[test]
    fn should_price_the_serialized_asset_lock_proof_only_when_archive_fees_apply() {
        let keys: Vec<_> = (0..4).map(|id| key(id, KeyType::ML_DSA_65, None)).collect();
        for (version, rate) in [
            (PlatformVersion::get(15).unwrap(), 0),
            (PlatformVersion::latest(), 6_750),
        ] {
            let fee = |bytes| {
                IdentityCreateTransition::estimated_fee_for_keys_with_proof_bytes(
                    &keys, bytes, 0, version,
                )
                .unwrap()
            };
            let funding = |bytes| {
                IdentityCreateTransition::estimated_funding_for_keys_with_proof_bytes(
                    &keys, bytes, 0, version,
                )
                .unwrap()
            };
            assert_eq!(fee(8_000) - fee(40), (8_000 - 40) * rate);
            assert_eq!(funding(8_000) - funding(40), (8_000 - 40) * rate);
            assert_eq!(
                fee(512 - 65 - 128),
                IdentityCreateTransition::estimated_fee_for_keys(&keys, 0, version).unwrap()
            );
            assert_eq!(
                funding(512 - 65 - 128),
                IdentityCreateTransition::estimated_funding_for_keys(&keys, 0, version).unwrap()
            );
        }
    }

    /// Each key adds to the estimate by its size, and a contract bound adds to it too.
    #[test]
    fn should_grow_the_estimate_with_each_key_by_its_size() {
        let latest = PlatformVersion::latest();
        let none =
            IdentityCreateTransition::estimated_fee_for_keys([], 0, latest).expect("an estimate");
        let secp256k1 = key(0, KeyType::ECDSA_SECP256K1, None);
        let ml_dsa_65 = key(0, KeyType::ML_DSA_65, None);
        let bound = key(
            0,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([1; 32]),
            }),
        );
        let estimate = |key: &IdentityPublicKey| {
            IdentityCreateTransition::estimated_fee_for_keys([key], 0, latest).expect("an estimate")
        };
        assert!(estimate(&secp256k1) > none);
        assert!(estimate(&ml_dsa_65) > estimate(&secp256k1));
        assert!(estimate(&bound) > estimate(&secp256k1));
        let storage_per_byte = latest
            .fee_version
            .storage
            .storage_disk_usage_credit_per_byte;
        let size_difference =
            (KeyType::ML_DSA_65.default_size() - KeyType::ECDSA_SECP256K1.default_size()) as u64;
        assert!(estimate(&ml_dsa_65) - estimate(&secp256k1) >= size_difference * storage_per_byte);
    }

    /// A user fee increase raises the processing component only: at 100 percent the estimate
    /// grows by the processing it counts, a small part of the fee of keys whose storage
    /// dominates, and not by the storage. It grows with the increase.
    #[test]
    fn should_raise_only_the_processing_by_the_user_fee_increase() {
        let latest = PlatformVersion::latest();
        let keys: Vec<IdentityPublicKey> =
            (0..4).map(|id| key(id, KeyType::ML_DSA_65, None)).collect();
        let estimate = |user_fee_increase| {
            IdentityCreateTransition::estimated_fee_for_keys(&keys, user_fee_increase, latest)
                .expect("an estimate")
        };
        let doubled_processing = estimate(100) - estimate(0);
        assert!(doubled_processing > 0);
        assert!(
            doubled_processing < estimate(0) / 10,
            "the storage was raised too: {doubled_processing} of {}",
            estimate(0)
        );
        assert!(estimate(2_000) > estimate(100));
        assert_eq!(
            IdentityCreateTransition::estimated_funding_for_keys(&keys, 100, latest)
                .expect("an estimate"),
            estimate(100)
        );
    }

    /// A key's proof of possession is counted at what execution charges for it
    /// (`KeyType::proof_of_possession_verify_cost`): nothing for an `ML_DSA_65_HASH256` or an
    /// `ML_DSA_65_ECDSA_P384_HASH256` key, which is added without a signature, though a
    /// signature made with one costs its full rate.
    #[test]
    fn should_count_no_proof_of_possession_for_a_key_added_without_one() {
        let latest = PlatformVersion::latest();
        for key_type in [
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        ] {
            let hash_key = key(0, key_type, None);
            assert!(key_type.signature_verify_cost(latest).expect("a cost") > 0);
            let storage = &latest.fee_version.storage;
            let stored_bytes = IDENTITY_STORAGE_BYTES
                + ASSET_LOCK_OUTPOINT_STORAGE_BYTES
                + hash_key.serialize_to_bytes().expect("serializes").len() as u64
                + KEY_STORAGE_OVERHEAD_BYTES;
            let fee = stored_bytes * storage.storage_disk_usage_credit_per_byte
                + stored_bytes
                    * storage.storage_processing_credit_per_byte
                    * PROCESSING_CHARGES_PER_STORED_BYTE;
            assert_eq!(
                IdentityCreateTransition::estimated_fee_for_keys([&hash_key], 0, latest)
                    .expect("an estimate"),
                fee + fee * ESTIMATE_MARGIN_PERCENT / 100
                    + (512 + hash_key.serialize_to_bytes().unwrap().len() as u64)
                        * latest.fee_version.archive.transaction_credit_per_byte
            );
        }
    }

    /// The funding estimate is never below the version's processing floor, nor below the fee
    /// estimate, whatever the fee increase.
    #[test]
    fn should_fund_at_least_the_processing_floor_and_the_fee() {
        for platform_version in [
            PlatformVersion::get(15).expect("15"),
            PlatformVersion::latest(),
        ] {
            for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65] {
                for user_fee_increase in [0, 2_000] {
                    let keys: Vec<IdentityPublicKey> =
                        (0..4).map(|id| key(id, key_type, None)).collect();
                    let funding = IdentityCreateTransition::estimated_funding_for_keys(
                        &keys,
                        user_fee_increase,
                        platform_version,
                    )
                    .expect("an estimate");
                    let floor = IdentityCreateTransition::from(IdentityCreateTransitionV0 {
                        public_keys: keys.iter().map(Into::into).collect(),
                        user_fee_increase,
                        ..Default::default()
                    })
                    .calculate_min_required_fee_with_user_fee_increase(platform_version)
                    .expect("a floor");
                    let fee = IdentityCreateTransition::estimated_fee_for_keys(
                        &keys,
                        user_fee_increase,
                        platform_version,
                    )
                    .expect("an estimate");
                    assert_eq!(funding, floor.max(fee));
                }
            }
        }
    }
}
