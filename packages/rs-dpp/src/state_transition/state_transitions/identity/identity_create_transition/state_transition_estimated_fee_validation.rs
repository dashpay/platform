use crate::balances::credits::CREDITS_PER_DUFF;
use crate::fee::Credits;
use crate::identity::IdentityPublicKey;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::state_transitions::identity::identity_create_fee_estimate::{
    estimated_identity_create_fee, ASSET_LOCK_OUTPOINT_STORAGE_BYTES,
};
use crate::state_transition::StateTransitionEstimatedFeeValidation;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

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

    /// An estimate, for funding, of the most credits Drive takes from the asset lock of an
    /// identity create registering `public_keys` at `platform_version`: its storage and
    /// processing fee, by the model of the identity create fee estimate (the bytes the create
    /// stores, priced by the version's storage schedule, with a margin).
    ///
    /// Not consensus: Drive meters the fee from the operations it runs, and nothing validates
    /// against this number. A client sizes a lock by it ([`Self::estimated_funding_for_keys`]
    /// adds the processing floor). It errs high, by 12 to 15 percent for the key sets a wallet
    /// registers.
    pub fn estimated_fee_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        estimated_identity_create_fee(
            public_keys,
            ASSET_LOCK_OUTPOINT_STORAGE_BYTES,
            0,
            platform_version,
        )
    }

    /// An estimate, for funding, of the credits an asset lock must hold for an identity create
    /// registering `public_keys` at `platform_version` to succeed: the larger of the processing
    /// floor the lock must reach before Drive processes the create
    /// ([`StateTransitionEstimatedFeeValidation::calculate_min_required_fee`], the version's
    /// own rule) and the fee Drive takes ([`Self::estimated_fee_for_keys`]). The new identity
    /// holds what the lock has above the fee.
    ///
    /// Not consensus, as [`Self::estimated_fee_for_keys`] is not.
    pub fn estimated_funding_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let public_keys: Vec<&IdentityPublicKey> = public_keys.into_iter().collect();
        let floor = IdentityCreateTransition::from(IdentityCreateTransitionV0 {
            public_keys: public_keys.iter().copied().map(Into::into).collect(),
            ..Default::default()
        })
        .calculate_min_required_fee(platform_version)?;
        let fee = Self::estimated_fee_for_keys(public_keys, platform_version)?;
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

    /// Each key adds to the estimate by its size, and a contract bound adds to it too.
    #[test]
    fn should_grow_the_estimate_with_each_key_by_its_size() {
        let latest = PlatformVersion::latest();
        let none =
            IdentityCreateTransition::estimated_fee_for_keys([], latest).expect("an estimate");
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
            IdentityCreateTransition::estimated_fee_for_keys([key], latest).expect("an estimate")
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

    /// The funding estimate is never below the version's processing floor, nor below the fee
    /// estimate.
    #[test]
    fn should_fund_at_least_the_processing_floor_and_the_fee() {
        for platform_version in [
            PlatformVersion::get(15).expect("15"),
            PlatformVersion::latest(),
        ] {
            for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65] {
                let keys: Vec<IdentityPublicKey> =
                    (0..4).map(|id| key(id, key_type, None)).collect();
                let funding =
                    IdentityCreateTransition::estimated_funding_for_keys(&keys, platform_version)
                        .expect("an estimate");
                let floor = IdentityCreateTransition::from(IdentityCreateTransitionV0 {
                    public_keys: keys.iter().map(Into::into).collect(),
                    ..Default::default()
                })
                .calculate_min_required_fee(platform_version)
                .expect("a floor");
                let fee = IdentityCreateTransition::estimated_fee_for_keys(&keys, platform_version)
                    .expect("an estimate");
                assert_eq!(funding, floor.max(fee));
            }
        }
    }
}
