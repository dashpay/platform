use crate::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
use crate::fee::Credits;
use crate::identity::IdentityPublicKey;
use crate::prelude::{AddressNonce, UserFeeIncrease};
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use crate::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use crate::state_transition::state_transitions::identity::identity_create_fee_estimate::{
    estimated_identity_create_fee, key_transaction_bytes, NEW_ADDRESS_STORAGE_BYTES,
};
use crate::state_transition::{
    StateTransitionAddressEstimatedFeeValidation, StateTransitionAddressesFeeStrategy,
    StateTransitionEstimatedFeeValidation, StateTransitionWitnessSigned,
};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl StateTransitionEstimatedFeeValidation for IdentityCreateFromAddressesTransition {
    fn calculate_min_required_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let min_fees = &platform_version.fee_version.state_transition_min_fees;
        let input_count = self.inputs().len();
        let output_count = if self.output().is_some() { 1 } else { 0 };
        let keys_in_creation = self.public_keys().len();
        Ok(min_fees
            .identity_create_base_cost
            .saturating_add(
                min_fees
                    .address_funds_transfer_input_cost
                    .saturating_mul(input_count as u64),
            )
            .saturating_add(
                min_fees
                    .address_funds_transfer_output_cost
                    .saturating_mul(output_count),
            )
            .saturating_add(
                min_fees
                    .identity_key_in_creation_cost
                    .saturating_mul(keys_in_creation as u64),
            ))
    }
}

impl IdentityCreateFromAddressesTransition {
    /// An estimate, for funding, of the most credits Drive takes from the inputs of an
    /// identity create registering `public_keys`, spending `input_count` addresses and, when
    /// `has_output`, crediting an output address, submitted with `user_fee_increase`, at
    /// `platform_version`: the larger of the version's processing floor for such a transition
    /// ([`StateTransitionEstimatedFeeValidation::calculate_min_required_fee_with_user_fee_increase`],
    /// which the fee increase raises from protocol version 16) and its storage and processing
    /// fee by the model of the identity create fee estimate (the bytes the create stores,
    /// priced by the version's storage schedule, the processing raised by `user_fee_increase`
    /// percent as Drive raises it, with a margin; an output is taken as one to an address that
    /// holds nothing yet, each input as costing its floor cost to process and as storing no
    /// public key).
    ///
    /// With the fee strategy `[DeductFromInput(0)]` the fee comes out of the first input's
    /// remaining balance, so a client picks a first input that keeps at least this much.
    ///
    /// An input whose witness asks Platform to store its public key (a `P2pqkh` witness with
    /// `store_public_key` set) costs the storage of that key on top, which this does not
    /// count: a client funding such a spend leaves the first input more. So does an input whose
    /// witness is larger than a P2PKH one, for the archive fee of its extra bytes
    /// ([`Self::estimated_transaction_bytes_for_keys`]).
    ///
    /// Not consensus: Drive meters the fee from the operations it runs, and nothing validates
    /// against this number. It errs high, by about 12 percent for the key sets a wallet
    /// registers at no fee increase.
    pub fn estimated_fee_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        input_count: usize,
        has_output: bool,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let public_keys: Vec<&IdentityPublicKey> = public_keys.into_iter().collect();
        // The floor counts inputs and the output, not who they are: placeholders of the right
        // number stand in for them.
        let placeholder = |index: usize| {
            let mut hash = [0u8; 20];
            hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
            PlatformAddress::P2pkh(hash)
        };
        let floor =
            IdentityCreateFromAddressesTransition::from(IdentityCreateFromAddressesTransitionV0 {
                public_keys: public_keys.iter().copied().map(Into::into).collect(),
                inputs: (0..input_count)
                    .map(|index| (placeholder(index), (0, 0)))
                    .collect(),
                output: has_output.then(|| (placeholder(input_count), 0)),
                user_fee_increase,
                ..Default::default()
            })
            .calculate_min_required_fee_with_user_fee_increase(platform_version)?;
        let input_processing = platform_version
            .fee_version
            .state_transition_min_fees
            .address_funds_transfer_input_cost
            .saturating_mul(input_count as u64);
        let fee = estimated_identity_create_fee(
            public_keys,
            if has_output {
                NEW_ADDRESS_STORAGE_BYTES
            } else {
                0
            },
            input_and_framing_bytes(input_count),
            input_processing,
            user_fee_increase,
            platform_version,
        )?;
        Ok(floor.max(fee))
    }

    /// The bytes of the transaction whose archive fee [`Self::estimated_fee_for_keys`] counts,
    /// for `public_keys` and `input_count` inputs: each key with its proof of possession, and
    /// each input as a P2PKH one with its witness. An input whose witness is larger (a
    /// `P2pqkh` one) makes the transaction larger than this, and a client funding such a spend
    /// leaves the first input the archive fee of the bytes above it.
    pub fn estimated_transaction_bytes_for_keys<'a>(
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
        input_count: usize,
    ) -> Result<u64, ProtocolError> {
        public_keys
            .into_iter()
            .try_fold(input_and_framing_bytes(input_count), |bytes, key| {
                Ok(bytes.saturating_add(key_transaction_bytes(key)?))
            })
    }
}

/// The transaction bytes the estimate allows for `input_count` legacy P2PKH inputs, which carry
/// their witnesses, and for the output and framing.
fn input_and_framing_bytes(input_count: usize) -> u64 {
    64u64.saturating_add(144u64.saturating_mul(input_count as u64))
}

impl StateTransitionAddressEstimatedFeeValidation for IdentityCreateFromAddressesTransition {
    fn calculate_amount_available(
        &self,
        remaining_balances: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    ) -> Credits {
        let mut amount = 0u64;
        for step in self.fee_strategy() {
            match step {
                AddressFundsFeeStrategyStep::DeductFromInput(index) => {
                    if let Some((_, (_, credits))) = remaining_balances.iter().nth(*index as usize)
                    {
                        amount = amount.saturating_add(*credits);
                    }
                }
                AddressFundsFeeStrategyStep::ReduceOutput(_index) => {
                    if let Some((_, credits)) = self.output() {
                        amount = amount.saturating_add(*credits);
                    }
                }
            }
        }
        amount
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{KeyType, Purpose, SecurityLevel};
    use platform_value::BinaryData;

    fn key(id: u32, key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(vec![1; key_type.default_size()]),
            disabled_at: None,
        }
        .into()
    }

    /// Drive asks the inputs for the minimum raised by the increase from protocol version 16, so
    /// a client that keeps this estimate on its first input keeps at least that.
    #[test]
    fn should_cover_the_minimum_raised_by_the_fee_increase_from_protocol_version_16() {
        let keys = [key(0, KeyType::ECDSA_HASH160)];
        let estimate = |increase, version| {
            IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
                &keys, 1, false, increase, version,
            )
            .unwrap()
        };
        for increase in [0, 100, 10_000] {
            assert!(
                estimate(increase, PlatformVersion::latest())
                    >= 9_000_000 + 9_000_000 * u64::from(increase) / 100
            );
        }
    }

    /// The estimate archives exactly the bytes [`IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys`]
    /// reports, so a client reserving the archive fee of the bytes above them counts none twice.
    #[test]
    fn should_charge_the_archive_fee_of_exactly_the_transaction_bytes_it_reports() {
        let latest = PlatformVersion::latest();
        assert!(latest.dpp.methods.archive_fee.is_some());
        let mut dearer = latest.clone();
        dearer.fee_version.archive.transaction_credit_per_byte += 1;
        let key_sets = [
            vec![key(0, KeyType::ECDSA_SECP256K1)],
            vec![key(0, KeyType::ML_DSA_65), key(1, KeyType::ML_DSA_65)],
            vec![
                key(0, KeyType::ML_DSA_65),
                key(1, KeyType::BLS12_381),
                key(2, KeyType::ECDSA_HASH160),
            ],
        ];
        for keys in &key_sets {
            for input_count in 1..=3 {
                for has_output in [false, true] {
                    // Not so high that the raised minimum passes the metered fee
                    for user_fee_increase in [0, 100] {
                        let fee_at = |version: &PlatformVersion| {
                            IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
                                keys,
                                input_count,
                                has_output,
                                user_fee_increase,
                                version,
                            )
                            .unwrap()
                        };
                        assert_eq!(
                            fee_at(&dearer) - fee_at(latest),
                            IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys(
                                keys,
                                input_count,
                            )
                            .unwrap(),
                            "{keys:?} {input_count} inputs, output {has_output}, increase {user_fee_increase}"
                        );
                    }
                }
            }
        }
    }
}
