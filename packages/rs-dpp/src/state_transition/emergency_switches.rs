//! Which emergency switches gate a state transition.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::identity::KeyType;
use crate::smart_contract::action::SmartContractAction;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use crate::state_transition::StateTransition;
use crate::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;
use crate::voting::emergency_switch::EmergencySwitch;
use crate::voting::votes::Vote;
use std::collections::BTreeSet;

impl StateTransition {
    /// The emergency switches that gate this state transition: while any of them is paused or
    /// off, the transition is refused. This is the one place that says what each switch
    /// gates:
    ///
    /// - `StopTransfersToCore`: a withdrawal to Dash Core, from an identity, from platform
    ///   addresses or from the shielded pool.
    /// - `PlatformAddressSpends`: a transition that names a `P2pkh` or a `P2sh` platform
    ///   address as an input, and so carries the ECDSA witness that spends from it.
    /// - the switch of a key type: a transition signed with an identity key of that type
    ///   (`signing_key_type`), a transition that adds an identity key of that type, and a
    ///   transition that spends from a `P2pqkh` or a `P2pqsh` platform address with a
    ///   post-quantum key of that type. A `P2pqkh` witness names its key type in both of its
    ///   forms, so the switch is known without reading the stored key. A `P2pqsh` witness
    ///   names the type of each key that signs, and the switch of each of them gates the
    ///   spend. `PlatformAddressSpends` does not gate such a spend: turning the ECDSA
    ///   addresses off must not also stop the addresses they move to.
    /// - `ShieldedPools`: a transition that carries a shielded bundle, for the credit pool or
    ///   for a token's pool, whichever way the value moves.
    /// - `AssetLockFunding`: a transition funded by an asset lock, whatever the credits it
    ///   makes are for.
    ///
    /// A masternode vote on an emergency switch is gated by none of them: masternode voting
    /// keys are `ECDSA_HASH160`, and the switch of that key type must not stop the votes that
    /// escalate it.
    ///
    /// Which of the returned switches exist at a protocol version, and where each one stands,
    /// is for the caller to read.
    ///
    /// # Parameters
    /// - `signing_key_type`: the type of the identity key that signed the transition, when an
    ///   identity key did.
    ///
    /// # Returns
    /// The switches, in id order.
    pub fn gating_emergency_switches(
        &self,
        signing_key_type: Option<KeyType>,
    ) -> BTreeSet<EmergencySwitch> {
        let mut switches = BTreeSet::new();
        if self.is_exempt_from_emergency_switches() {
            return switches;
        }
        if let Some(key_type) = signing_key_type {
            switches.insert(EmergencySwitch::for_key_type(key_type));
        }
        switches.extend(
            self.public_keys_in_creation()
                .iter()
                .map(|key| EmergencySwitch::for_key_type(key.key_type())),
        );
        if let Some(inputs) = self.inputs() {
            // Exhaustive on purpose: an address type added later does not compile until it
            // says which switch gates a spend from it.
            for address in inputs.keys() {
                match address {
                    PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) => {
                        switches.insert(EmergencySwitch::PlatformAddressSpends);
                    }
                    // Gated by the switches of the post-quantum key types that sign its
                    // witness, below.
                    PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {}
                }
            }
        }
        switches.extend(
            self.address_witnesses()
                .iter()
                .flat_map(AddressWitness::post_quantum_signing_key_types)
                .map(EmergencySwitch::for_key_type),
        );
        if self.transfers_credits_to_core() {
            switches.insert(EmergencySwitch::StopTransfersToCore);
        }
        if self.carries_a_shielded_bundle() {
            switches.insert(EmergencySwitch::ShieldedPools);
        }
        if self.is_funded_by_an_asset_lock() {
            switches.insert(EmergencySwitch::AssetLockFunding);
        }
        if self.brings_or_runs_contract_code() {
            switches.insert(EmergencySwitch::SmartContracts);
        }
        switches
    }

    /// Whether no emergency switch gates this state transition, whatever key signed it. True
    /// for a masternode vote on an emergency switch and for nothing else, so a caller that
    /// would read the signing key only to check the switches can skip the read.
    pub fn is_exempt_from_emergency_switches(&self) -> bool {
        matches!(
            self,
            StateTransition::MasternodeVote(masternode_vote)
                if matches!(masternode_vote.vote(), Vote::EmergencySwitchVote(_))
        )
    }

    /// The keys this transition adds to an identity, or an empty slice if it adds none.
    pub fn public_keys_in_creation(&self) -> &[IdentityPublicKeyInCreation] {
        self.public_keys_in_creation_field().unwrap_or_default()
    }

    /// The key list in content order. An update adding no keys has an empty list,
    /// while a transition without a key field returns `None`. Authorization needs
    /// this distinction to bind the proof list to the right kind of transition.
    pub fn public_keys_in_creation_field(&self) -> Option<&[IdentityPublicKeyInCreation]> {
        match self {
            StateTransition::IdentityCreate(st) => Some(st.public_keys()),
            StateTransition::IdentityUpdate(st) => Some(st.public_keys_to_add()),
            StateTransition::IdentityCreateFromAddresses(st) => Some(st.public_keys()),
            StateTransition::IdentityCreateFromShieldedPool(st) => Some(st.public_keys()),
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::ShieldFromIdentity(_) => None,
        }
    }

    /// Whether this transition carries a shielded bundle: it moves value into a shielded pool,
    /// inside one or out of one, the credit pool or the pool of a token. In a batch that is a
    /// token action on a token's pool, and a document whose token cost is paid from one.
    pub(super) fn carries_a_shielded_bundle(&self) -> bool {
        match self {
            StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => true,
            StateTransition::Batch(batch) => {
                batch.transitions_iter().any(|transition| match transition {
                    BatchedTransitionRef::Token(token_transition) => {
                        token_transition.shielded_pool_actions().is_some()
                    }
                    BatchedTransitionRef::Document(document_transition) => document_transition
                        .base()
                        .token_payment_info_ref()
                        .as_ref()
                        .is_some_and(|info| info.shielded_payment().is_some()),
                    // A fee share transition touches no shielded pool
                    BatchedTransitionRef::Share(_) => false,
                })
            }
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_) => false,
        }
    }

    /// Whether this transition is funded by an asset lock: it carries the proof of a Dash Core
    /// transaction that locked Dash for Platform, and makes credits of it.
    fn is_funded_by_an_asset_lock(&self) -> bool {
        match self {
            StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::ShieldFromAssetLock(_) => true,
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => false,
        }
    }

    /// Whether this transition runs the code of a contract, or stores or deploys some. What
    /// manages the code there is stays possible while no code runs.
    fn brings_or_runs_contract_code(&self) -> bool {
        matches!(
            self,
            StateTransition::SmartContract(transition) if matches!(
                transition.action(),
                SmartContractAction::Call(_)
                    | SmartContractAction::StoreCode(_)
                    | SmartContractAction::Deploy(_)
            )
        )
    }

    /// Whether this transition sends credits to Dash Core.
    fn transfers_credits_to_core(&self) -> bool {
        match self {
            StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::ShieldedWithdrawal(_) => true,
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::{P2pqshKeyWitness, PlatformAddress};
    use crate::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
    use crate::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
    use crate::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
    use crate::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use crate::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use crate::state_transition::identity_create_transition::IdentityCreateTransition;
    use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use crate::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
    use crate::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
    use crate::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
    use crate::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use crate::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use crate::voting::votes::emergency_switch_vote::EmergencySwitchVote;
    use platform_value::Bytes32;
    use platform_version::version::PlatformVersion;

    fn switches(
        state_transition: &StateTransition,
        signing_key_type: Option<KeyType>,
    ) -> Vec<EmergencySwitch> {
        state_transition
            .gating_emergency_switches(signing_key_type)
            .into_iter()
            .collect()
    }

    fn batch() -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0::default()))
    }

    fn masternode_vote(vote: Vote) -> StateTransition {
        StateTransition::MasternodeVote(MasternodeVoteTransition::V0(MasternodeVoteTransitionV0 {
            vote,
            ..Default::default()
        }))
    }

    #[test]
    fn should_gate_a_transition_by_the_type_of_the_key_that_signed_it() {
        assert!(switches(&batch(), None).is_empty());
        for key_type in KeyType::all_key_types() {
            assert_eq!(
                switches(&batch(), Some(key_type)),
                vec![EmergencySwitch::for_key_type(key_type)]
            );
        }
    }

    #[test]
    fn should_gate_a_withdrawal_to_core_and_its_signing_key() {
        let withdrawal = StateTransition::IdentityCreditWithdrawal(
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1::default()),
        );
        assert_eq!(
            switches(&withdrawal, Some(KeyType::BLS12_381)),
            vec![
                EmergencySwitch::StopTransfersToCore,
                EmergencySwitch::KeyTypeBls12381
            ]
        );
    }

    #[test]
    fn should_gate_each_key_type_a_transition_adds() {
        let key = |key_type| {
            IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
                key_type,
                ..Default::default()
            })
        };
        let update = StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
            IdentityUpdateTransitionV0 {
                add_public_keys: vec![
                    key(KeyType::EDDSA_25519_HASH160),
                    key(KeyType::BIP13_SCRIPT_HASH),
                ],
                ..Default::default()
            },
        ));
        assert_eq!(
            switches(&update, Some(KeyType::ECDSA_SECP256K1)),
            vec![
                EmergencySwitch::KeyTypeEcdsaSecp256k1,
                EmergencySwitch::KeyTypeBip13ScriptHash,
                EmergencySwitch::KeyTypeEddsa25519Hash160
            ]
        );
    }

    /// Each ML-KEM key type has its own switch, so the evonodes can stop new keys of one
    /// parameter set without touching the other or any key that signs: it gates a transition
    /// adding a key of the type and nothing else.
    #[test]
    fn should_gate_adding_an_ml_kem_key_with_the_switch_of_its_type() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        for (key_type, switch, other_switch) in [
            (
                KeyType::ML_KEM_768,
                EmergencySwitch::KeyTypeMlKem768,
                EmergencySwitch::KeyTypeMlKem1024,
            ),
            (
                KeyType::ML_KEM_1024,
                EmergencySwitch::KeyTypeMlKem1024,
                EmergencySwitch::KeyTypeMlKem768,
            ),
        ] {
            assert_eq!(
                switches(&update_adding(key_type), Some(KeyType::ECDSA_SECP256K1)),
                vec![EmergencySwitch::KeyTypeEcdsaSecp256k1, switch]
            );
            for adding_another in [
                KeyType::ECDSA_SECP256K1,
                KeyType::BLS12_381,
                KeyType::ML_DSA_65,
            ] {
                let gating = switches(
                    &update_adding(adding_another),
                    Some(KeyType::ECDSA_SECP256K1),
                );
                assert!(!gating.contains(&switch), "{adding_another}");
                assert!(!gating.contains(&other_switch), "{adding_another}");
            }
        }
        assert_eq!(EmergencySwitch::KeyTypeMlKem768.id(), 10);
        assert_eq!(EmergencySwitch::KeyTypeMlKem1024.id(), 11);
    }

    /// An ML_DSA_65 key has its own switch, so the evonodes can stop the scheme without
    /// touching the ECDSA and BLS keys: it gates a transition signed with such a key and one
    /// adding such a key, and nothing signed with and adding other key types.
    #[test]
    fn should_gate_an_ml_dsa_65_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(
            switches(&batch(), Some(KeyType::ML_DSA_65)),
            vec![EmergencySwitch::KeyTypeMlDsa65]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_DSA_65),
                Some(KeyType::ECDSA_SECP256K1)
            ),
            vec![
                EmergencySwitch::KeyTypeEcdsaSecp256k1,
                EmergencySwitch::KeyTypeMlDsa65
            ]
        );
        assert!(!switches(
            &update_adding(KeyType::BLS12_381),
            Some(KeyType::ECDSA_SECP256K1)
        )
        .contains(&EmergencySwitch::KeyTypeMlDsa65));
    }

    /// An SLH_DSA_SHA2_128S key has its own switch too, apart from the ML_DSA_65 one: the two
    /// schemes rest on different assumptions, so the evonodes can stop either and leave the
    /// other signing.
    #[test]
    fn should_gate_an_slh_dsa_sha2_128s_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(EmergencySwitch::KeyTypeSlhDsaSha2128s.id(), 12);
        assert_eq!(
            switches(&batch(), Some(KeyType::SLH_DSA_SHA2_128S)),
            vec![EmergencySwitch::KeyTypeSlhDsaSha2128s]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::SLH_DSA_SHA2_128S),
                Some(KeyType::ECDSA_SECP256K1)
            ),
            vec![
                EmergencySwitch::KeyTypeEcdsaSecp256k1,
                EmergencySwitch::KeyTypeSlhDsaSha2128s
            ]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_DSA_65),
                Some(KeyType::SLH_DSA_SHA2_128S)
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeSlhDsaSha2128s
            ]
        );
        for (added, signing) in [
            (KeyType::ML_DSA_65, KeyType::ML_DSA_65),
            (KeyType::BLS12_381, KeyType::ECDSA_SECP256K1),
        ] {
            assert!(!switches(&update_adding(added), Some(signing))
                .contains(&EmergencySwitch::KeyTypeSlhDsaSha2128s));
        }
    }

    /// An ML_DSA_65_HASH256 key has a switch of its own, apart from the one of the ML_DSA_65
    /// key it is the hash of: each gates only its own key type.
    #[test]
    fn should_gate_an_ml_dsa_65_hash256_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(
            switches(&batch(), Some(KeyType::ML_DSA_65_HASH256)),
            vec![EmergencySwitch::KeyTypeMlDsa65Hash256]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_DSA_65_HASH256),
                Some(KeyType::ML_DSA_65)
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeMlDsa65Hash256
            ]
        );
        assert!(!switches(
            &update_adding(KeyType::ML_DSA_65),
            Some(KeyType::ECDSA_SECP256K1)
        )
        .contains(&EmergencySwitch::KeyTypeMlDsa65Hash256));
        assert_eq!(EmergencySwitch::KeyTypeMlDsa65Hash256.id(), 13);
    }

    /// An ECDSA_P384 key has a switch of its own, apart from the one of ECDSA_SECP256K1: the
    /// evonodes can stop one curve and leave the other signing.
    #[test]
    fn should_gate_an_ecdsa_p384_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(EmergencySwitch::KeyTypeEcdsaP384.id(), 14);
        assert_eq!(
            switches(&batch(), Some(KeyType::ECDSA_P384)),
            vec![EmergencySwitch::KeyTypeEcdsaP384]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ECDSA_P384),
                Some(KeyType::ML_DSA_65)
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeEcdsaP384
            ]
        );
        assert!(!switches(
            &update_adding(KeyType::ECDSA_SECP256K1),
            Some(KeyType::ECDSA_SECP256K1)
        )
        .contains(&EmergencySwitch::KeyTypeEcdsaP384));
    }

    /// An ML_DSA_65_ECDSA_P384 key has a switch of its own: stopping ML_DSA_65 or ECDSA_P384
    /// keys leaves it signing, and stopping it leaves them signing.
    #[test]
    fn should_gate_an_ml_dsa_65_ecdsa_p384_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(EmergencySwitch::KeyTypeMlDsa65EcdsaP384.id(), 15);
        assert_eq!(
            switches(&batch(), Some(KeyType::ML_DSA_65_ECDSA_P384)),
            vec![EmergencySwitch::KeyTypeMlDsa65EcdsaP384]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_DSA_65_ECDSA_P384),
                Some(KeyType::ML_DSA_65)
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeMlDsa65EcdsaP384
            ]
        );
        for other in [KeyType::ML_DSA_65, KeyType::ECDSA_P384] {
            assert!(!switches(&update_adding(other), Some(other))
                .contains(&EmergencySwitch::KeyTypeMlDsa65EcdsaP384));
        }
    }

    /// An ML_DSA_65_ECDSA_P384_HASH256 key has a switch of its own: neither the switch of the
    /// composite key it is the hash of nor that of the other hashed key type reaches it, and it
    /// reaches neither of them.
    #[test]
    fn should_gate_an_ml_dsa_65_ecdsa_p384_hash256_key_with_its_own_switch() {
        let own = EmergencySwitch::KeyTypeMlDsa65EcdsaP384Hash256;
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(own.id(), 18);
        assert_eq!(
            switches(&batch(), Some(KeyType::ML_DSA_65_ECDSA_P384_HASH256)),
            vec![own]
        );
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_DSA_65_ECDSA_P384_HASH256),
                Some(KeyType::ML_DSA_65)
            ),
            vec![EmergencySwitch::KeyTypeMlDsa65, own]
        );
        for other in [KeyType::ML_DSA_65_ECDSA_P384, KeyType::ML_DSA_65_HASH256] {
            assert!(!switches(&update_adding(other), Some(other)).contains(&own));
        }
    }

    /// An ML_DSA_44 key has a switch of its own: stopping ML_DSA_65 keys, the larger parameter
    /// set of the same scheme, leaves it signing, and stopping it leaves them signing.
    #[test]
    fn should_gate_an_ml_dsa_44_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(EmergencySwitch::KeyTypeMlDsa44.id(), 16);
        assert_eq!(
            switches(&batch(), Some(KeyType::ML_DSA_44)),
            vec![EmergencySwitch::KeyTypeMlDsa44]
        );
        assert_eq!(
            switches(&update_adding(KeyType::ML_DSA_44), Some(KeyType::ML_DSA_65)),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeMlDsa44
            ]
        );
        for other in [
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            assert!(!switches(&update_adding(other), Some(other))
                .contains(&EmergencySwitch::KeyTypeMlDsa44));
        }
        assert!(!switches(&batch(), Some(KeyType::ML_DSA_44))
            .contains(&EmergencySwitch::KeyTypeMlDsa65));
    }

    /// An ML_KEM_768_ECDH_P384 key has a switch of its own, which gates a transition adding a
    /// key of the type and nothing else: the key signs nothing. The switches of ML_KEM_768 and
    /// ECDSA_P384, the types of its two halves, do not reach it, and it does not reach them.
    #[test]
    fn should_gate_adding_an_ml_kem_768_ecdh_p384_key_with_its_own_switch() {
        let update_adding = |key_type| {
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                IdentityUpdateTransitionV0 {
                    add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                        IdentityPublicKeyInCreationV0 {
                            key_type,
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                },
            ))
        };
        assert_eq!(EmergencySwitch::KeyTypeMlKem768EcdhP384.id(), 17);
        assert_eq!(
            switches(
                &update_adding(KeyType::ML_KEM_768_ECDH_P384),
                Some(KeyType::ML_DSA_65)
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeMlKem768EcdhP384
            ]
        );
        for other in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            assert!(!switches(&update_adding(other), Some(KeyType::ML_DSA_65))
                .contains(&EmergencySwitch::KeyTypeMlKem768EcdhP384));
        }
        let gating = switches(
            &update_adding(KeyType::ML_KEM_768_ECDH_P384),
            Some(KeyType::ML_DSA_65),
        );
        assert!(!gating.contains(&EmergencySwitch::KeyTypeMlKem768));
        assert!(!gating.contains(&EmergencySwitch::KeyTypeEcdsaP384));
    }

    #[test]
    fn should_gate_a_spend_from_a_platform_address_and_not_a_transition_without_inputs() {
        let transfer = StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
            AddressFundsTransferTransitionV0 {
                inputs: [(PlatformAddress::P2pkh([1; 20]), (1, 1000))].into(),
                ..Default::default()
            },
        ));
        assert_eq!(
            switches(&transfer, None),
            vec![EmergencySwitch::PlatformAddressSpends]
        );
        // Funding addresses from an asset lock alone spends from no address.
        let funding = StateTransition::AddressFundingFromAssetLock(
            AddressFundingFromAssetLockTransition::V0(
                AddressFundingFromAssetLockTransitionV0::default(),
            ),
        );
        assert_eq!(
            switches(&funding, None),
            vec![EmergencySwitch::AssetLockFunding]
        );
    }

    /// A spend from a `P2pqkh` address is gated by the switch of the key type its witness
    /// names, in either form of the witness, and not by `PlatformAddressSpends`: turning the
    /// ECDSA addresses off does not stop the addresses their credits move to.
    #[test]
    fn should_gate_a_spend_from_a_p2pqkh_address_by_the_switch_of_its_key_type() {
        let spend = |witness: AddressWitness| {
            StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                AddressFundsTransferTransitionV0 {
                    inputs: [(PlatformAddress::P2pqkh([1; 32]), (1, 1000))].into(),
                    input_witnesses: vec![witness],
                    ..Default::default()
                },
            ))
        };
        for (key_type, switch) in [
            (KeyType::ML_DSA_65, EmergencySwitch::KeyTypeMlDsa65),
            (
                KeyType::SLH_DSA_SHA2_128S,
                EmergencySwitch::KeyTypeSlhDsaSha2128s,
            ),
            // The switch of the composite key type alone: not that of ML_DSA_65, whose scheme
            // is one of its halves, nor that of ECDSA_P384.
            (
                KeyType::ML_DSA_65_ECDSA_P384,
                EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
            ),
        ] {
            let carrying = spend(AddressWitness::P2pqkh {
                key_type,
                public_key: vec![].into(),
                signature: vec![].into(),
                store_public_key: false,
            });
            let stored = spend(AddressWitness::P2pqkhStoredKey {
                key_type,
                signature: vec![].into(),
            });
            assert_eq!(switches(&carrying, None), vec![switch]);
            assert_eq!(switches(&stored, None), vec![switch]);
        }

        // One input of each kind: each is gated by its own switch.
        let mixed = StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
            AddressFundsTransferTransitionV0 {
                inputs: [
                    (PlatformAddress::P2pkh([1; 20]), (1, 1000)),
                    (PlatformAddress::P2pqkh([1; 32]), (1, 1000)),
                ]
                .into(),
                input_witnesses: vec![
                    AddressWitness::P2pkh {
                        signature: vec![].into(),
                    },
                    AddressWitness::P2pqkhStoredKey {
                        key_type: KeyType::ML_DSA_65,
                        signature: vec![].into(),
                    },
                ],
                ..Default::default()
            },
        ));
        assert_eq!(
            switches(&mixed, None),
            vec![
                EmergencySwitch::PlatformAddressSpends,
                EmergencySwitch::KeyTypeMlDsa65
            ]
        );

        // Paying to a P2PQKH address spends from none.
        let paying = StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
            AddressFundsTransferTransitionV0 {
                inputs: [(PlatformAddress::P2pkh([1; 20]), (1, 1000))].into(),
                outputs: [(PlatformAddress::P2pqkh([1; 32]), 1000)].into(),
                ..Default::default()
            },
        ));
        assert_eq!(
            switches(&paying, None),
            vec![EmergencySwitch::PlatformAddressSpends]
        );
    }

    /// A spend from a `P2pqsh` address is gated by the switch of the key type of each key that
    /// signs it. A key of the set that does not sign gates nothing, so a set with a backup key
    /// of another scheme spends through the backup while the first scheme is off.
    #[test]
    fn should_gate_a_spend_from_a_p2pqsh_address_by_the_keys_that_sign() {
        let signing = |key_type| P2pqshKeyWitness::Signature {
            key_type,
            public_key: vec![].into(),
            signature: vec![].into(),
        };
        let not_signing = |key_type| P2pqshKeyWitness::Hash {
            key_type,
            key_hash: Bytes32::new([1; 32]),
        };
        let spend = |keys: Vec<P2pqshKeyWitness>| {
            StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                AddressFundsTransferTransitionV0 {
                    inputs: [(PlatformAddress::P2pqsh([1; 32]), (1, 1000))].into(),
                    input_witnesses: vec![AddressWitness::P2pqsh { threshold: 1, keys }],
                    ..Default::default()
                },
            ))
        };
        // A key with a backup of another scheme, spent with each.
        assert_eq!(
            switches(
                &spend(vec![
                    signing(KeyType::ML_DSA_65),
                    not_signing(KeyType::SLH_DSA_SHA2_128S)
                ]),
                None
            ),
            vec![EmergencySwitch::KeyTypeMlDsa65]
        );
        assert_eq!(
            switches(
                &spend(vec![
                    not_signing(KeyType::ML_DSA_65),
                    signing(KeyType::SLH_DSA_SHA2_128S)
                ]),
                None
            ),
            vec![EmergencySwitch::KeyTypeSlhDsaSha2128s]
        );
        // A key of each scheme, both signing: the switch of each gates the spend.
        assert_eq!(
            switches(
                &spend(vec![
                    signing(KeyType::ML_DSA_65),
                    signing(KeyType::SLH_DSA_SHA2_128S)
                ]),
                None
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeSlhDsaSha2128s
            ]
        );
        // A composite key that signs is gated by its own switch, beside that of each other
        // key that signs, and gates nothing when it does not sign.
        assert_eq!(
            switches(
                &spend(vec![
                    signing(KeyType::ML_DSA_65),
                    signing(KeyType::ML_DSA_65_ECDSA_P384)
                ]),
                None
            ),
            vec![
                EmergencySwitch::KeyTypeMlDsa65,
                EmergencySwitch::KeyTypeMlDsa65EcdsaP384
            ]
        );
        assert_eq!(
            switches(
                &spend(vec![
                    signing(KeyType::SLH_DSA_SHA2_128S),
                    not_signing(KeyType::ML_DSA_65_ECDSA_P384)
                ]),
                None
            ),
            vec![EmergencySwitch::KeyTypeSlhDsaSha2128s]
        );
        // A key of a type a set may not hold adds no switch: the witness does not verify.
        assert_eq!(
            switches(
                &spend(vec![
                    signing(KeyType::ECDSA_SECP256K1),
                    signing(KeyType::ML_DSA_65)
                ]),
                None
            ),
            vec![EmergencySwitch::KeyTypeMlDsa65]
        );
    }

    #[test]
    fn should_gate_a_transition_funded_by_an_asset_lock_and_not_one_funded_from_platform() {
        let funded_by_an_asset_lock = [
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0::default(),
            )),
            StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                IdentityTopUpTransitionV0::default(),
            )),
            StateTransition::AddressFundingFromAssetLock(
                AddressFundingFromAssetLockTransition::V0(
                    AddressFundingFromAssetLockTransitionV0::default(),
                ),
            ),
        ];
        for state_transition in &funded_by_an_asset_lock {
            assert_eq!(
                switches(state_transition, None),
                vec![EmergencySwitch::AssetLockFunding],
                "{}",
                state_transition.name()
            );
        }
        // An asset lock that funds addresses beside a spend from an address is gated by both.
        let funding_with_an_input = StateTransition::AddressFundingFromAssetLock(
            AddressFundingFromAssetLockTransition::V0(AddressFundingFromAssetLockTransitionV0 {
                inputs: [(PlatformAddress::P2pkh([1; 20]), (1, 1000))].into(),
                ..Default::default()
            }),
        );
        assert_eq!(
            switches(&funding_with_an_input, None),
            vec![
                EmergencySwitch::PlatformAddressSpends,
                EmergencySwitch::AssetLockFunding
            ]
        );

        // The same from credits already on Platform carries no asset lock.
        let funded_from_platform = [
            StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0::default(),
                ),
            ),
            StateTransition::IdentityTopUpFromAddresses(IdentityTopUpFromAddressesTransition::V0(
                IdentityTopUpFromAddressesTransitionV0::default(),
            )),
            batch(),
        ];
        for state_transition in &funded_from_platform {
            assert!(
                !switches(state_transition, None).contains(&EmergencySwitch::AssetLockFunding),
                "{}",
                state_transition.name()
            );
        }

        // The gate agrees with the function that says which transitions are asset lock
        // transactions.
        for state_transition in funded_by_an_asset_lock.iter().chain(&funded_from_platform) {
            assert_eq!(
                switches(state_transition, None).contains(&EmergencySwitch::AssetLockFunding),
                state_transition
                    .required_asset_lock_balance_for_processing_start(PlatformVersion::latest())
                    .is_ok(),
                "{}",
                state_transition.name()
            );
        }
    }

    #[test]
    fn should_gate_a_vote_on_a_poll_and_never_a_vote_on_an_emergency_switch() {
        assert_eq!(
            switches(
                &masternode_vote(Vote::default()),
                Some(KeyType::ECDSA_HASH160)
            ),
            vec![EmergencySwitch::KeyTypeEcdsaHash160]
        );
        let switch_vote = masternode_vote(Vote::EmergencySwitchVote(EmergencySwitchVote::new(
            EmergencySwitch::KeyTypeEcdsaHash160,
            true,
        )));
        assert!(switches(&switch_vote, Some(KeyType::ECDSA_HASH160)).is_empty());
        assert!(switch_vote.is_exempt_from_emergency_switches());
        assert!(!masternode_vote(Vote::default()).is_exempt_from_emergency_switches());
        assert!(!batch().is_exempt_from_emergency_switches());
    }
}

/// The `ShieldedPools` gate, on the fixtures the shielded transitions' own tests use.
#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod shielded_pool_tests {
    use super::*;
    use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
    use crate::state_transition::batch_transition::batched_transition::{
        document_create_transition, token_burn_from_pool_transition, token_burn_transition,
        token_claim_to_pool_transition, token_direct_purchase_to_pool_transition,
        token_mint_to_pool_transition, token_shield_transition, token_shielded_transfer_transition,
        token_transfer_transition, token_unshield_transition, BatchedTransition,
    };
    use crate::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
    use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use crate::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use crate::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;
    use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use crate::state_transition::{
        identity_create_from_shielded_pool_transition,
        identity_top_up_from_shielded_pool_transition,
        private_document_create_from_shielded_pool_transition, shield_from_asset_lock_transition,
        shield_from_identity_transition, shield_transition, shielded_transfer_transition,
        shielded_withdrawal_transition, token_purchase_from_shielded_pool_transition,
        token_shielded_transfer_with_shielded_fee_transition,
        token_unshield_with_shielded_fee_transition, unshield_transition,
    };
    use crate::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use crate::tokens::token_payment_info::v1::TokenPaymentInfoV1;
    use crate::tokens::token_payment_info::TokenPaymentInfo;
    use platform_version::version::PlatformVersion;

    fn switches(state_transition: &StateTransition) -> Vec<EmergencySwitch> {
        state_transition
            .gating_emergency_switches(None)
            .into_iter()
            .collect()
    }

    fn batch_of(transition: impl Into<BatchedTransition>) -> StateTransition {
        StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![transition.into()],
            ..Default::default()
        }))
    }

    /// A document creation whose base carries `token_payment_info`.
    fn document_paid_with(token_payment_info: Option<TokenPaymentInfo>) -> StateTransition {
        let DocumentCreateTransition::V0(fixture) =
            document_create_transition::json_convertible_tests::fixture();
        batch_of(DocumentTransition::Create(DocumentCreateTransition::V0(
            DocumentCreateTransitionV0 {
                base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                    token_payment_info,
                    ..Default::default()
                }),
                ..fixture
            },
        )))
    }

    #[test]
    fn should_gate_every_state_transition_that_carries_a_shielded_bundle() {
        let shielded = [
            StateTransition::Shield(shield_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldedTransfer(
                shielded_transfer_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::Unshield(unshield_transition::json_convertible_tests::fixture()),
            StateTransition::ShieldFromAssetLock(
                shield_from_asset_lock_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::ShieldedWithdrawal(
                shielded_withdrawal_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::IdentityCreateFromShieldedPool(
                identity_create_from_shielded_pool_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::ShieldFromIdentity(
                shield_from_identity_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::IdentityTopUpFromShieldedPool(
                identity_top_up_from_shielded_pool_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::TokenShieldedTransferWithShieldedFee(
                token_shielded_transfer_with_shielded_fee_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::TokenUnshieldWithShieldedFee(
                token_unshield_with_shielded_fee_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::TokenPurchaseFromShieldedPool(
                token_purchase_from_shielded_pool_transition::json_convertible_tests::fixture(),
            ),
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                private_document_create_from_shielded_pool_transition::json_convertible_tests::fixture(),
            ),
        ];
        for state_transition in &shielded {
            assert!(
                switches(state_transition).contains(&EmergencySwitch::ShieldedPools),
                "{}",
                state_transition.name()
            );
            // Of them only shielding an asset lock is funded by one: an identity created or
            // topped up from the pool spends credits that are already on Platform.
            assert_eq!(
                switches(state_transition).contains(&EmergencySwitch::AssetLockFunding),
                matches!(state_transition, StateTransition::ShieldFromAssetLock(_)),
                "{}",
                state_transition.name()
            );
            // The gate agrees with the function that says which transitions are asset lock
            // transactions.
            assert_eq!(
                switches(state_transition).contains(&EmergencySwitch::AssetLockFunding),
                state_transition
                    .required_asset_lock_balance_for_processing_start(PlatformVersion::latest())
                    .is_ok(),
                "{}",
                state_transition.name()
            );
        }
    }

    #[test]
    fn should_gate_a_shielded_transfer_by_the_pools_alone_and_a_shielded_withdrawal_by_core_too() {
        let transfer = StateTransition::ShieldedTransfer(
            shielded_transfer_transition::json_convertible_tests::fixture(),
        );
        assert_eq!(switches(&transfer), vec![EmergencySwitch::ShieldedPools]);
        let withdrawal = StateTransition::ShieldedWithdrawal(
            shielded_withdrawal_transition::json_convertible_tests::fixture(),
        );
        assert_eq!(
            switches(&withdrawal),
            vec![
                EmergencySwitch::StopTransfersToCore,
                EmergencySwitch::ShieldedPools
            ]
        );
    }

    #[test]
    fn should_gate_shielding_an_asset_lock_by_the_pools_and_by_asset_lock_funding() {
        let shield_from_asset_lock = StateTransition::ShieldFromAssetLock(
            shield_from_asset_lock_transition::json_convertible_tests::fixture(),
        );
        assert_eq!(
            switches(&shield_from_asset_lock),
            vec![
                EmergencySwitch::ShieldedPools,
                EmergencySwitch::AssetLockFunding
            ]
        );
        // Shielding credits that are already on Platform carries no asset lock.
        let shield_from_identity = StateTransition::ShieldFromIdentity(
            shield_from_identity_transition::json_convertible_tests::fixture(),
        );
        assert!(!switches(&shield_from_identity).contains(&EmergencySwitch::AssetLockFunding));
    }

    #[test]
    fn should_gate_a_batch_with_a_token_action_on_a_shielded_pool_and_no_other_token_action() {
        let on_a_pool = [
            TokenTransition::Shield(token_shield_transition::json_convertible_tests::fixture()),
            TokenTransition::Unshield(token_unshield_transition::json_convertible_tests::fixture()),
            TokenTransition::ShieldedTransfer(
                token_shielded_transfer_transition::json_convertible_tests::fixture(),
            ),
            TokenTransition::MintToPool(
                token_mint_to_pool_transition::json_convertible_tests::fixture(),
            ),
            TokenTransition::BurnFromPool(
                token_burn_from_pool_transition::json_convertible_tests::fixture(),
            ),
            TokenTransition::ClaimToPool(
                token_claim_to_pool_transition::json_convertible_tests::fixture(),
            ),
            TokenTransition::DirectPurchaseToPool(
                token_direct_purchase_to_pool_transition::json_convertible_tests::fixture(),
            ),
        ];
        for token_transition in on_a_pool {
            let name = token_transition.to_string();
            assert_eq!(
                switches(&batch_of(token_transition)),
                vec![EmergencySwitch::ShieldedPools],
                "{name}"
            );
        }

        let transparent = [
            TokenTransition::Burn(token_burn_transition::json_convertible_tests::fixture()),
            TokenTransition::Transfer(token_transfer_transition::json_convertible_tests::fixture()),
        ];
        for token_transition in transparent {
            let name = token_transition.to_string();
            assert!(switches(&batch_of(token_transition)).is_empty(), "{name}");
        }
    }

    #[test]
    fn should_gate_a_batch_with_a_document_paid_for_from_a_shielded_pool() {
        assert_eq!(
            switches(&document_paid_with(Some(TokenPaymentInfo::V1(
                TokenPaymentInfoV1::default()
            )))),
            vec![EmergencySwitch::ShieldedPools]
        );
        // A token cost paid from the owner's balance, and no token cost, touch no pool.
        assert!(switches(&document_paid_with(Some(TokenPaymentInfo::V0(
            TokenPaymentInfoV0::default()
        ))))
        .is_empty());
        assert!(switches(&document_paid_with(None)).is_empty());
    }
}
