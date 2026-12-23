//! The key signing a document action whose token cost is paid in another contract's token is held
//! to what a transfer of that token asks of it (protocol version 16).

use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::test::helpers::contract_groups::{join_group, register_group, single_owner_info};
use dpp::contract_group::ContractGroupMember;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, PartialIdentity, SecurityLevel};
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::StateTransitionSigningOptions;
use dpp::ProtocolError;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use simple_signer::signer::SimpleSigner;

const WRONG_LEVEL: u32 = 20004;
const OUT_OF_BOUNDS: u32 = 20014;

const ANY_LEVEL: StateTransitionSigningOptions = StateTransitionSigningOptions {
    allow_signing_with_any_security_level: true,
    allow_signing_with_any_purpose: false,
};

/// Whose contract group memberships hold what: every group covers the `card` type, and they
/// differ in what they cover of the contract issuing the token the cards are paid in.
const CARDS_ONLY: [u8; 32] = [0x71; 32];
const CARDS_AND_THE_TOKEN: [u8; 32] = [0x72; 32];
const CARDS_AND_THE_ISSUER: [u8; 32] = [0x73; 32];
const CARDS_AND_ANOTHER_TOKEN: [u8; 32] = [0x74; 32];
const THE_TOKEN_ONLY: [u8; 32] = [0x75; 32];

fn external_setup(platform_version: &'static PlatformVersion, optional: bool) -> Sponsorship {
    policy_setup(
        platform_version,
        DocumentActionTokenEffect::TransferTokenToContractOwner,
        None,
        true,
        optional,
    )
}

/// The contract issuing the token the cards of `setup` are paid in
fn issuer_id(setup: &Sponsorship) -> Identifier {
    setup
        .contract
        .document_type_for_name("card")
        .expect("card")
        .document_creation_token_cost()
        .expect("cost")
        .contract_id
        .unwrap_or(setup.contract.id())
}

fn register_groups(setup: &Sponsorship) {
    let version = setup.platform_version;
    for group in [
        CARDS_ONLY,
        CARDS_AND_THE_TOKEN,
        CARDS_AND_THE_ISSUER,
        CARDS_AND_ANOTHER_TOKEN,
        THE_TOKEN_ONLY,
    ] {
        register_group(
            &setup.platform,
            group.into(),
            &single_owner_info(Identifier::from([0x60; 32]), None, None),
            version,
        );
    }
    let cards = || ContractGroupMember::DocumentType("card".into());
    join_group(
        &setup.platform,
        setup.contract.id(),
        &[
            (CARDS_ONLY.into(), cards()),
            (CARDS_AND_THE_TOKEN.into(), cards()),
            (CARDS_AND_THE_ISSUER.into(), cards()),
            (CARDS_AND_ANOTHER_TOKEN.into(), cards()),
        ],
        version,
    );
    join_group(
        &setup.platform,
        issuer_id(setup),
        &[
            (CARDS_AND_THE_TOKEN.into(), ContractGroupMember::Token(0)),
            (CARDS_AND_THE_ISSUER.into(), ContractGroupMember::Contract),
            (
                CARDS_AND_ANOTHER_TOKEN.into(),
                ContractGroupMember::Token(1),
            ),
            (THE_TOKEN_ONLY.into(), ContractGroupMember::Token(0)),
        ],
        version,
    );
}

/// A key of the user, stored with its bounds and known to its signer without them, so that what
/// is signed with it reaches the validators, who read the stored key.
struct UserKey {
    signer: SimpleSigner,
    unbounded: IdentityPublicKey,
    stored: IdentityPublicKey,
}

fn add_user_key(
    setup: &Sponsorship,
    id: u32,
    level: SecurityLevel,
    bounds: Option<ContractBounds>,
) -> UserKey {
    let mut rng = StdRng::seed_from_u64(9_000 + id as u64);
    let version = setup.platform_version;
    let (unbounded, private_key) = match level {
        SecurityLevel::CRITICAL => {
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
                id, &mut rng, version,
            )
        }
        SecurityLevel::HIGH => {
            IdentityPublicKey::random_ecdsa_high_level_authentication_key_with_rng(
                id, &mut rng, version,
            )
        }
        level => panic!("no test signs a card at {level}"),
    }
    .expect("key");
    let mut stored = unbounded.clone();
    let IdentityPublicKey::V0(ref mut key) = stored else {
        panic!("expected a version 0 key")
    };
    key.contract_bounds = bounds;
    setup
        .platform
        .drive
        .add_new_unique_keys_to_identity(
            setup.user.id().to_buffer(),
            vec![stored.clone()],
            &BlockInfo::default(),
            true,
            None,
            version,
        )
        .expect("add the key");
    let mut signer = SimpleSigner::default();
    signer.add_identity_public_key(unbounded.clone(), private_key);
    UserKey {
        signer,
        unbounded,
        stored,
    }
}

/// `transition` signed again with `key`, whatever a client would say about that key
async fn signed_with_key(mut transition: StateTransition, key: &UserKey) -> StateTransition {
    transition
        .sign_external_with_options(
            &key.unbounded,
            &key.signer,
            Some(|_, _| Ok(SecurityLevel::HIGH)),
            ANY_LEVEL,
        )
        .await
        .expect("sign");
    transition
}

/// A transfer of 10 of the cards' token to the owner of the cards' contract: what paying for a
/// card moves
async fn transfer_of_the_cost(setup: &Sponsorship, key: &UserKey) -> StateTransition {
    BatchTransition::new_token_transfer_transition(
        token_id(setup),
        setup.user.id(),
        issuer_id(setup),
        0,
        10,
        setup.contract_owner.id(),
        None,
        None,
        None,
        &key.unbounded,
        2,
        0,
        &key.signer,
        setup.platform_version,
        Some(StateTransitionCreationOptions {
            signing_options: ANY_LEVEL,
            ..Default::default()
        }),
    )
    .await
    .expect("transfer")
}

/// The code `transition` is refused with, with a fee, or `None` when it is executed
fn paid_refusal(result: &StateTransitionExecutionResult) -> Option<u32> {
    match result {
        StateTransitionExecutionResult::SuccessfulExecution { .. } => None,
        PaidConsensusError {
            error, actual_fees, ..
        } => {
            assert!(actual_fees.processing_fee > 0);
            Some(error.code())
        }
        other => panic!("expected an executed or a paid transition, got {other:?}"),
    }
}

fn bound_to_group(group: [u8; 32]) -> Option<ContractBounds> {
    Some(ContractBounds::ContractGroup { id: group.into() })
}

#[tokio::test]
async fn should_ask_of_the_key_paying_in_another_contracts_token_what_a_transfer_of_it_asks() {
    let setup = external_setup(PlatformVersion::latest(), false);
    register_groups(&setup);
    let cards_contract = Some(ContractBounds::SingleContract {
        id: setup.contract.id(),
    });
    let cards_type = Some(ContractBounds::SingleContractDocumentType {
        id: setup.contract.id(),
        document_type_name: "card".into(),
    });
    let mut next_key_id = 2;
    for (case, level, bounds, expected) in [
        ("unbounded", SecurityLevel::CRITICAL, None, None),
        ("unbounded", SecurityLevel::HIGH, None, Some(WRONG_LEVEL)),
        (
            "contract",
            SecurityLevel::CRITICAL,
            cards_contract.clone(),
            Some(OUT_OF_BOUNDS),
        ),
        (
            "contract",
            SecurityLevel::HIGH,
            cards_contract,
            Some(WRONG_LEVEL),
        ),
        (
            "document type",
            SecurityLevel::CRITICAL,
            cards_type.clone(),
            Some(OUT_OF_BOUNDS),
        ),
        (
            "document type",
            SecurityLevel::HIGH,
            cards_type,
            Some(WRONG_LEVEL),
        ),
        (
            "group of the cards only",
            SecurityLevel::CRITICAL,
            bound_to_group(CARDS_ONLY),
            Some(OUT_OF_BOUNDS),
        ),
        (
            "group of the cards and another token of the issuer",
            SecurityLevel::CRITICAL,
            bound_to_group(CARDS_AND_ANOTHER_TOKEN),
            Some(OUT_OF_BOUNDS),
        ),
        (
            "group of the cards and the token",
            SecurityLevel::CRITICAL,
            bound_to_group(CARDS_AND_THE_TOKEN),
            None,
        ),
        (
            "group of the cards and the token",
            SecurityLevel::HIGH,
            bound_to_group(CARDS_AND_THE_TOKEN),
            Some(WRONG_LEVEL),
        ),
        (
            "group of the cards and the issuer",
            SecurityLevel::CRITICAL,
            bound_to_group(CARDS_AND_THE_ISSUER),
            None,
        ),
    ] {
        let case = format!("{case}, {level}");
        let key = add_user_key(&setup, next_key_id, level, bounds);
        next_key_id += 1;
        let card = signed_with_key(creation(&setup, true).await, &key).await;
        let codes: Vec<u32> = expected.into_iter().collect();
        assert_eq!(setup.check_tx(&card), codes, "{case}: check tx");

        let tx = setup.platform.drive.grove.start_transaction();
        let credits = setup.credits(&setup.user, &tx);
        let result = setup.process(&card, &tx);
        assert_eq!(paid_refusal(&result), expected, "{case}: {result:?}");
        assert!(setup.credits(&setup.user, &tx) < credits, "{case}");
        if expected.is_some() {
            assert_no_card(&setup, &tx);
        } else {
            assert_eq!(balance(&setup, setup.user.id(), &tx), 5, "{case}");
            assert_eq!(
                balance(&setup, setup.contract_owner.id(), &tx),
                10,
                "{case}"
            );
        }
        assert_matches!(
            setup.process(&card, &tx),
            StateTransitionExecutionResult::UnpaidConsensusError(_),
            "{case}: the nonce is used up either way"
        );
        drop(tx);

        let tx = setup.platform.drive.grove.start_transaction();
        let result = setup.process(&transfer_of_the_cost(&setup, &key).await, &tx);
        assert_eq!(
            paid_refusal(&result),
            expected,
            "{case}: a transfer of the token, {result:?}"
        );
    }

    // A key bound to the issuer alone could transfer the token and still acts on no card.
    let key = add_user_key(
        &setup,
        next_key_id,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContract {
            id: issuer_id(&setup),
        }),
    );
    let card = signed_with_key(creation(&setup, true).await, &key).await;
    let transfer = transfer_of_the_cost(&setup, &key).await;
    for (transition, expected) in [(card, Some(OUT_OF_BOUNDS)), (transfer, None)] {
        let tx = setup.platform.drive.grove.start_transaction();
        let result = setup.process(&transition, &tx);
        assert_eq!(paid_refusal(&result), expected, "{result:?}");
    }
}

#[tokio::test]
async fn should_hold_the_paying_key_on_all_seven_document_action_paths() {
    for action in [
        "create",
        "replace",
        "delete",
        "transfer",
        "update_price",
        "purchase",
        "index_only_delete",
    ] {
        let mut setup = external_setup(PlatformVersion::latest(), false);
        let transition = prepared_action(&mut setup, action).await;
        let high = add_user_key(&setup, 2, SecurityLevel::HIGH, None);
        let bound = add_user_key(
            &setup,
            3,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContract {
                id: setup.contract.id(),
            }),
        );
        for (key, code) in [(&high, WRONG_LEVEL), (&bound, OUT_OF_BOUNDS)] {
            let transition = signed_with_key(transition.clone(), key).await;
            let tx = setup.platform.drive.grove.start_transaction();
            let payer = balance(&setup, setup.user.id(), &tx);
            let recipient = balance(&setup, setup.contract_owner.id(), &tx);
            let result = setup.process(&transition, &tx);
            assert_eq!(paid_refusal(&result), Some(code), "{action}: {result:?}");
            assert_eq!(balance(&setup, setup.user.id(), &tx), payer, "{action}");
            assert_eq!(
                balance(&setup, setup.contract_owner.id(), &tx),
                recipient,
                "{action}"
            );
        }
        // The key the action was prepared with is CRITICAL and unbounded.
        let tx = setup.platform.drive.grove.start_transaction();
        let result = setup.process(&transition, &tx);
        assert_eq!(paid_refusal(&result), None, "{action}: {result:?}");
    }
}

#[tokio::test]
async fn should_leave_the_key_to_the_document_type_when_no_token_of_another_contract_is_paid() {
    for (case, external, pays) in [
        ("a token of the cards' own contract", false, true),
        ("an optional cost left out", true, false),
    ] {
        let setup = policy_setup(
            PlatformVersion::latest(),
            DocumentActionTokenEffect::TransferTokenToContractOwner,
            None,
            external,
            !pays,
        );
        for (id, bounds) in [
            (2, None),
            (
                3,
                Some(ContractBounds::SingleContractDocumentType {
                    id: setup.contract.id(),
                    document_type_name: "card".into(),
                }),
            ),
        ] {
            let key = add_user_key(&setup, id, SecurityLevel::HIGH, bounds);
            let card = signed_with_key(creation(&setup, pays).await, &key).await;
            assert_eq!(setup.check_tx(&card), Vec::<u32>::new(), "{case}, key {id}");
            let tx = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&card, &tx);
            assert_eq!(paid_refusal(&result), None, "{case}, key {id}: {result:?}");
            assert_eq!(
                balance(&setup, setup.contract_owner.id(), &tx),
                if pays { 10 } else { 0 },
                "{case}, key {id}"
            );
        }
    }
}

#[tokio::test]
async fn should_leave_the_key_to_the_document_type_before_protocol_version_16() {
    for protocol_version in [14, 15] {
        let version = PlatformVersion::get(protocol_version).expect("version");
        let setup = external_setup(version, false);
        for (id, bounds) in [
            (2, None),
            (
                3,
                Some(ContractBounds::SingleContract {
                    id: setup.contract.id(),
                }),
            ),
        ] {
            let key = add_user_key(&setup, id, SecurityLevel::HIGH, bounds);
            let card = signed_with_key(creation(&setup, true).await, &key).await;
            assert_eq!(setup.check_tx(&card), Vec::<u32>::new(), "key {id}");
            let tx = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&card, &tx);
            assert_eq!(paid_refusal(&result), None, "key {id}: {result:?}");
            assert_eq!(balance(&setup, setup.contract_owner.id(), &tx), 10);
        }
    }
}

#[tokio::test]
async fn should_refuse_to_build_what_the_network_would_refuse_for_its_key() {
    for (protocol_version, refused) in [(15, false), (16, true)] {
        let version = PlatformVersion::get(protocol_version).expect("version");
        let setup = external_setup(version, false);
        let high = add_user_key(&setup, 2, SecurityLevel::HIGH, None);
        let bound = add_user_key(
            &setup,
            3,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContract {
                id: setup.contract.id(),
            }),
        );
        let build = |key: IdentityPublicKey, signer: SimpleSigner| {
            let (document, entropy) = setup.card_of(&setup.user);
            let setup = &setup;
            async move {
                BatchTransition::new_document_creation_transition_from_document(
                    document,
                    setup.contract.document_type_for_name("card").expect("card"),
                    entropy.0,
                    &key,
                    2,
                    0,
                    Some(payment_info(setup)),
                    &signer,
                    version,
                    None,
                )
                .await
            }
        };
        let mut bound_signer = bound.signer.clone();
        let private_key = *bound_signer
            .private_keys
            .get(&bound.unbounded)
            .expect("private key");
        bound_signer.add_identity_public_key(bound.stored.clone(), private_key);

        let by_level = build(high.stored.clone(), high.signer.clone()).await;
        let by_bounds = build(bound.stored.clone(), bound_signer).await;
        if refused {
            assert_matches!(
                by_level,
                Err(ProtocolError::InvalidSignaturePublicKeySecurityLevelError(error))
                    if error.allowed_key_security_levels() == vec![SecurityLevel::CRITICAL]
            );
            assert_matches!(
                by_bounds,
                Err(ProtocolError::ConsensusError(error)) if error.code() == OUT_OF_BOUNDS
            );
        } else {
            by_level.expect("a HIGH key signs a HIGH document type");
            by_bounds.expect("the card is inside the bounds");
        }
    }
}

/// The action `transition` transforms into for the user signing with `key`
fn transformed(
    setup: &Sponsorship,
    transition: &BatchTransition,
    key: &UserKey,
) -> (BatchTransitionAction, PartialIdentity) {
    let mut user = setup.user.clone().into_partial_identity_info();
    user.loaded_public_keys
        .insert(key.stored.id(), key.stored.clone());
    let state = setup.platform.state.load();
    let platform_ref = PlatformRef {
        drive: &setup.platform.drive,
        state: &state,
        config: &setup.platform.config,
        core_rpc: &setup.platform.core_rpc,
    };
    let mut context =
        StateTransitionExecutionContext::default_for_platform_version(setup.platform_version)
            .expect("context");
    let result = transition
        .transform_into_action_for_signer(
            &platform_ref,
            &BlockInfo::default(),
            &None,
            Some(&user),
            ValidationMode::Validator,
            &mut context,
            None,
        )
        .expect("transform");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let Some(StateTransitionAction::BatchAction(action)) = result.data else {
        panic!("expected a batch action")
    };
    (action, user)
}

#[tokio::test]
async fn should_read_and_bill_the_memberships_of_the_tokens_contract_once_for_a_group_bound_key() {
    for (protocol_version, group, read, refusal) in [
        (15, Some(CARDS_AND_THE_TOKEN), false, None),
        (16, Some(CARDS_AND_THE_TOKEN), true, None),
        // The card itself is refused, before the payment is judged
        (16, Some(THE_TOKEN_ONLY), true, Some(OUT_OF_BOUNDS)),
        (16, None, false, None),
    ] {
        let case = format!("protocol version {protocol_version}, group {group:?}");
        let version = PlatformVersion::get(protocol_version).expect("version");
        let setup = external_setup(version, false);
        register_groups(&setup);
        let key = add_user_key(
            &setup,
            2,
            SecurityLevel::CRITICAL,
            group.and_then(bound_to_group),
        );
        let card = signed_with_key(creation(&setup, true).await, &key).await;
        let StateTransition::Batch(batch) = &card else {
            panic!("expected a batch")
        };
        let (action, user) = transformed(&setup, batch, &key);
        let of_the_issuer = action.contract_group_memberships(&issuer_id(&setup));
        assert_eq!(of_the_issuer.is_some(), read, "{case}");

        let mut context = StateTransitionExecutionContext::default_for_platform_version(version)
            .expect("context");
        let result = batch
            .validate_advanced_structure_from_state(
                &BlockInfo::default(),
                setup.platform.config.network,
                &StateTransitionAction::BatchAction(action.clone()),
                Some(&user),
                &mut context,
                version,
            )
            .expect("validate");
        let codes: Vec<u32> = result.errors.iter().map(|error| error.code()).collect();
        assert_eq!(codes, Vec::from_iter(refusal), "{case}");
        let billed: Vec<_> = context
            .operations_slice()
            .iter()
            .filter_map(|operation| match operation {
                ValidationOperation::PrecalculatedOperation(fee) => Some(fee.clone()),
                _ => None,
            })
            .collect();
        // The issuer's first: nothing can refuse the batch before it is billed.
        let expected: Vec<_> = [issuer_id(&setup), setup.contract.id()]
            .iter()
            .filter_map(|contract_id| action.contract_group_memberships(contract_id))
            .map(|resolved| resolved.fee.clone())
            .collect();
        assert_eq!(
            expected.len(),
            group.is_some() as usize + read as usize,
            "{case}"
        );
        assert_eq!(billed, expected, "{case}");
    }
}

#[tokio::test]
async fn should_admit_and_recheck_a_card_signed_by_a_key_bound_to_a_group_holding_the_token() {
    let setup = external_setup(PlatformVersion::latest(), false);
    register_groups(&setup);
    let key = add_user_key(
        &setup,
        2,
        SecurityLevel::CRITICAL,
        bound_to_group(CARDS_AND_THE_TOKEN),
    );
    let card = signed_with_key(creation(&setup, true).await, &key).await;
    for level in [FirstTimeCheck, Recheck] {
        assert_eq!(setup.check_tx_at(&card, level), Vec::<u32>::new());
    }
}
