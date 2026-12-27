use super::ledger::new_keys;
use crate::execution::validation::state_transition::authorization::shielded_bundle_sizes;
use dpp::address_funds::AddressWitness;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::version::OrderCosts;

/// The longest that a transition of `size` bytes, with its witness, can take to run, in
/// microseconds. It follows from what the transition says, so that every voter finds the same.
pub(crate) fn static_cost(transition: &StateTransition, size: usize, costs: &OrderCosts) -> u64 {
    let part = |count: usize, cost: u32| count as u64 * u64::from(cost);
    let own = match transition {
        StateTransition::Batch(batch) => part(batch.transitions_len(), costs.batch_member),
        StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_) => {
            u64::from(costs.contract) + part(size.div_ceil(1024), costs.contract_kilobyte)
        }
        // It writes a document.
        StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::ShieldedWithdrawal(_) => costs.batch_member.into(),
        _ => 0,
    };
    let bundles = shielded_bundle_sizes(transition);
    u64::from(costs.transition)
        + part(size.div_ceil(1024), costs.kilobyte)
        + part(address_signatures(transition), costs.signature)
        + part(new_keys(transition).len(), costs.identity_key)
        + own
        + part(bundles.len(), costs.bundle)
        + part(bundles.iter().sum(), costs.bundle_action)
}

/// How many signatures the owners of addresses gave. An address can ask for several.
fn address_signatures(transition: &StateTransition) -> usize {
    let witnesses = match transition {
        StateTransition::IdentityCreateFromAddresses(one) => one.witnesses(),
        StateTransition::IdentityTopUpFromAddresses(one) => one.witnesses(),
        StateTransition::AddressFundsTransfer(one) => one.witnesses(),
        StateTransition::AddressFundingFromAssetLock(one) => one.witnesses(),
        StateTransition::AddressCreditWithdrawal(one) => one.witnesses(),
        StateTransition::Shield(one) => one.witnesses(),
        _ => return 0,
    };
    let signatures = witnesses.iter().map(|witness| match witness {
        AddressWitness::P2pkh { .. }
        | AddressWitness::P2pqkh { .. }
        | AddressWitness::P2pqkhStoredKey { .. } => 1,
        AddressWitness::P2sh { signatures, .. } => signatures.len(),
        AddressWitness::P2pqsh { threshold, .. } => usize::from(*threshold),
    });
    signatures.sum()
}

#[cfg(test)]
mod tests {
    use super::super::KEPT_SHARE;
    use super::*;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV0,
    };
    use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::tests::fixtures::get_dashpay_contract_fixture;
    use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};

    /// One of 98 kB at the limit of its roles took 69 ms.
    #[test]
    fn should_count_each_kilobyte_of_a_contract() {
        let costs = PlatformVersion::latest().consensus.ordering;
        let costs = costs.expect("orders").costs;
        let version = PlatformVersion::latest();
        let contract = get_dashpay_contract_fixture(None, 1, version.protocol_version);
        let contract = contract.data_contract_owned();
        let create = DataContractCreateTransitionV0 {
            data_contract: contract.try_into_platform_versioned(version).unwrap(),
            identity_nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        };
        let create = DataContractCreateTransition::V0(create).into();
        assert!(static_cost(&create, 98 * 1024, &costs) > 69_000);
        assert!(static_cost(&create, 1024, &costs) < 25_000);
    }

    /// Of those that nobody might pay for, one finds a place in each order if it is this small.
    #[test]
    fn should_have_a_place_for_what_most_people_send() {
        let costs = PlatformVersion::latest().consensus.ordering;
        let costs = costs.expect("orders").costs;
        let place = costs.limit / KEPT_SHARE as u32;
        let document =
            |kilobytes| costs.transition + costs.batch_member + kilobytes * costs.kilobyte;
        assert!(document(48) <= place);
        assert!(costs.transition + costs.contract > place);
        assert!(costs.transition + costs.bundle > place);
    }

    #[test]
    fn should_count_each_key_of_a_new_identity() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.expect("orders").costs;
        let cost = |count| {
            let key = IdentityPublicKeyInCreationV0::default();
            let create = IdentityCreateFromAddressesTransitionV0 {
                public_keys: vec![key.into(); count],
                ..Default::default()
            };
            let create = IdentityCreateFromAddressesTransition::V0(create);
            static_cost(&create.into(), 100, &costs)
        };
        assert_eq!(cost(6) - cost(2), 4 * u64::from(costs.identity_key));
    }

    #[test]
    fn should_count_each_signature_for_an_address() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.expect("orders").costs;
        let cost = |input_witnesses: Vec<AddressWitness>| {
            let transfer = AddressFundsTransferTransitionV0 {
                input_witnesses,
                ..Default::default()
            };
            let transfer = AddressFundsTransferTransition::V0(transfer);
            static_cost(&transfer.into(), 100, &costs)
        };
        let single = || AddressWitness::P2pkh {
            signature: vec![1; 65].into(),
        };
        let shared = |count| AddressWitness::P2sh {
            signatures: vec![vec![1; 65].into(); count],
            redeem_script: Default::default(),
        };
        let signatures = |count: u64| cost(Vec::new()) + count * u64::from(costs.signature);
        assert_eq!(cost(vec![single()]), signatures(1));
        assert_eq!(cost(vec![single(), shared(7)]), signatures(8));
    }
}
