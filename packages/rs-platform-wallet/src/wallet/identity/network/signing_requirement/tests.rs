use super::super::key_selection::check_signing_key_eligibility;
use super::super::key_selection::tests::{bound_key, hash160, identity, key, signature_refusal_of};
use super::super::signing_key::first_available;
use super::super::signing_key::tests::{available, sdk_stopping, switch_reads, KeyFilter};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::emergency_switches::{
    EmergencySwitchStatus, EmergencySwitchStatuses, EmergencySwitchStatusesQuery, StoppedKeyTypes,
};
use dash_sdk::platform::Fetch;
use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::contract_bounds::{
    BatchedTransitionBoundsCheck, ContractBounds,
};
use dpp::identity::KeyID;
use dpp::state_transition::batch_transition::batched_transition::token_burn_transition::TokenBurnTransition;
use dpp::state_transition::batch_transition::batched_transition::token_claim_transition::TokenClaimTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transfer_transition::TokenTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransitionV0, DataContractCreateTransitionV1,
};
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::StateTransitionIdentitySigned;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// A document scope for tests that do not depend on which documents it names.
fn some_document_type() -> DocumentSigningScope<'static> {
    DocumentSigningScope::Type {
        contract_id: Identifier::from([0x0D; 32]),
        document_type_name: "note",
    }
}

/// The purposes and, for each, the security levels `transition` takes, as consensus checks
/// a signature.
fn consensus_rule(
    transition: &impl StateTransitionIdentitySigned,
) -> Vec<(Purpose, Vec<SecurityLevel>)> {
    transition
        .purpose_requirement()
        .into_iter()
        .map(|purpose| (purpose, transition.security_level_requirement(purpose)))
        .collect()
}

/// The purposes and levels `requirement` takes, in the same shape.
fn wallet_rule(requirement: &SigningRequirement<'_>) -> Vec<(Purpose, Vec<SecurityLevel>)> {
    requirement
        .purposes
        .iter()
        .map(|purpose| (*purpose, requirement.security_levels.clone()))
        .collect()
}

fn serialized_contract() -> DataContractInSerializationFormat {
    let platform_version = PlatformVersion::latest();
    load_system_data_contract(SystemDataContract::DPNS, platform_version)
        .expect("bundled DPNS contract")
        .try_into_platform_versioned(platform_version)
        .expect("the contract serializes")
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_a_contract_create() {
    let v0 = DataContractCreateTransitionV0 {
        data_contract: serialized_contract(),
        identity_nonce: 0,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    };
    let v1 = DataContractCreateTransitionV1 {
        data_contract: serialized_contract(),
        identity_nonce: 0,
        contract_group: None,
        contract_group_memberships: Vec::new(),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    };
    let wallet = wallet_rule(&SigningRequirement::contract_create(
        PlatformVersion::latest(),
    ));
    assert_eq!(wallet, consensus_rule(&v0));
    assert_eq!(wallet, consensus_rule(&v1));
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_a_contract_update() {
    let update = DataContractUpdateTransitionV0 {
        identity_contract_nonce: 0,
        data_contract: serialized_contract(),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    };
    assert_eq!(
        wallet_rule(&SigningRequirement::contract_update(
            PlatformVersion::latest()
        )),
        consensus_rule(&update)
    );
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_an_identity_update() {
    assert_eq!(
        wallet_rule(&SigningRequirement::identity_update()),
        consensus_rule(&IdentityUpdateTransitionV0::default())
    );
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_a_credit_transfer() {
    let wallet = wallet_rule(&SigningRequirement::credit_transfer());
    assert_eq!(
        wallet,
        consensus_rule(&IdentityCreditTransferTransitionV0::default())
    );
    assert_eq!(
        wallet,
        consensus_rule(&IdentityCreditTransferToAddressesTransitionV0::default())
    );
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_a_withdrawal() {
    for output_script in [None, Some(CoreScript::new_p2pkh([7; 20]))] {
        assert_eq!(
            wallet_rule(&SigningRequirement::withdrawal(output_script)),
            consensus_rule(&IdentityCreditWithdrawalTransitionV1::default())
        );
    }
}

#[test]
fn should_take_the_purposes_and_levels_consensus_takes_for_a_lone_token_transition() {
    for (action, transition) in [
        (
            TokenTransitionActionType::Burn,
            TokenTransition::Burn(TokenBurnTransition::V0(Default::default())),
        ),
        (
            TokenTransitionActionType::Transfer,
            TokenTransition::Transfer(TokenTransferTransition::V0(Default::default())),
        ),
        (
            TokenTransitionActionType::Claim,
            TokenTransition::Claim(TokenClaimTransition::V0(Default::default())),
        ),
    ] {
        let batch = BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![BatchedTransition::Token(transition)],
            ..Default::default()
        });
        let combined = batch
            .combined_security_level_requirement(
                None::<fn(Identifier, String) -> Result<SecurityLevel, dpp::ProtocolError>>,
            )
            .expect("the levels");
        // A key signs when its level is both a signature level for its purpose and one the
        // batch's contents require.
        let consensus: Vec<(Purpose, Vec<SecurityLevel>)> = batch
            .purpose_requirement()
            .into_iter()
            .map(|purpose| {
                let levels = batch
                    .security_level_requirement(purpose)
                    .into_iter()
                    .filter(|level| combined.contains(level))
                    .collect();
                (purpose, levels)
            })
            .collect();
        assert_eq!(
            wallet_rule(&SigningRequirement::token(
                Identifier::from([0x70; 32]),
                0,
                action
            )),
            consensus,
            "{action:?}"
        );
    }
}

/// The automatic choice offers OWNER exactly when dpp's output-script rule lets an OWNER
/// key sign the withdrawal.
#[test]
fn should_offer_an_owner_key_exactly_where_the_output_script_rule_accepts_it() {
    for output_script in [None, Some(CoreScript::new_p2pkh([7; 20]))] {
        let requirement = SigningRequirement::withdrawal(output_script.clone());
        for purpose in [Purpose::TRANSFER, Purpose::OWNER] {
            let mut signing_key = key(1, SecurityLevel::CRITICAL);
            signing_key.set_purpose(purpose);
            assert_eq!(
                requirement.selectable_purposes().contains(&purpose),
                validate_withdrawal_output_script(&signing_key, output_script.as_ref()).is_ok(),
                "{purpose:?} with {output_script:?}"
            );
        }
    }
}

fn with_purpose(id: KeyID, purpose: Purpose) -> IdentityPublicKey {
    let mut signing_key = key(id, SecurityLevel::CRITICAL);
    signing_key.set_purpose(purpose);
    signing_key
}

fn picked(chosen: Result<Option<&IdentityPublicKey>, dash_sdk::Error>) -> Option<KeyID> {
    chosen.expect("no signer error").map(|key| key.id())
}

fn assert_unavailable(error: dash_sdk::Error) {
    assert!(
        error.to_string().contains(SIGNER_KEY_UNAVAILABLE_PREFIX),
        "{error:?}"
    );
}

/// A withdrawal to a chosen address passes over an OWNER key, and with no TRANSFER key
/// reports the purposes it takes as TRANSFER alone; to the payout address an OWNER key
/// signs when no TRANSFER key can.
#[test]
fn should_take_an_owner_key_only_for_a_withdrawal_to_the_payout_address() {
    let owner_only = identity(vec![with_purpose(1, Purpose::OWNER)]);
    let to_address = SigningRequirement::withdrawal(Some(CoreScript::new_p2pkh([7; 20])));
    assert_eq!(
        picked(to_address.select(&owner_only, &available(&[1]), &StoppedKeyTypes::none())),
        None
    );
    assert!(matches!(
        to_address.no_usable_key(owner_only.id(), "a credit withdrawal"),
        PlatformWalletError::NoUsableSigningKey { purposes, .. }
            if purposes == [Purpose::TRANSFER]
    ));
    let to_payout = SigningRequirement::withdrawal(None);
    assert_eq!(
        picked(to_payout.select(&owner_only, &available(&[1]), &StoppedKeyTypes::none())),
        Some(1)
    );

    let both = identity(vec![
        with_purpose(1, Purpose::OWNER),
        with_purpose(2, Purpose::TRANSFER),
    ]);
    assert_eq!(
        picked(to_payout.select(&both, &available(&[1, 2]), &StoppedKeyTypes::none())),
        Some(2)
    );
    assert_eq!(
        picked(to_payout.select(&both, &available(&[1]), &StoppedKeyTypes::none())),
        Some(1)
    );
}

/// An explicit OWNER key with a chosen destination is refused with the consensus
/// output-script error, ahead of its expiry, as Drive orders them; the key's own checks
/// still come first.
#[test]
fn should_refuse_an_explicit_owner_key_with_a_destination_before_its_expiry() {
    let output_script = CoreScript::new_p2pkh([7; 20]);
    let requirement = SigningRequirement::withdrawal(Some(output_script.clone()));
    let expired_owner = with_purpose(3, Purpose::OWNER).with_limits(None, Some(1));
    let refusal = requirement
        .check(&expired_owner, &available(&[3]), None)
        .unwrap_err();
    assert_eq!(
        refusal.consensus_error(),
        Some(&ConsensusError::from(
            WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(output_script, 3,),
        ))
    );
    let mut high_owner = with_purpose(4, Purpose::OWNER);
    high_owner.set_security_level(SecurityLevel::HIGH);
    let refusal = requirement
        .check(&high_owner, &available(&[4]), None)
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&refusal),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ),
        "a HIGH key is refused for its level first: {refusal:?}"
    );
    SigningRequirement::withdrawal(None)
        .check(&with_purpose(5, Purpose::OWNER), &available(&[5]), None)
        .expect("an OWNER key pays the payout address");
}

fn token(action: TokenTransitionActionType) -> SigningRequirement<'static> {
    SigningRequirement::token(Identifier::from([0x70; 32]), 0, action)
}

/// A lone token transfer takes a TRANSFER key only when no AUTHENTICATION key is
/// eligible: an eligible one the signer cannot reach ends the choice with the signer's
/// error. A mint never takes a TRANSFER key.
#[test]
fn should_take_a_transfer_key_for_a_token_transfer_only_when_no_authentication_key_is_eligible() {
    let transfer = token(TokenTransitionActionType::Transfer);
    let transfer_only = identity(vec![with_purpose(2, Purpose::TRANSFER)]);
    assert_eq!(
        picked(transfer.select(&transfer_only, &available(&[2]), &StoppedKeyTypes::none())),
        Some(2)
    );
    assert_eq!(
        picked(token(TokenTransitionActionType::Mint).select(
            &transfer_only,
            &available(&[2]),
            &StoppedKeyTypes::none()
        )),
        None
    );
    let both = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        with_purpose(2, Purpose::TRANSFER),
    ]);
    assert_eq!(
        picked(transfer.select(&both, &available(&[1, 2]), &StoppedKeyTypes::none())),
        Some(1)
    );
    assert_unavailable(
        transfer
            .select(&both, &available(&[2]), &StoppedKeyTypes::none())
            .unwrap_err(),
    );
    assert!(matches!(
        transfer.no_usable_key(both.id(), "a token transition"),
        PlatformWalletError::NoUsableSigningKey { purposes, security_levels, key_types, .. }
            if purposes == [Purpose::AUTHENTICATION, Purpose::TRANSFER]
                && security_levels == [SecurityLevel::CRITICAL]
                && key_types == WALLET_SIGNING_KEY_TYPES
    ));
}

/// A key bound to a contract group holding the token signs a token transfer before a
/// TRANSFER key once the groups are read; without them it is never taken.
#[test]
fn should_take_a_covering_group_bound_key_before_a_transfer_key_once_the_groups_are_read() {
    let group = Identifier::from([0x77; 32]);
    let holder = identity(vec![
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group }),
        ),
        with_purpose(2, Purpose::TRANSFER),
    ]);
    let transfer = token(TokenTransitionActionType::Transfer);
    let signer = available(&[1, 2]);
    assert!(transfer.needs_contract_groups(&holder));
    let holding = ContractGroupMembershipsForContract {
        tokens: BTreeMap::from([(0, [group].into())]),
        ..Default::default()
    };
    assert_eq!(
        picked(transfer.select_with_contract_groups(
            &holder,
            &signer,
            &holding,
            &StoppedKeyTypes::none()
        )),
        Some(1)
    );
    assert_eq!(
        picked(transfer.select_with_contract_groups(
            &holder,
            &signer,
            &Default::default(),
            &StoppedKeyTypes::none()
        )),
        Some(2),
        "the group holds nothing of the token's contract"
    );
    assert_eq!(
        picked(transfer.select(&holder, &signer, &StoppedKeyTypes::none())),
        Some(2)
    );
}

/// The choice stops before the groups only when no key Platform authorizes outright can
/// sign, and asks the signer nothing about a group-bound key before then.
#[test]
fn should_stop_before_the_contract_groups_only_when_no_outright_key_signs() {
    let group = Identifier::from([0x77; 32]);
    let holder = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        bound_key(
            2,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group }),
        ),
    ]);
    let burn = token(TokenTransitionActionType::Burn);
    let asked = Mutex::new(Vec::new());
    let signer = KeyFilter(|key: &IdentityPublicKey| {
        asked.lock().unwrap().push(key.id());
        false
    });
    assert!(matches!(
        burn.begin_selection(&holder, &signer, &StoppedKeyTypes::none()),
        Selection::NeedsContractGroups(GroupStep {
            outright: Err(_),
            ..
        })
    ));
    assert_eq!(*asked.lock().unwrap(), [1]);
    assert!(matches!(
        burn.begin_selection(&holder, &available(&[1]), &StoppedKeyTypes::none()),
        Selection::Done(Ok(Some(chosen))) if chosen.id() == 1
    ));
    let no_group_key = identity(vec![key(1, SecurityLevel::CRITICAL)]);
    assert!(!burn.needs_contract_groups(&no_group_key));
    assert!(matches!(
        burn.begin_selection(&no_group_key, &available(&[]), &StoppedKeyTypes::none()),
        Selection::Done(Err(_))
    ));
    assert!(
        !SigningRequirement::document(SecurityLevel::HIGH, some_document_type())
            .needs_contract_groups(&holder),
        "only a token operation takes a group-bound key"
    );
}

/// Several document types signed by one key take the levels of the strongest of their
/// requirements, as consensus takes for the batch.
#[test]
fn should_take_the_levels_of_the_strongest_document_type_requirement() {
    let levels = |requirements: &[SecurityLevel]| {
        SigningRequirement::document_types(requirements.iter().copied(), some_document_type())
            .security_levels
    };
    assert_eq!(
        levels(&[SecurityLevel::HIGH]),
        SecurityLevel::HIGH.document_signing_levels()
    );
    assert_eq!(
        levels(&[
            SecurityLevel::MEDIUM,
            SecurityLevel::HIGH,
            SecurityLevel::CRITICAL
        ]),
        [SecurityLevel::CRITICAL]
    );
    for requirements in [
        [SecurityLevel::MASTER, SecurityLevel::HIGH],
        [SecurityLevel::HIGH, SecurityLevel::MASTER],
    ] {
        assert_eq!(levels(&requirements), [SecurityLevel::MASTER]);
    }
    assert_eq!(levels(&[]), []);
}

/// No eligible key is refused as `NoUsableSigningKey` naming the identity, the transition
/// and what the automatic choice takes.
#[test]
fn should_refuse_no_eligible_key_naming_what_the_choice_takes() {
    let master_only = identity(vec![key(1, SecurityLevel::MASTER)]);
    let refusal = SigningRequirement::contract_create(PlatformVersion::latest())
        .select_or_refuse(
            &master_only,
            &available(&[1]),
            "a contract-create state transition",
            &StoppedKeyTypes::none(),
        )
        .unwrap_err();
    assert!(matches!(
        refusal,
        PlatformWalletError::NoUsableSigningKey {
            identity_id,
            purposes,
            security_levels,
            key_types,
            transition,
        } if identity_id == master_only.id()
            && purposes == [Purpose::AUTHENTICATION]
            && security_levels == [SecurityLevel::CRITICAL, SecurityLevel::HIGH]
            && key_types == WALLET_SIGNING_KEY_TYPES
            && transition == "a contract-create state transition"
    ));
}

/// When the only AUTHENTICATION key the token's group covers cannot be reached by the
/// signer, the choice ends with the signer's error: a TRANSFER key is taken only when no
/// AUTHENTICATION key is eligible.
#[test]
fn should_not_fall_back_to_a_transfer_key_past_an_unavailable_covering_group_bound_key() {
    let group = Identifier::from([0x77; 32]);
    let holder = identity(vec![
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group }),
        ),
        with_purpose(2, Purpose::TRANSFER),
    ]);
    let holding = ContractGroupMembershipsForContract {
        tokens: BTreeMap::from([(0, [group].into())]),
        ..Default::default()
    };
    assert_unavailable(
        token(TokenTransitionActionType::Transfer)
            .select_with_contract_groups(
                &holder,
                &available(&[2]),
                &holding,
                &StoppedKeyTypes::none(),
            )
            .unwrap_err(),
    );
}

/// An explicit identity-update key is checked by consensus's rule: any MASTER
/// AUTHENTICATION key of a type Platform verifies, BLS12_381 included, and no key of
/// another level or with contract bounds.
#[test]
fn should_check_an_explicit_identity_update_key_by_the_consensus_rule() {
    let update = SigningRequirement::identity_update();
    let mut bls_master = key(1, SecurityLevel::MASTER);
    bls_master.set_key_type(KeyType::BLS12_381);
    update
        .check(&bls_master, &available(&[1]), None)
        .expect("a BLS12_381 MASTER key signs an identity update");
    let refusal = update
        .check(&key(2, SecurityLevel::HIGH), &available(&[2]), None)
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&refusal),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ),
        "{refusal:?}"
    );
    let bound_master = bound_key(
        3,
        SecurityLevel::MASTER,
        Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0C; 32]),
        }),
    );
    let refusal = update
        .check(&bound_master, &available(&[3]), None)
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&refusal),
            Some(SignatureError::ContractBoundedKeyNonBatchError(_))
        ),
        "{refusal:?}"
    );
}

fn with(id: KeyID, purpose: Purpose, level: SecurityLevel, key_type: KeyType) -> IdentityPublicKey {
    let mut signing_key = key(id, level);
    signing_key.set_purpose(purpose);
    signing_key.set_key_type(key_type);
    signing_key
}

fn stopping(key_types: &[KeyType]) -> StoppedKeyTypes {
    StoppedKeyTypes::new(key_types.iter().copied())
}

/// The operations the wallet chooses a key for, with the purpose and level of a key each takes.
fn every_operation() -> Vec<(
    &'static str,
    SigningRequirement<'static>,
    Purpose,
    SecurityLevel,
)> {
    vec![
        (
            "document",
            SigningRequirement::document(SecurityLevel::HIGH, some_document_type()),
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
        ),
        (
            "contract create",
            SigningRequirement::contract_create(PlatformVersion::latest()),
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
        ),
        (
            "contract update",
            SigningRequirement::contract_update(PlatformVersion::latest()),
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
        ),
        (
            "identity update",
            SigningRequirement::identity_update(),
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
        ),
        (
            "credit transfer",
            SigningRequirement::credit_transfer(),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
        ),
        (
            "withdrawal to the payout address",
            SigningRequirement::withdrawal(None),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
        ),
        (
            "withdrawal to an address",
            SigningRequirement::withdrawal(Some(CoreScript::new_p2pkh([7; 20]))),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
        ),
        (
            "token burn",
            token(TokenTransitionActionType::Burn),
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
        ),
        (
            "token transfer",
            token(TokenTransitionActionType::Transfer),
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
        ),
    ]
}

/// Of two keys an operation takes, the one of a type an emergency switch stops is chosen only
/// when the signer can sign with no other, though its type comes first in the order.
#[test]
fn should_never_prefer_a_key_of_a_stopped_type_over_one_of_another_type() {
    for (operation, requirement, purpose, level) in every_operation() {
        let identity = identity(vec![
            with(1, purpose, level, KeyType::ECDSA_SECP256K1),
            with(2, purpose, level, KeyType::ML_DSA_44),
        ]);
        let pick = |ids: &[KeyID], stopped: &[KeyType]| {
            picked(requirement.select(&identity, &available(ids), &stopping(stopped)))
        };
        assert_eq!(pick(&[1, 2], &[]), Some(1), "{operation}");
        assert_eq!(
            pick(&[1, 2], &[KeyType::ECDSA_SECP256K1]),
            Some(2),
            "{operation}"
        );
        assert_eq!(
            pick(&[1], &[KeyType::ECDSA_SECP256K1]),
            Some(1),
            "{operation}: only the key of a stopped type can sign"
        );
        assert_eq!(
            pick(&[1, 2], &[KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44]),
            Some(1),
            "{operation}: every key is of a stopped type"
        );
    }
}

/// A key of a type no switch stops is chosen before one of a stopped type even from a later
/// purpose or step: an OWNER key for a withdrawal to the payout address, a TRANSFER key for a
/// lone token transfer, a key bound to a contract group that holds the token.
#[test]
fn should_take_a_later_purpose_or_step_before_a_key_of_a_stopped_type() {
    let ecdsa_stopped = stopping(&[KeyType::ECDSA_SECP256K1]);
    let none = StoppedKeyTypes::none();
    let signer = available(&[1, 2]);

    let transfer_and_owner = identity(vec![
        with(
            1,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        ),
        with(
            2,
            Purpose::OWNER,
            SecurityLevel::CRITICAL,
            KeyType::ML_DSA_44,
        ),
    ]);
    let to_payout = SigningRequirement::withdrawal(None);
    assert_eq!(
        picked(to_payout.select(&transfer_and_owner, &signer, &ecdsa_stopped)),
        Some(2)
    );
    assert_eq!(
        picked(to_payout.select(&transfer_and_owner, &signer, &none)),
        Some(1)
    );

    let authentication_and_transfer = identity(vec![
        key(1, SecurityLevel::CRITICAL),
        with(
            2,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ML_DSA_44,
        ),
    ]);
    let transfer = token(TokenTransitionActionType::Transfer);
    assert_eq!(
        picked(transfer.select(&authentication_and_transfer, &signer, &ecdsa_stopped)),
        Some(2)
    );
    assert_eq!(
        picked(transfer.select(&authentication_and_transfer, &signer, &none)),
        Some(1)
    );

    let group = Identifier::from([0x77; 32]);
    let mut group_bound = bound_key(
        2,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::ContractGroup { id: group }),
    );
    group_bound.set_key_type(KeyType::ML_DSA_44);
    let holder = identity(vec![key(1, SecurityLevel::CRITICAL), group_bound]);
    let holding = ContractGroupMembershipsForContract {
        tokens: BTreeMap::from([(0, [group].into())]),
        ..Default::default()
    };
    let burn = token(TokenTransitionActionType::Burn);
    assert!(matches!(
        burn.begin_selection(&holder, &signer, &ecdsa_stopped),
        Selection::NeedsContractGroups(GroupStep {
            pass: TokenPass::WorkingTypes,
            outright: Ok(None),
        })
    ));
    assert_eq!(
        picked(burn.select_with_contract_groups(&holder, &signer, &holding, &ecdsa_stopped)),
        Some(2)
    );
    assert_eq!(
        picked(burn.select_with_contract_groups(&holder, &signer, &holding, &none)),
        Some(1)
    );
    assert_eq!(
        picked(burn.select(&holder, &signer, &ecdsa_stopped)),
        Some(1),
        "without the groups no group-bound key is taken"
    );
}

/// The choice of the selectors [`SigningRequirement`] replaced, written out apart from it:
/// within one purpose, keys of a stopped type last, then unlimited before limited, then by
/// type, the higher level first, then by id; across purposes, the first key of a type no
/// switch stops, else the first of a stopped type, else the first purpose's signer error.
/// The generated keys carry no expiry, so the shared expiry check is left out.
fn base_choice<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut unavailable = None;
    let mut of_a_stopped_type = None;
    for &purpose in purposes {
        let mut candidates: Vec<&IdentityPublicKey> = identity
            .public_keys()
            .values()
            .filter(|key| {
                check_signing_key_eligibility(key, &[purpose], security_levels, key_types, scope)
                    .is_ok()
                    && scope.bounds_check(key) == SigningBoundsCheck::Allowed
            })
            .collect();
        candidates.sort_by_key(|key| {
            (
                stopped.contains(key.key_type()),
                key.has_limits(),
                key_types
                    .iter()
                    .position(|key_type| *key_type == key.key_type()),
                Reverse(key.security_level() as u8),
                key.id(),
            )
        });
        match first_available(candidates.into_iter(), signer) {
            Ok(Some(key)) if stopped.contains(key.key_type()) => {
                of_a_stopped_type.get_or_insert(key);
            }
            Ok(Some(key)) => return Ok(Some(key)),
            Ok(None) => {}
            Err(error) => {
                unavailable.get_or_insert(error);
            }
        }
    }
    match of_a_stopped_type {
        Some(key) => Ok(Some(key)),
        None => unavailable.map_or(Ok(None), Err),
    }
}

/// The token key choice [`SigningRequirement`] replaced, written out apart from it: a pass of
/// the types no switch stops, then, when it finds no key the signer can sign with and a type
/// was stopped, a pass of every type. Each pass takes an AUTHENTICATION key authorized
/// outright; else one bound to a contract group `memberships` say holds the token; else, for a
/// lone transfer or claim and only with no AUTHENTICATION key eligible, a TRANSFER key. Within
/// a step: unlimited before limited, then by type, then by id.
fn base_token_choice<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    action: TokenTransitionActionType,
    memberships: &ContractGroupMembershipsForContract,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let contract = Identifier::from([0x70; 32]);
    let critical = |key: &IdentityPublicKey, purpose: Purpose| {
        key.purpose() == purpose && key.security_level() == SecurityLevel::CRITICAL
    };
    let token_bounds = |key: &IdentityPublicKey| {
        key.contract_bounds()
            .map(|bounds| bounds.check_token_operation(contract, 0))
    };
    let first_signable = |key_types: &[KeyType], eligible: &dyn Fn(&IdentityPublicKey) -> bool| {
        let mut candidates: Vec<&IdentityPublicKey> = identity
            .public_keys()
            .values()
            .filter(|key| {
                key_types.contains(&key.key_type()) && !key.is_disabled() && eligible(key)
            })
            .collect();
        candidates.sort_by_key(|key| {
            (
                key.has_limits(),
                key_types
                    .iter()
                    .position(|key_type| *key_type == key.key_type()),
                key.id(),
            )
        });
        first_available(candidates.into_iter(), signer)
    };
    let pass = |key_types: &[KeyType]| {
        let outright = first_signable(key_types, &|key| {
            critical(key, Purpose::AUTHENTICATION)
                && matches!(
                    token_bounds(key),
                    None | Some(BatchedTransitionBoundsCheck::Allowed)
                )
        });
        let has_group_bound = identity.public_keys().values().any(|key| {
            critical(key, Purpose::AUTHENTICATION)
                && key_types.contains(&key.key_type())
                && !key.is_disabled()
                && matches!(
                    key.contract_bounds(),
                    Some(ContractBounds::ContractGroup { .. })
                )
        });
        let chosen = match outright {
            Ok(Some(key)) => Ok(Some(key)),
            outright if has_group_bound => {
                let group_bound = first_signable(key_types, &|key| {
                    critical(key, Purpose::AUTHENTICATION)
                        && matches!(
                            token_bounds(key),
                            Some(BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                                contract_group_id,
                                member,
                                ..
                            }) if memberships.group_covers(&contract_group_id, &member)
                        )
                });
                match (outright, group_bound) {
                    (_, Ok(Some(key))) => Ok(Some(key)),
                    (Ok(None), Err(error)) => Err(error),
                    (outright, _) => outright,
                }
            }
            outright => outright,
        };
        match chosen {
            Ok(None)
                if BatchTransitionV1::signing_key_purposes(Some(action))
                    .contains(&Purpose::TRANSFER) =>
            {
                first_signable(key_types, &|key| critical(key, Purpose::TRANSFER))
            }
            chosen => chosen,
        }
    };
    let working: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES
        .into_iter()
        .filter(|key_type| !stopped.contains(*key_type))
        .collect();
    let chosen = pass(&working);
    if !matches!(chosen, Ok(Some(_))) && working.len() != WALLET_SIGNING_KEY_TYPES.len() {
        pass(&WALLET_SIGNING_KEY_TYPES)
    } else {
        chosen
    }
}

/// A small deterministic generator, so the table is the same on every run.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }
}

/// Every operation chooses the key the selectors it replaced chose, for identities of mixed
/// key types, purposes, levels, bounds, limits and disabled keys, under several sets of stopped
/// types, with the signer reaching only some of the keys.
#[test]
fn should_choose_the_key_the_replaced_selectors_chose() {
    let token_contract = Identifier::from([0x70; 32]);
    let group = Identifier::from([0x77; 32]);
    let key_types = [
        KeyType::ECDSA_SECP256K1,
        KeyType::ECDSA_HASH160,
        KeyType::BLS12_381,
        KeyType::ML_DSA_44,
        KeyType::ML_DSA_65,
        KeyType::SLH_DSA_SHA2_128S,
    ];
    let purposes = [
        Purpose::AUTHENTICATION,
        Purpose::AUTHENTICATION,
        Purpose::TRANSFER,
        Purpose::OWNER,
    ];
    let levels = [
        SecurityLevel::MASTER,
        SecurityLevel::CRITICAL,
        SecurityLevel::CRITICAL,
        SecurityLevel::HIGH,
        SecurityLevel::MEDIUM,
    ];
    let bounds = [
        None,
        None,
        None,
        Some(ContractBounds::ContractGroup { id: group }),
        Some(ContractBounds::ContractGroup {
            id: Identifier::from([0x78; 32]),
        }),
        Some(ContractBounds::SingleContract { id: token_contract }),
        Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0D; 32]),
        }),
    ];
    let stopped_sets: [&[KeyType]; 6] = [
        &[],
        &[KeyType::ECDSA_SECP256K1],
        &[KeyType::ML_DSA_44],
        &[KeyType::BLS12_381],
        &[KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160],
        &[
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::ML_DSA_44,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
        ],
    ];
    let memberships = [
        ContractGroupMembershipsForContract {
            tokens: BTreeMap::from([(0, [group].into())]),
            ..Default::default()
        },
        ContractGroupMembershipsForContract::default(),
    ];
    let outcome = |chosen: Result<Option<&IdentityPublicKey>, dash_sdk::Error>| {
        chosen
            .map(|key| key.map(|key| key.id()))
            .map_err(|error| error.to_string())
    };
    let contract_scope = SigningScope::ContractCreateOrUpdate {
        platform_version: PlatformVersion::latest(),
    };
    let mut random = Lcg(0x6674);
    let mut compared = 0;
    for _ in 0..400 {
        let keys: Vec<IdentityPublicKey> = (0..=random.below(5) as KeyID)
            .map(|id| {
                let mut signing_key = bound_key(id, random.pick(&levels), random.pick(&bounds));
                signing_key.set_purpose(random.pick(&purposes));
                signing_key.set_key_type(random.pick(&key_types));
                if random.below(4) == 0 {
                    signing_key = signing_key.with_limits(Some(1_000), None);
                }
                if random.below(8) == 0 {
                    signing_key.set_disabled_at(1);
                }
                signing_key
            })
            .collect();
        let reachable: Vec<KeyID> = keys
            .iter()
            .map(|key| key.id())
            .filter(|_| random.below(4) != 0)
            .collect();
        let identity = identity(keys);
        let signer = available(&reachable);
        for stopped in stopped_sets.map(stopping) {
            let credit = |purposes: &[Purpose]| {
                base_choice(
                    &identity,
                    &signer,
                    purposes,
                    &[SecurityLevel::CRITICAL],
                    &PLATFORM_SIGNING_KEY_TYPES,
                    SigningScope::NonBatch,
                    &stopped,
                )
            };
            let authentication = |levels: &[SecurityLevel], scope: SigningScope<'_>| {
                base_choice(
                    &identity,
                    &signer,
                    &[Purpose::AUTHENTICATION],
                    levels,
                    &WALLET_SIGNING_KEY_TYPES,
                    scope,
                    &stopped,
                )
                .map(|key| key.map(|key| key.id()))
                .map_err(|error| error.to_string())
            };
            for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                assert_eq!(
                    outcome(
                        SigningRequirement::document(level, some_document_type())
                            .select(&identity, &signer, &stopped)
                    ),
                    authentication(
                        &level.document_signing_levels(),
                        some_document_type().into()
                    ),
                    "document at {level:?}: {identity:?}, stopped {stopped:?}"
                );
            }
            let table = [
                // From protocol version 15 a contract create or update passes over a key with
                // limits: the shared eligibility check refuses it in this scope.
                (
                    "contract create",
                    SigningRequirement::contract_create(PlatformVersion::latest()),
                    authentication(
                        &[SecurityLevel::CRITICAL, SecurityLevel::HIGH],
                        contract_scope,
                    ),
                ),
                (
                    "contract update",
                    SigningRequirement::contract_update(PlatformVersion::latest()),
                    authentication(&[SecurityLevel::CRITICAL], contract_scope),
                ),
                (
                    "credit transfer",
                    SigningRequirement::credit_transfer(),
                    outcome(credit(&[Purpose::TRANSFER])),
                ),
                (
                    "withdrawal to the payout address",
                    SigningRequirement::withdrawal(None),
                    outcome(credit(&[Purpose::TRANSFER, Purpose::OWNER])),
                ),
                (
                    "withdrawal to an address",
                    SigningRequirement::withdrawal(Some(CoreScript::new_p2pkh([7; 20]))),
                    outcome(credit(&[Purpose::TRANSFER])),
                ),
            ];
            for (operation, requirement, base) in table {
                assert_eq!(
                    outcome(requirement.select(&identity, &signer, &stopped)),
                    base,
                    "{operation}: {identity:?}, stopped {stopped:?}"
                );
                compared += 1;
            }
            for action in [
                TokenTransitionActionType::Burn,
                TokenTransitionActionType::Transfer,
                TokenTransitionActionType::Claim,
            ] {
                for memberships in &memberships {
                    assert_eq!(
                        outcome(token(action).select_with_contract_groups(
                            &identity,
                            &signer,
                            memberships,
                            &stopped
                        )),
                        outcome(base_token_choice(
                            &identity,
                            &signer,
                            action,
                            memberships,
                            &stopped
                        )),
                        "token {action:?} with {memberships:?}: {identity:?}, stopped {stopped:?}"
                    );
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 10_000, "{compared}");
}

// --- a chosen key of a type an emergency switch stops ---

/// An identity update's check of `key`, a key the caller chose, held to the switches read for it.
async fn checked(sdk: &dash_sdk::Sdk, key: &IdentityPublicKey) -> Result<(), dash_sdk::Error> {
    checked_by(sdk, &SigningRequirement::identity_update(), key).await
}

/// `requirement`'s check of `key`, a key the caller chose, held to the switches read for it.
async fn checked_by(
    sdk: &dash_sdk::Sdk,
    requirement: &SigningRequirement<'_>,
    key: &IdentityPublicKey,
) -> Result<(), dash_sdk::Error> {
    let switches = switches_for_check(sdk, key).await;
    requirement.check(key, &KeyFilter(|_| true), switches.as_ref())
}

fn switch_refusal(
    error: &dash_sdk::Error,
) -> Option<&StateTransitionRefusedByEmergencySwitchError> {
    match error.consensus_error()? {
        ConsensusError::StateError(StateError::StateTransitionRefusedByEmergencySwitchError(
            refusal,
        )) => Some(refusal),
        _ => None,
    }
}

/// A read made for the check that still shows the switch of the key's type paused refuses the
/// key with Platform's refusal, naming the switch and when the pause ends.
#[tokio::test]
async fn should_refuse_a_chosen_key_of_a_type_a_fresh_read_still_stops() {
    let mut sdk = sdk_stopping(KeyType::ECDSA_SECP256K1).await;

    let refused = checked(&sdk, &key(1, SecurityLevel::MASTER))
        .await
        .unwrap_err();

    assert_eq!(
        switch_refusal(&refused),
        Some(&StateTransitionRefusedByEmergencySwitchError::new(
            EmergencySwitch::KeyTypeEcdsaSecp256k1,
            Some(1_800_003_600_000),
        )),
        "{refused:?}"
    );
    assert_eq!(switch_reads(&mut sdk).await, 2);
}

/// The SDK's count of stopped types can be stale: a type a read made for the check shows
/// switched back on is not refused, and one that read fails refuses nothing, as Platform decides.
#[tokio::test]
async fn should_not_refuse_a_chosen_key_the_fresh_read_allows_or_cannot_tell() {
    let mut allowed = sdk_stopping(KeyType::ECDSA_SECP256K1).await;
    allowed
        .mock()
        .remove_fetch_expectation::<EmergencySwitchStatuses, _>(EmergencySwitchStatusesQuery)
        .await;
    allowed
        .mock()
        .expect_fetch(
            EmergencySwitchStatusesQuery,
            Some(EmergencySwitchStatuses(Default::default())),
        )
        .await
        .unwrap();
    let mut unread = sdk_stopping(KeyType::ECDSA_SECP256K1).await;
    unread
        .mock()
        .remove_fetch_expectation::<EmergencySwitchStatuses, _>(EmergencySwitchStatusesQuery)
        .await;

    for sdk in [&mut allowed, &mut unread] {
        let checked = checked(sdk, &key(1, SecurityLevel::MASTER)).await;
        assert!(checked.is_ok(), "{checked:?}");
        assert_eq!(switch_reads(sdk).await, 2);
    }
    assert!(allowed.stopped_key_types().is_empty());
}

/// A key of a type the SDK does not count stopped is checked with no read.
#[tokio::test]
async fn should_not_read_the_switches_for_a_chosen_key_of_a_type_not_counted_stopped() {
    let mut sdk = sdk_stopping(KeyType::BLS12_381).await;
    assert!(checked(&sdk, &key(1, SecurityLevel::MASTER)).await.is_ok());
    assert_eq!(switch_reads(&mut sdk).await, 1);
}

/// In Drive's order: the identity-signed checks, a non-batch key's bounds and limits, and a
/// withdrawal's rule for an OWNER key refuse before the switch; a batch's levels and bounds
/// after it.
#[tokio::test]
async fn should_refuse_a_stopped_key_type_in_drives_order() {
    let sdk = sdk_stopping(KeyType::ECDSA_SECP256K1).await;
    let update = SigningRequirement::identity_update();
    let high = checked_by(&sdk, &update, &key(1, SecurityLevel::HIGH))
        .await
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&high),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ),
        "{high:?}"
    );
    let bounds = Some(ContractBounds::SingleContract {
        id: Identifier::new([7; 32]),
    });
    let bound_master = bound_key(2, SecurityLevel::MASTER, bounds.clone());
    let bound = checked_by(&sdk, &update, &bound_master).await.unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&bound),
            Some(SignatureError::ContractBoundedKeyNonBatchError(_))
        ),
        "{bound:?}"
    );
    let contract_update = SigningRequirement::contract_update(PlatformVersion::latest());
    let limited = key(3, SecurityLevel::CRITICAL).with_limits(Some(1_000), None);
    let limited = checked_by(&sdk, &contract_update, &limited)
        .await
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&limited),
            Some(SignatureError::PublicKeyWithLimitsCannotSignDataContractTransitionError(_))
        ),
        "{limited:?}"
    );
    let output_script = CoreScript::new_p2pkh([7; 20]);
    let withdrawal = SigningRequirement::withdrawal(Some(output_script.clone()));
    let owner = checked_by(&sdk, &withdrawal, &with_purpose(4, Purpose::OWNER))
        .await
        .unwrap_err();
    assert_eq!(
        owner.consensus_error(),
        Some(&ConsensusError::from(
            WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(output_script, 4),
        ))
    );
    let burn = token(TokenTransitionActionType::Burn);
    for batch_key in [
        bound_key(5, SecurityLevel::CRITICAL, bounds),
        key(6, SecurityLevel::HIGH),
    ] {
        let refused = checked_by(&sdk, &burn, &batch_key).await.unwrap_err();
        assert!(switch_refusal(&refused).is_some(), "{refused:?}");
    }
}

/// A read a node a block behind answered after the SDK read a later block refuses nothing: the
/// later block's switches, which the SDK keeps, allow the key's type, so Platform decides.
#[tokio::test]
async fn should_not_refuse_a_chosen_key_by_a_read_a_later_block_superseded() {
    let mut sdk = sdk_stopping(KeyType::ECDSA_SECP256K1).await;
    let behind = sdk.emergency_switch_snapshot().await.unwrap();
    sdk.mock()
        .remove_fetch_expectation::<EmergencySwitchStatuses, _>(EmergencySwitchStatusesQuery)
        .await;
    sdk.mock().set_response_height(behind.block_height() + 1);
    sdk.mock()
        .expect_fetch(
            EmergencySwitchStatusesQuery,
            Some(EmergencySwitchStatuses(Default::default())),
        )
        .await
        .unwrap();
    let chosen = key(1, SecurityLevel::MASTER);
    let delayed = async {
        sdk.emergency_switch_snapshot().await?;
        Ok(behind)
    };

    let switches = switches_read_for_check(&sdk, &chosen, delayed).await;

    let checked = SigningRequirement::identity_update().check(
        &chosen,
        &KeyFilter(|_| true),
        switches.as_ref(),
    );
    assert!(checked.is_ok(), "{checked:?}");
    assert!(sdk.stopped_key_types().is_empty());
    assert_eq!(switch_reads(&mut sdk).await, 3);
}

/// A read a node a block behind answered refuses nothing once the SDK has verified an answer
/// of a later block to another query: Platform decides at the later block.
#[tokio::test]
async fn should_not_refuse_a_chosen_key_by_a_read_older_than_a_verified_answer() {
    let mut sdk = sdk_stopping(KeyType::ECDSA_SECP256K1).await;
    let paused_at = 10;
    let other = Identifier::new([9; 32]);
    sdk.mock().set_response_height(paused_at);
    sdk.mock().set_response_height_of::<Identity>(paused_at + 1);
    sdk.mock()
        .expect_fetch(other, None::<Identity>)
        .await
        .unwrap();
    Identity::fetch(&sdk, other).await.unwrap();

    let checked = checked(&sdk, &key(1, SecurityLevel::MASTER)).await;

    assert!(checked.is_ok(), "{checked:?}");
    assert_eq!(switch_reads(&mut sdk).await, 2);
}

/// An SDK that counts `ECDSA_HASH160` stopped and whose next read of the switches shows
/// `statuses`.
async fn sdk_reading(statuses: [(EmergencySwitch, EmergencySwitchStatus); 2]) -> dash_sdk::Sdk {
    let mut sdk = sdk_stopping(KeyType::ECDSA_HASH160).await;
    sdk.mock()
        .remove_fetch_expectation::<EmergencySwitchStatuses, _>(EmergencySwitchStatusesQuery)
        .await;
    sdk.mock()
        .expect_fetch(
            EmergencySwitchStatusesQuery,
            Some(EmergencySwitchStatuses(statuses.into())),
        )
        .await
        .unwrap();
    sdk
}

/// A withdrawal key of a type the read made for the check shows stopped is refused with the
/// first switch, in id order, that stops the withdrawal in that read, as Platform refuses it:
/// transfers to Core before the key's type, whichever pause ends first and when either is off.
/// Transfers to Core alone refuse nothing, and do not hold a credit transfer.
#[tokio::test]
async fn should_refuse_a_withdrawal_key_with_the_first_switch_that_stops_the_withdrawal() {
    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;
    let version = PlatformVersion::latest();
    let paused_from = |time_ms| {
        EmergencySwitchStatus::default()
            .advance(1, 4, time_ms, version)
            .unwrap()
    };
    let early = paused_from(BLOCK_TIME_MS - 600_000);
    let late = paused_from(BLOCK_TIME_MS);
    let (early_end, late_end) = (early.paused_until_ms(), late.paused_until_ms());
    assert!(BLOCK_TIME_MS < early_end.unwrap() && early_end < late_end);
    let off = EmergencySwitchStatus::default()
        .advance(4, 4, BLOCK_TIME_MS, version)
        .unwrap();
    assert!(off.is_off());
    let allowed = EmergencySwitchStatus::default();
    let core = EmergencySwitch::StopTransfersToCore;
    let key_type = EmergencySwitch::KeyTypeEcdsaHash160;
    let transfer = hash160(with_purpose(1, Purpose::TRANSFER));
    let withdrawal = SigningRequirement::withdrawal(None);

    for (statuses, first) in [
        (
            [(core, early.clone()), (key_type, late.clone())],
            (core, early_end),
        ),
        (
            [(core, late.clone()), (key_type, early.clone())],
            (core, late_end),
        ),
        (
            [(core, off.clone()), (key_type, early.clone())],
            (core, None),
        ),
        (
            [(core, early.clone()), (key_type, off.clone())],
            (core, early_end),
        ),
        (
            [(core, allowed.clone()), (key_type, late.clone())],
            (key_type, late_end),
        ),
    ] {
        let mut sdk = sdk_reading(statuses).await;
        let refused = checked_by(&sdk, &withdrawal, &transfer).await.unwrap_err();
        assert_eq!(
            switch_refusal(&refused),
            Some(&StateTransitionRefusedByEmergencySwitchError::new(
                first.0, first.1
            )),
            "{refused:?}"
        );
        assert_eq!(switch_reads(&mut sdk).await, 2);
    }

    let core_only = sdk_reading([(core, early.clone()), (key_type, allowed.clone())]).await;
    let checked = checked_by(&core_only, &withdrawal, &transfer).await;
    assert!(checked.is_ok(), "{checked:?}");
    let core_only = EmergencySwitchSnapshot::new(
        Some(EmergencySwitchStatuses(
            [(core, early.clone()), (key_type, allowed)].into(),
        )),
        &ResponseMetadata {
            time_ms: BLOCK_TIME_MS,
            protocol_version: version.protocol_version,
            ..Default::default()
        },
    )
    .unwrap();
    let checked = withdrawal.check(&transfer, &KeyFilter(|_| true), Some(&core_only));
    assert!(checked.is_ok(), "{checked:?}");

    let both = sdk_reading([(core, early), (key_type, late)]).await;
    let refused = checked_by(&both, &SigningRequirement::credit_transfer(), &transfer)
        .await
        .unwrap_err();
    assert_eq!(
        switch_refusal(&refused),
        Some(&StateTransitionRefusedByEmergencySwitchError::new(
            key_type, late_end
        )),
        "{refused:?}"
    );
    let output_script = CoreScript::new_p2pkh([7; 20]);
    let owner = hash160(with_purpose(2, Purpose::OWNER));
    let refused = checked_by(
        &both,
        &SigningRequirement::withdrawal(Some(output_script.clone())),
        &owner,
    )
    .await
    .unwrap_err();
    assert_eq!(
        refused.consensus_error(),
        Some(&ConsensusError::from(
            WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(output_script, 2),
        ))
    );
}
