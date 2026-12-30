use super::ledger::new_keys;
use crate::execution::validation::state_transition::authorization::shielded_bundle_sizes;
use dpp::address_funds::{AddressWitness, P2pqshKeyWitness};
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::state_transition::AssetLockProved;
use dpp::prelude::AssetLockProof;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::address_funds_transfer_transition::accessors::AddressFundsTransferTransitionAccessorsV0;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::util::ml_dsa_65_ecdsa_p384::{SIGNATURE_SIZE, SIGNATURE_WITH_PUBLIC_KEY_SIZE};
use dpp::util::slh_dsa_sha2_128s;
use dpp::version::OrderCosts;

/// The size of a signature over BLS12-381 or P-384.
const CURVE_SIGNATURE_SIZE: usize = 96;

/// The most that share what moderators earn: 16 of an elected team, and 15 that it can add.
pub(in crate::execution::engine::order_rules) const MOST_MODERATORS: usize = 31;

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
        | StateTransition::ShieldedWithdrawal(_) => part(
            1 + usize::from(looks_for_a_key(transition)),
            costs.batch_member,
        ),
        _ => 0,
    };
    let bundles = shielded_bundle_sizes(transition);
    u64::from(costs.transition)
        + part(size.div_ceil(1024), costs.kilobyte)
        + part(address_signatures(transition), costs.signature)
        + part(
            curve_signatures(transition) + checks_of_an_asset_lock(transition),
            costs.curve_signature,
        )
        + part(hash_signatures(transition), costs.hash_signature)
        + part(addresses(transition), costs.address)
        + part(changed_keys(transition), costs.identity_key)
        + own
        + part(bundles.len(), costs.bundle)
        + part(bundles.iter().sum(), costs.bundle_action)
}

/// A withdrawal that does not say where to goes to a key of its identity, which can have many.
fn looks_for_a_key(transition: &StateTransition) -> bool {
    match transition {
        StateTransition::IdentityCreditWithdrawal(one) => one.output_script().is_none(),
        _ => false,
    }
}

/// How many signatures there are of the length that BLS12-381 and P-384 have in common, or with one
/// over P-384 beside one of ML-DSA-65.
fn curve_signatures(transition: &StateTransition) -> usize {
    signatures_of(transition, |size| {
        matches!(
            size,
            CURVE_SIGNATURE_SIZE | SIGNATURE_SIZE | SIGNATURE_WITH_PUBLIC_KEY_SIZE
        )
    })
}

/// How many signatures there are of the length that SLH-DSA has.
fn hash_signatures(transition: &StateTransition) -> usize {
    signatures_of(transition, |size| size == slh_dsa_sha2_128s::SIGNATURE_SIZE)
}

/// How many signatures of the transition, its new keys and its addresses have such a size.
fn signatures_of(transition: &StateTransition, is_one: impl Fn(usize) -> bool) -> usize {
    let of_keys = new_keys(transition).iter().map(|key| key.signature());
    let of_addresses = witnesses(transition)
        .iter()
        .flat_map(|witness| match witness {
            AddressWitness::P2pkh { .. } | AddressWitness::P2sh { .. } => Vec::new(),
            AddressWitness::P2pqkh { signature, .. }
            | AddressWitness::P2pqkhStoredKey { signature, .. } => vec![signature],
            AddressWitness::P2pqsh { keys, .. } => {
                let signatures = keys.iter().filter_map(|key| match key {
                    P2pqshKeyWitness::Signature { signature, .. } => Some(signature),
                    P2pqshKeyWitness::Hash { .. } => None,
                });
                signatures.collect()
            }
        });
    let own = transition.signature().into_iter();
    own.chain(of_keys)
        .chain(of_addresses)
        .filter(|signature| is_one(signature.len()))
        .count()
}

/// An instant lock is checked against the quorums of one time or of two. For a chain lock Dash Core
/// has to be asked, which takes no longer than such a check.
fn checks_of_an_asset_lock(transition: &StateTransition) -> usize {
    let proof = match transition {
        StateTransition::IdentityCreate(one) => Some(AssetLockProved::asset_lock_proof(one)),
        StateTransition::IdentityTopUp(one) => Some(AssetLockProved::asset_lock_proof(one)),
        StateTransition::AddressFundingFromAssetLock(one) => {
            Some(AssetLockProved::asset_lock_proof(one))
        }
        StateTransition::ShieldFromAssetLock(one) => Some(AssetLockProved::asset_lock_proof(one)),
        _ => None,
    };
    match proof {
        None => 0,
        Some(AssetLockProof::Instant(_)) => 2,
        Some(AssetLockProof::Chain(_)) => 1,
    }
}

/// How many addresses it takes from and pays to, beside the two of a plain payment. What names one
/// address at most is not listed.
fn addresses(transition: &StateTransition) -> usize {
    let paid = match transition {
        StateTransition::IdentityCreditTransferToAddresses(one) => one.recipient_addresses().len(),
        StateTransition::AddressFundsTransfer(one) => one.outputs().len(),
        StateTransition::AddressFundingFromAssetLock(one) => one.outputs().len(),
        // A share for each goes to its balance, which costs as much. What one alone claims of the pot
        // of the owner takes longer than a payment by the time for an address.
        StateTransition::ContractFeeClaim(one) => match one.pot() {
            ContractFeePot::Owner => 3,
            ContractFeePot::Moderators => MOST_MODERATORS,
        },
        StateTransition::DataContractCreate(one) => holders(one.data_contract()),
        StateTransition::DataContractUpdate(one) => holders(one.data_contract()),
        _ => 0,
    };
    let all = paid + transition.inputs().map_or(0, |inputs| inputs.len());
    all.saturating_sub(2)
}

/// How many identities a contract gives shares of its fees. Each is looked up and gets a holding, which
/// takes little more than an address, and any contract counts far more than it takes. One that declares
/// none yet may add them with an update.
fn holders(contract: &DataContractInSerializationFormat) -> usize {
    let shares = contract.config().fee_shares();
    shares.map_or(0, |shares| shares.allocations().len())
}

/// How many keys it adds to an identity and disables.
fn changed_keys(transition: &StateTransition) -> usize {
    let disabled = match transition {
        StateTransition::IdentityUpdate(one) => one.public_key_ids_to_disable().len(),
        _ => 0,
    };
    new_keys(transition).len() + disabled
}

/// How many signatures the owners of addresses gave. An address can ask for several.
fn address_signatures(transition: &StateTransition) -> usize {
    let signatures = witnesses(transition).iter().map(|witness| match witness {
        AddressWitness::P2pkh { .. }
        | AddressWitness::P2pqkh { .. }
        | AddressWitness::P2pqkhStoredKey { .. } => 1,
        AddressWitness::P2sh { signatures, .. } => signatures.len(),
        AddressWitness::P2pqsh { threshold, .. } => usize::from(*threshold),
    });
    signatures.sum()
}

fn witnesses(transition: &StateTransition) -> &[AddressWitness] {
    match transition {
        StateTransition::IdentityCreateFromAddresses(one) => one.witnesses(),
        StateTransition::IdentityTopUpFromAddresses(one) => one.witnesses(),
        StateTransition::AddressFundsTransfer(one) => one.witnesses(),
        StateTransition::AddressFundingFromAssetLock(one) => one.witnesses(),
        StateTransition::AddressCreditWithdrawal(one) => one.witnesses(),
        StateTransition::Shield(one) => one.witnesses(),
        _ => &[],
    }
}

#[cfg(test)]
mod parts;
#[cfg(test)]
mod tests {
    use super::super::KEPT_SHARE;
    use super::*;
    use dpp::address_funds::PlatformAddress;
    use dpp::identity::KeyType;
    use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
    use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV0,
    };
    use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
    use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::tests::fixtures::get_dashpay_contract_fixture;
    use dpp::util::witness_signature::identity_entry_len;
    use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};

    /// One of 98 kB at the limit of its roles took 199 ms.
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
        assert!(static_cost(&create, 98 * 1024, &costs) > 199_000);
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
        assert!(document(16) <= place);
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
    fn should_count_each_key_that_an_identity_disables() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.expect("orders").costs;
        let cost = |count| {
            let update = IdentityUpdateTransitionV0 {
                disable_public_keys: (0..count).collect(),
                ..Default::default()
            };
            static_cost(&IdentityUpdateTransition::V0(update).into(), 100, &costs)
        };
        assert_eq!(cost(10) - cost(1), 9 * u64::from(costs.identity_key));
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

    #[test]
    fn should_count_each_signature_over_a_curve_that_takes_long() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.expect("orders").costs;
        let cost = |signature: usize| {
            let update = IdentityUpdateTransitionV0 {
                signature: vec![1; signature].into(),
                ..Default::default()
            };
            static_cost(&IdentityUpdateTransition::V0(update).into(), 100, &costs)
        };
        let types = [
            KeyType::BLS12_381,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        ];
        for key_type in types {
            let more = cost(identity_entry_len(key_type).unwrap()) - cost(65);
            assert_eq!(more, u64::from(costs.curve_signature), "{key_type}");
        }
        let size = |key_type| identity_entry_len(key_type).unwrap();
        assert_eq!(cost(size(KeyType::ML_DSA_65_HASH256)), cost(65));
        let more = cost(size(KeyType::SLH_DSA_SHA2_128S)) - cost(65);
        assert_eq!(more, u64::from(costs.hash_signature));
    }

    #[test]
    fn should_count_each_address_beside_the_two_of_a_payment() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.expect("orders").costs;
        let address = |number: usize| PlatformAddress::P2pqkh([number as u8; 32]);
        let to = |count: usize| (0..count).map(|number| (address(number), 1));
        let cost = |one: StateTransition| static_cost(&one, 100, &costs);
        let transfer = |inputs: usize, outputs| {
            cost(StateTransition::from(AddressFundsTransferTransition::V0(
                AddressFundsTransferTransitionV0 {
                    inputs: (0..inputs)
                        .map(|number| (address(200 + number), (1, 1)))
                        .collect(),
                    outputs: to(outputs).collect(),
                    ..Default::default()
                },
            )))
        };
        let gift = |outputs| {
            cost(StateTransition::from(
                IdentityCreditTransferToAddressesTransition::V0(
                    IdentityCreditTransferToAddressesTransitionV0 {
                        recipient_addresses: to(outputs).collect(),
                        ..Default::default()
                    },
                ),
            ))
        };
        let funding = |outputs| {
            cost(StateTransition::from(
                AddressFundingFromAssetLockTransition::V0(
                    AddressFundingFromAssetLockTransitionV0 {
                        outputs: to(outputs)
                            .map(|(one, credits)| (one, Some(credits)))
                            .collect(),
                        ..Default::default()
                    },
                ),
            ))
        };
        let each = |count: u64| count * u64::from(costs.address);
        assert_eq!(transfer(1, 1), transfer(0, 0));
        assert_eq!(transfer(16, 128) - transfer(1, 1), each(142));
        assert_eq!(gift(128) - gift(2), each(126));
        assert_eq!(funding(128) - funding(2), each(126));
    }
}
