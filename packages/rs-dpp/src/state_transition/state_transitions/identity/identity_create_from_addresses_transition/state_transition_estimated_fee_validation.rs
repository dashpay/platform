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
    /// ([`StateTransitionEstimatedFeeValidation::calculate_min_required_fee`], which no fee
    /// increase raises) and its storage and processing fee by the model of the identity create
    /// fee estimate (the bytes the create stores, priced by the version's storage schedule, the
    /// processing raised by `user_fee_increase` percent as Drive raises it, with a margin; an
    /// output is taken as one to an address that holds nothing yet, each input as costing its
    /// floor cost to process and as storing no public key).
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
                ..Default::default()
            })
            .calculate_min_required_fee(platform_version)?;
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
