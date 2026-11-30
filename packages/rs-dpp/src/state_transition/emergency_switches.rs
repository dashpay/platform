//! Which emergency switches gate a state transition.

use crate::identity::KeyType;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::StateTransition;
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
    /// - `PlatformAddressSpends`: a transition that names a platform address as an input, and
    ///   so carries the witness that spends from it.
    /// - the switch of a key type: a transition signed with an identity key of that type
    ///   (`signing_key_type`), and a transition that adds an identity key of that type.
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
        if self.inputs().is_some_and(|inputs| !inputs.is_empty()) {
            switches.insert(EmergencySwitch::PlatformAddressSpends);
        }
        if self.transfers_credits_to_core() {
            switches.insert(EmergencySwitch::StopTransfersToCore);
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

    /// The identity keys this transition adds to an identity, new or existing.
    fn public_keys_in_creation(&self) -> &[IdentityPublicKeyInCreation] {
        match self {
            StateTransition::IdentityCreate(st) => st.public_keys(),
            StateTransition::IdentityUpdate(st) => st.public_keys_to_add(),
            StateTransition::IdentityCreateFromAddresses(st) => st.public_keys(),
            StateTransition::IdentityCreateFromShieldedPool(st) => st.public_keys(),
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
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
            | StateTransition::ShieldFromIdentity(_) => &[],
        }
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
    use crate::address_funds::PlatformAddress;
    use crate::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
    use crate::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
    use crate::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
    use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
    use crate::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use crate::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use crate::voting::votes::emergency_switch_vote::EmergencySwitchVote;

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
        assert!(switches(&funding, None).is_empty());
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
