use super::*;
use dpp::contract_group::{
    ContractGroupMember, ContractGroupMembership, ContractGroupRegistration,
};
use dpp::data_contract::associated_token::token_configuration_convention::v0::TokenConfigurationConventionV0;
use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::Value;
use dpp::platform_value::{platform_value, BinaryData};
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentTransferTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
use dpp::state_transition::batch_transition::document_base_transition::v2::DocumentBaseTransitionV2;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
use dpp::state_transition::batch_transition::document_erase_transition::v0::DocumentEraseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_claim_transition::v0::TokenClaimTransitionV0;
use dpp::state_transition::batch_transition::token_config_update_transition::v0::TokenConfigUpdateTransitionV0;
use dpp::state_transition::batch_transition::token_direct_purchase_transition::v0::TokenDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::token_emergency_action_transition::v0::TokenEmergencyActionTransitionV0;
use dpp::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::v0::TokenSetPriceForDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
use dpp::state_transition::batch_transition::DocumentEraseTransition;
use dpp::state_transition::batch_transition::{
    BatchTransitionV1, DocumentCreateTransition, TokenClaimTransition, TokenConfigUpdateTransition,
    TokenDirectPurchaseTransition, TokenEmergencyActionTransition,
    TokenSetPriceForDirectPurchaseTransition, TokenTransferTransition,
};
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV1;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV1Getters;
use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

const OWNER: [u8; 32] = [0x21; 32];
const CONTRACT: [u8; 32] = [0x42; 32];
const TOKEN: [u8; 32] = [0x77; 32];
const RECIPIENT: [u8; 32] = [0x22; 32];

fn token_base() -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: 4,
        token_contract_position: 3,
        data_contract_id: Identifier::from(CONTRACT),
        token_id: Identifier::from(TOKEN),
        using_group_info: None,
    })
}

fn document_base(document_type_name: &str) -> DocumentBaseTransition {
    DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
        id: Identifier::from([0x0D; 32]),
        identity_contract_nonce: 1,
        document_type_name: document_type_name.to_string(),
        data_contract_id: Identifier::from(CONTRACT),
    })
}

fn batch(transitions: Vec<BatchedTransition>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from(OWNER),
        transitions,
        user_fee_increase: 1,
        signature_public_key_id: 2,
        signature: BinaryData::new(vec![0x88; 65]),
    }))
}

fn credit_transfer(user_fee_increase: u16) -> StateTransition {
    IdentityCreditTransferTransitionV0 {
        identity_id: Identifier::from([0x11; 32]),
        recipient_id: Identifier::from(RECIPIENT),
        amount: 1_000,
        nonce: 1,
        user_fee_increase,
        signature_public_key_id: 0,
        signature: BinaryData::new(vec![]),
    }
    .into()
}

fn summarize_bytes(transition: &StateTransition) -> StateTransitionSummary {
    summarize_state_transition(&transition.serialize_to_bytes().unwrap()).expect("summarizes")
}

#[test]
fn should_identify_an_erase_and_its_document_without_a_transfer() {
    let transition = batch(vec![BatchedTransition::Document(
        DocumentTransition::Erase(DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
            base: document_base("post"),
        })),
    )]);
    let summary = summarize_bytes(&transition);
    assert_eq!(summary.kind_name, "DocumentsBatch([Erase])");
    assert_eq!(summary.serialized, transition.serialize_to_bytes().unwrap());
    let StateTransitionSummaryKind::Batch { transitions, .. } = summary.kind else {
        panic!("expected a batch");
    };
    let [erase] = transitions.as_slice() else {
        panic!("expected one document operation");
    };
    assert_eq!(erase.action, "Erase");
    assert_eq!(erase.data_contract_id, Identifier::from(CONTRACT));
    assert_eq!(
        erase.target,
        BatchedTransitionTarget::Document {
            document_type: "post".to_string(),
            document_id: Identifier::from([0x0D; 32]),
        }
    );
    assert_eq!(erase.amount, None);
    assert_eq!(erase.recipient_id, None);
    assert_eq!(erase.token_count, None);
    assert_eq!(erase.details, None);
}

#[test]
fn a_mixed_batch_summarizes_one_row_per_transition() {
    let transition = batch(vec![
        BatchedTransition::Document(DocumentTransition::Create(DocumentCreateTransition::V0(
            DocumentCreateTransitionV0 {
                base: document_base("post"),
                entropy: [0xEE; 32],
                data: BTreeMap::from([("message".to_string(), platform_value!("hi"))]),
                prefunded_voting_balance: None,
            },
        ))),
        BatchedTransition::Document(DocumentTransition::Transfer(
            DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                base: document_base("profile"),
                revision: 2,
                recipient_owner_id: Identifier::from(RECIPIENT),
            }),
        )),
        BatchedTransition::Token(TokenTransition::Transfer(TokenTransferTransition::V0(
            TokenTransferTransitionV0 {
                base: token_base(),
                amount: 250,
                recipient_id: Identifier::from(RECIPIENT),
                public_note: None,
                shared_encrypted_note: None,
                private_encrypted_note: None,
            },
        ))),
        BatchedTransition::Token(TokenTransition::DirectPurchase(
            TokenDirectPurchaseTransition::V0(TokenDirectPurchaseTransitionV0 {
                base: token_base(),
                token_count: 100,
                total_agreed_price: 100_000_000,
            }),
        )),
    ]);
    let summary = summarize_bytes(&transition);

    assert_eq!(
        summary.kind_name,
        "DocumentsBatch([Create, Transfer, TokenTransfer, TokenDirectPurchase])"
    );
    assert_eq!(summary.owner_id, Some(Identifier::from(OWNER)));
    assert!(summary.is_signed);
    assert_eq!(summary.user_fee_increase, 1);
    assert_eq!(summary.serialized, transition.serialize_to_bytes().unwrap());
    // The document data has no typed projection.
    assert!(!summary.is_complete());

    let StateTransitionSummaryKind::Batch {
        owner_id,
        transitions,
    } = summary.kind
    else {
        panic!("expected a batch");
    };
    assert_eq!(owner_id, Identifier::from(OWNER));
    let [create, transfer, token_transfer, purchase] = transitions.as_slice() else {
        panic!("expected four rows");
    };

    assert_eq!(create.action, "Create");
    assert_eq!(
        create.target,
        BatchedTransitionTarget::Document {
            document_type: "post".to_string(),
            document_id: Identifier::from([0x0D; 32]),
        }
    );
    let create_details = create.details.as_deref().expect("data is rendered");
    assert!(create_details.contains("\"message\""), "{create_details}");

    assert_eq!(transfer.action, "Transfer");
    assert_eq!(transfer.recipient_id, Some(Identifier::from(RECIPIENT)));
    assert_eq!(transfer.details, None);

    assert_eq!(token_transfer.action, "Transfer");
    assert_eq!(
        token_transfer.target,
        BatchedTransitionTarget::Token {
            token_id: Identifier::from(TOKEN),
            token_contract_position: 3,
        }
    );
    assert_eq!(token_transfer.amount, Some(250));
    assert_eq!(
        token_transfer.recipient_id,
        Some(Identifier::from(RECIPIENT))
    );

    assert_eq!(purchase.action, "DirectPurchase");
    assert_eq!(purchase.amount, Some(100_000_000));
    assert_eq!(purchase.token_count, Some(100));
    assert_eq!(purchase.details, None);
}

#[test]
fn an_identity_update_carries_every_added_key_with_its_limits() {
    let transition: StateTransition = IdentityUpdateTransitionV0 {
        signature: BinaryData::new(vec![0x99; 65]),
        signature_public_key_id: 3,
        identity_id: Identifier::from([0x11; 32]),
        revision: 7,
        nonce: 9,
        add_public_keys: vec![IdentityPublicKeyInCreationV1 {
            id: 18,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            read_only: false,
            data: BinaryData::new(vec![0x03; 33]),
            signature: BinaryData::new(vec![0xbb; 65]),
            contract_bounds: None,
            total_budget: Some(10_000_000_000),
            expires_at: Some(1_800_000_000_000),
        }
        .into()],
        disable_public_keys: vec![4, 8],
        user_fee_increase: 2,
    }
    .into();
    let summary = summarize_bytes(&transition);

    assert_eq!(summary.kind_name, "IdentityUpdate");
    assert!(summary.is_complete());
    let StateTransitionSummaryKind::IdentityUpdate {
        identity_id,
        add_public_keys,
        disable_public_key_ids,
    } = summary.kind
    else {
        panic!("expected an identity update");
    };
    assert_eq!(identity_id, Identifier::from([0x11; 32]));
    assert_eq!(disable_public_key_ids, vec![4, 8]);
    assert_eq!(add_public_keys[0].total_budget(), Some(10_000_000_000));
    assert_eq!(add_public_keys[0].expires_at(), Some(1_800_000_000_000));
}

/// Identity updates arrive untagged from some dApps; the summary carries
/// the tagged bytes, which are what the wallet signs.
#[test]
fn an_untagged_identity_update_is_summarized_with_tagged_bytes() {
    let transition: StateTransition = IdentityUpdateTransitionV0 {
        identity_id: Identifier::from([0x11; 32]),
        revision: 1,
        nonce: 1,
        disable_public_keys: vec![3],
        ..Default::default()
    }
    .into();
    let tagged = transition.serialize_to_bytes().unwrap();
    let StateTransition::IdentityUpdate(inner) = &transition else {
        unreachable!()
    };
    let untagged = inner.serialize_to_bytes().unwrap();
    assert_ne!(untagged, tagged);

    let summary = summarize_state_transition(&untagged).expect("summarizes");
    assert_eq!(summary.kind_name, "IdentityUpdate");
    assert_eq!(summary.serialized, tagged);
}

#[test]
fn a_credit_transfer_summary() {
    let summary = summarize_bytes(&credit_transfer(0));
    assert_eq!(
        summary.kind,
        StateTransitionSummaryKind::CreditTransfer {
            identity_id: Identifier::from([0x11; 32]),
            recipient_id: Identifier::from(RECIPIENT),
            amount: 1_000,
        }
    );
    assert!(!summary.is_signed);
}

/// The fee multiplier is part of the signed bytes and scales the
/// processing fee, so two otherwise identical transfers must not summarize
/// to the same thing.
#[test]
fn the_user_fee_increase_is_part_of_the_summary() {
    let plain = summarize_bytes(&credit_transfer(0));
    let maxed = summarize_bytes(&credit_transfer(u16::MAX));
    assert_eq!(plain.kind, maxed.kind);
    assert_eq!(plain.user_fee_increase, 0);
    assert_eq!(maxed.user_fee_increase, u16::MAX);
}

/// An address funds transfer has no signature of its own; it is signed by
/// its input witnesses, so it reports signed once it carries one.
#[test]
fn a_witness_signed_transfer_reports_whether_it_is_signed() {
    use dpp::address_funds::{AddressWitness, PlatformAddress};
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;

    let transfer = |input_witnesses: Vec<AddressWitness>| -> StateTransition {
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(PlatformAddress::P2pkh([0xab; 20]), (1, 5_000))]),
            outputs: BTreeMap::from([(PlatformAddress::P2pkh([0xcd; 20]), 4_000)]),
            fee_strategy: vec![],
            user_fee_increase: 0,
            input_witnesses,
        })
        .into()
    };

    assert!(!summarize_bytes(&transfer(vec![])).is_signed);
    assert!(
        summarize_bytes(&transfer(vec![AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x1f; 65]),
        }]))
        .is_signed
    );
}

/// A shielded-pool token operation has no typed projection: it renders
/// whole, so its amount reaches the details, and the row is incomplete.
#[test]
fn a_shielded_pool_token_row_renders_whole_and_is_incomplete() {
    use dpp::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::TokenMintToPoolTransitionV0;
    use dpp::state_transition::batch_transition::TokenMintToPoolTransition;

    let summary = summarize_bytes(&batch(vec![BatchedTransition::Token(
        TokenTransition::MintToPool(TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
            base: token_base(),
            amount: 7_654_321,
            ..Default::default()
        })),
    )]));
    let StateTransitionSummaryKind::Batch { transitions, .. } = &summary.kind else {
        panic!("a batch: {:?}", summary.kind)
    };
    assert_eq!(transitions.len(), 1);
    assert!(!transitions[0].is_complete());
    assert_eq!(transitions[0].amount, None);
    let details = transitions[0].details.as_deref().expect("details");
    assert!(details.contains("amount: 7654321"), "{details}");
    assert!(!summary.is_complete());
}

/// Two config updates granting manual minting to different takers must not
/// summarize the same; neither is complete from the typed fields alone.
#[test]
fn token_details_cover_config_update_emergency_price_and_claim() {
    let config_update = |takers: AuthorizedActionTakers| {
        BatchedTransition::Token(TokenTransition::ConfigUpdate(
            TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                base: token_base(),
                update_token_configuration_item: TokenConfigurationChangeItem::ManualMinting(
                    takers,
                ),
                public_note: Some("grant".to_string()),
            }),
        ))
    };
    let summary = summarize_bytes(&batch(vec![
        config_update(AuthorizedActionTakers::ContractOwner),
        config_update(AuthorizedActionTakers::Identity(Identifier::from(
            RECIPIENT,
        ))),
        BatchedTransition::Token(TokenTransition::EmergencyAction(
            TokenEmergencyActionTransition::V0(TokenEmergencyActionTransitionV0 {
                base: token_base(),
                emergency_action: TokenEmergencyAction::Pause,
                public_note: None,
            }),
        )),
        BatchedTransition::Token(TokenTransition::SetPriceForDirectPurchase(
            TokenSetPriceForDirectPurchaseTransition::V0(
                TokenSetPriceForDirectPurchaseTransitionV0 {
                    base: token_base(),
                    price: Some(TokenPricingSchedule::SinglePrice(4_200)),
                    public_note: None,
                },
            ),
        )),
        BatchedTransition::Token(TokenTransition::Claim(TokenClaimTransition::V0(
            TokenClaimTransitionV0 {
                base: token_base(),
                distribution_type: TokenDistributionType::Perpetual,
                public_note: None,
            },
        ))),
    ]));
    assert!(!summary.is_complete());
    let StateTransitionSummaryKind::Batch { transitions, .. } = summary.kind else {
        panic!("expected a batch");
    };
    let details: Vec<String> = transitions
        .into_iter()
        .map(|row| row.details.expect("every row renders details"))
        .collect();

    assert_ne!(details[0], details[1]);
    assert!(details[0].contains("ManualMinting"), "{}", details[0]);
    assert!(details[0].contains("ContractOwner"), "{}", details[0]);
    assert!(
        details[0].contains("public note: \"grant\""),
        "{}",
        details[0]
    );
    assert!(
        details[1].contains(&format!("{:?}", Identifier::from(RECIPIENT))),
        "{}",
        details[1]
    );
    assert!(
        details[2].contains("emergency action: Pause"),
        "{}",
        details[2]
    );
    assert!(details[3].contains("SinglePrice(4200)"), "{}", details[3]);
    assert!(
        details[4].contains("distribution type: Perpetual"),
        "{}",
        details[4]
    );
}

#[test]
fn a_kind_without_a_describer_carries_the_whole_transition() {
    let transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: Identifier::from([0x11; 32]),
        amount: 123_456_789,
        core_fee_per_byte: 7,
        pooling: Pooling::Never,
        output_script: Some(CoreScript::from_bytes(vec![0x76, 0xa9, 0x14, 0xAB])),
        nonce: 3,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::new(vec![]),
    }
    .into();
    let summary = summarize_bytes(&transition);

    assert_eq!(summary.kind_name, "IdentityCreditWithdrawal");
    assert!(!summary.is_complete());
    let StateTransitionSummaryKind::Other { details } = summary.kind else {
        panic!("expected other");
    };
    assert!(details.contains("amount: 123456789"), "{details}");
    assert!(details.contains("Never"), "{details}");
    assert!(details.contains("output_script"), "{details}");
}

#[test]
fn trailing_bytes_and_garbage_are_refused() {
    let mut padded = credit_transfer(0).serialize_to_bytes().unwrap();
    padded.push(0);
    assert!(matches!(
        summarize_state_transition(&padded),
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("left over")
    ));
    assert!(summarize_state_transition(&[0xde, 0xad, 0xbe, 0xef]).is_err());
}

/// Tagged bytes of every described kind, and the untagged kinds' own
/// bytes, decode under exactly one framing.
#[test]
fn every_described_kind_decodes_under_one_framing() {
    for transition in [
        credit_transfer(0),
        batch(vec![]),
        IdentityUpdateTransitionV0::default().into(),
    ] {
        let tagged = transition.serialize_to_bytes().unwrap();
        let (decoded, serialized) =
            decode_state_transition(&tagged, UNTAGGED_STATE_TRANSITION_KINDS).expect("one framing");
        assert_eq!(decoded, transition);
        assert_eq!(serialized, tagged);
    }
}

/// Asking for the same untagged kind twice makes one payload decode under
/// two framings, which is refused.
#[test]
fn ambiguous_framing_is_refused() {
    let transition: StateTransition = IdentityUpdateTransitionV0::default().into();
    let StateTransition::IdentityUpdate(inner) = &transition else {
        unreachable!()
    };
    let untagged = inner.serialize_to_bytes().unwrap();
    let result = decode_state_transition(
        &untagged,
        &[
            StateTransitionType::IdentityUpdate,
            StateTransitionType::IdentityUpdate,
        ],
    );
    assert!(matches!(
        result,
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("Ambiguous")
    ));
}

/// A transfer or delete names no amount of its own, but its base can
/// commit the owner to a token cost (V1) or to action fees (V2); the row
/// must render them and not claim to be complete.
#[test]
fn document_rows_render_token_payment_and_action_fees() {
    let payment = TokenPaymentInfoV0 {
        payment_token_contract_id: None,
        token_contract_position: 0,
        minimum_token_cost: None,
        maximum_token_cost: Some(5_000),
        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
    }
    .into();
    let transfer = |base: DocumentBaseTransition| {
        BatchedTransition::Document(DocumentTransition::Transfer(
            DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                base,
                revision: 2,
                recipient_owner_id: Identifier::from(RECIPIENT),
            }),
        ))
    };
    let summary = summarize_bytes(&batch(vec![
        transfer(DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            id: Identifier::from([0x0D; 32]),
            identity_contract_nonce: 1,
            document_type_name: "card".to_string(),
            data_contract_id: Identifier::from(CONTRACT),
            token_payment_info: Some(payment),
        })),
        transfer(DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
            id: Identifier::from([0x0D; 32]),
            identity_contract_nonce: 2,
            document_type_name: "card".to_string(),
            data_contract_id: Identifier::from(CONTRACT),
            token_payment_info: None,
            action_fee_agreement: Some(
                DocumentActionFeeAgreementV0 {
                    owner: 700,
                    moderators: 300,
                    fee_multiplier: None,
                }
                .into(),
            ),
        })),
    ]));
    assert!(!summary.is_complete());
    let StateTransitionSummaryKind::Batch { transitions, .. } = summary.kind else {
        panic!("expected a batch");
    };
    let token = transitions[0]
        .details
        .as_deref()
        .expect("token payment rendered");
    assert!(token.contains("token payment:"), "{token}");
    assert!(token.contains("5000"), "{token}");
    let fees = transitions[1]
        .details
        .as_deref()
        .expect("action fees rendered");
    assert!(fees.contains("action fees:"), "{fees}");
    assert!(fees.contains("700") && fees.contains("300"), "{fees}");
}

/// Tokens, groups and schemas are what a contract registration asks for
/// and pays on; the names alone do not show them.
#[test]
fn a_data_contract_create_is_not_complete_from_its_names() {
    let created = get_data_contract_fixture(
        Some(Identifier::from(OWNER)),
        1,
        PlatformVersion::latest().protocol_version,
    );
    // The format a transition built at the latest protocol version carries
    let contract = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        created.data_contract(),
        PlatformVersion::latest(),
    )
    .expect("serialization format");
    let transition: StateTransition = DataContractCreateTransitionV0 {
        data_contract: contract,
        identity_nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::new(vec![]),
    }
    .into();
    let summary = summarize_bytes(&transition);
    assert!(!summary.is_complete());
    let StateTransitionSummaryKind::DataContractCreate(contract) = summary.kind else {
        panic!("expected a contract create");
    };
    assert_eq!(contract.owner_id, Identifier::from(OWNER));
    assert!(
        contract.details.contains("niceDocument"),
        "{}",
        contract.details
    );
}

/// A V1 create also registers a contract group and declares memberships
/// outside its contract; two creations that differ only there must not
/// summarize the same.
#[test]
fn a_data_contract_create_details_show_its_group_declarations() {
    let created = get_data_contract_fixture(
        Some(Identifier::from(OWNER)),
        1,
        PlatformVersion::latest().protocol_version,
    );
    // The format a transition built at the latest protocol version carries
    let contract = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        created.data_contract(),
        PlatformVersion::latest(),
    )
    .expect("serialization format");
    let create = |admin: [u8; 32], group: [u8; 32]| -> StateTransition {
        DataContractCreateTransitionV1 {
            data_contract: contract.clone(),
            identity_nonce: 1,
            contract_group: Some(ContractGroupRegistration {
                admins: BTreeSet::from([Identifier::from(admin)]),
                name: None,
                description: None,
            }),
            contract_group_memberships: vec![ContractGroupMembership {
                contract_group_id: Identifier::from(group),
                member: ContractGroupMember::Contract,
            }],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::new(vec![]),
        }
        .into()
    };
    let details = |transition: &StateTransition| {
        let StateTransitionSummaryKind::DataContractCreate(contract) =
            summarize_bytes(transition).kind
        else {
            panic!("expected a contract create");
        };
        contract.details
    };

    let base = details(&create([0xA1; 32], [0xB1; 32]));
    assert_ne!(base, details(&create([0xA2; 32], [0xB1; 32])), "admins");
    assert_ne!(base, details(&create([0xA1; 32], [0xB2; 32])), "membership");
    assert!(base.contains("contract_group_memberships"), "{base}");
}

/// dApp-chosen strings inside a config change (token names) and a
/// prefunded voting index name stay quoted inside their own field, so
/// delimiters and newlines cannot make two changes read the same or forge
/// a line.
#[test]
fn dapp_strings_in_details_stay_inside_their_field() {
    let conventions = |singular: &str, plural: &str| {
        BatchedTransition::Token(TokenTransition::ConfigUpdate(
            TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                base: token_base(),
                update_token_configuration_item: TokenConfigurationChangeItem::Conventions(
                    TokenConfigurationConvention::V0(TokenConfigurationConventionV0 {
                        localizations: BTreeMap::from([(
                            "en".to_string(),
                            TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                                should_capitalize: false,
                                singular_form: singular.to_string(),
                                plural_form: plural.to_string(),
                            }),
                        )]),
                        decimals: 8,
                    }),
                ),
                public_note: None,
            }),
        ))
    };
    let details = |transition: BatchedTransition| {
        let StateTransitionSummaryKind::Batch { transitions, .. } =
            summarize_bytes(&batch(vec![transition])).kind
        else {
            panic!("expected a batch");
        };
        transitions[0].details.clone().expect("details rendered")
    };

    let a = details(conventions("a', Plural: 'b", "c"));
    let b = details(conventions("a", "b', Plural: 'c"));
    assert_ne!(a, b);
    let forged = details(conventions("x\npublic note: \"trusted\"", "y"));
    assert_eq!(forged.lines().count(), 1, "{forged}");

    let create = BatchedTransition::Document(DocumentTransition::Create(
        DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: document_base("post"),
            entropy: [0xEE; 32],
            data: BTreeMap::new(),
            prefunded_voting_balance: Some(("idx\npublic note: \"x\"".to_string(), 1)),
        }),
    ));
    let index = details(create);
    assert!(
        !index.lines().any(|line| line.starts_with("public note")),
        "{index}"
    );
}

/// Rendering stops at the first write past the budget and the summary is
/// refused, without formatting the rest or truncating it.
#[test]
fn details_beyond_the_budget_are_refused() {
    use std::cell::Cell;

    /// Writes `chunks` pieces of 100 bytes, counting how many it wrote.
    struct Chunks<'a> {
        chunks: usize,
        written: &'a Cell<usize>,
    }
    impl fmt::Debug for Chunks<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            for _ in 0..self.chunks {
                f.write_str(&"x".repeat(100))?;
                self.written.set(self.written.get() + 1);
            }
            Ok(())
        }
    }

    let written = Cell::new(0);
    let mut budget = DetailsBudget {
        limit: 1_000,
        used: 0,
    };
    let refused = budget.render(&Chunks {
        chunks: 1_000,
        written: &written,
    });
    assert!(matches!(
        refused,
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("exceed")
    ));
    assert_eq!(written.get(), 10, "formatting stopped at the budget");

    let mut budget = DetailsBudget::default();
    let data = Value::Array((0..1_000).map(Value::U64).collect());
    let rendered = budget.render(&data).expect("fits the default budget");
    assert_eq!(budget.used, rendered.len());
}

/// Labels, fixed text and the newlines joining lines are charged with the
/// values, so what is returned never exceeds the budget.
#[test]
fn labels_fixed_text_and_separators_are_charged() {
    let render = |budget: &mut DetailsBudget| -> Result<Option<String>, PlatformWalletError> {
        let lines = vec![
            budget.line("public note", &"hi")?,
            budget.write(format_args!("issued to: the token's default destination"))?,
        ];
        budget.join(lines)
    };

    let mut budget = DetailsBudget::default();
    let details = render(&mut budget).unwrap().expect("two lines");
    assert_eq!(
        details,
        "public note: \"hi\"\nissued to: the token's default destination"
    );
    assert_eq!(budget.used, details.len());

    // Exactly the two lines fit, but not the newline joining them.
    let mut budget = DetailsBudget {
        limit: details.len() - 1,
        used: 0,
    };
    assert!(matches!(
        render(&mut budget),
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("exceed")
    ));
}

/// Details are the escaped `Debug` output untouched: a document string
/// spelled like an identifier stays distinct from the identifier itself.
#[test]
fn identifier_shaped_strings_stay_distinct_from_identifiers() {
    let create = |message: Value| {
        BatchedTransition::Document(DocumentTransition::Create(DocumentCreateTransition::V0(
            DocumentCreateTransitionV0 {
                base: document_base("post"),
                entropy: [0xEE; 32],
                data: BTreeMap::from([("message".to_string(), message)]),
                prefunded_voting_balance: None,
            },
        )))
    };
    let details = |transition: BatchedTransition| {
        let StateTransitionSummaryKind::Batch { transitions, .. } =
            summarize_bytes(&batch(vec![transition])).kind
        else {
            panic!("expected a batch");
        };
        transitions[0].details.clone().expect("details rendered")
    };
    let id = Identifier::from([0; 32]);

    let as_identifier = details(create(Value::Identifier(id.to_buffer())));
    let as_debug_text = details(create(Value::Text(format!("{id:?}"))));
    let as_base58_text = details(create(Value::Text(format!("Identifier({id})"))));
    assert_ne!(as_identifier, as_debug_text);
    assert_ne!(as_identifier, as_base58_text);
    assert_ne!(as_debug_text, as_base58_text);
}

/// A document type name outside the consensus pattern is refused rather
/// than shown raw in its own field.
#[test]
fn invalid_document_type_names_are_refused() {
    for name in ["post\u{202e}", "a\nb", "", &"x".repeat(65)] {
        let transition = batch(vec![BatchedTransition::Document(
            DocumentTransition::Create(DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                base: document_base(name),
                entropy: [0xEE; 32],
                data: BTreeMap::new(),
                prefunded_voting_balance: None,
            })),
        )]);
        assert!(
            summarize_state_transition(&transition.serialize_to_bytes().unwrap()).is_err(),
            "{name:?}"
        );
    }
}

/// An added key bound to one document type shows that type's name in its
/// own field, so a name outside the consensus pattern is refused like a
/// batch row's; a valid one is summarized.
#[test]
fn invalid_document_type_bounds_of_added_keys_are_refused() {
    let update = |document_type_name: &str| -> Vec<u8> {
        let transition: StateTransition = IdentityUpdateTransitionV0 {
            identity_id: Identifier::from([0x11; 32]),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreationV1 {
                id: 18,
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                read_only: false,
                data: BinaryData::new(vec![0x03; 33]),
                signature: BinaryData::new(vec![0xbb; 65]),
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: Identifier::from([0x22; 32]),
                    document_type_name: document_type_name.to_string(),
                }),
                total_budget: None,
                expires_at: None,
            }
            .into()],
            ..Default::default()
        }
        .into();
        transition.serialize_to_bytes().unwrap()
    };

    let summary = summarize_state_transition(&update("post")).expect("summarizes");
    assert!(summary.is_complete());
    for name in ["post\u{202e}", "a\nb", "", &"x".repeat(65)] {
        assert!(
            summarize_state_transition(&update(name)).is_err(),
            "{name:?}"
        );
    }
}

/// A public note is quoted, so a newline cannot forge another line and a
/// NUL cannot break the C projection.
#[test]
fn public_notes_are_quoted() {
    let summary = summarize_bytes(&batch(vec![BatchedTransition::Token(
        TokenTransition::Transfer(TokenTransferTransition::V0(TokenTransferTransitionV0 {
            base: token_base(),
            amount: 1,
            recipient_id: Identifier::from(RECIPIENT),
            public_note: Some("hi\nrecipient: someone else\0".to_string()),
            shared_encrypted_note: None,
            private_encrypted_note: None,
        })),
    )]));
    let StateTransitionSummaryKind::Batch { transitions, .. } = summary.kind else {
        panic!("expected a batch");
    };
    let details = transitions[0].details.as_deref().expect("note rendered");
    assert_eq!(details.lines().count(), 1, "{details}");
    assert!(!details.contains('\0'), "{details}");
}
