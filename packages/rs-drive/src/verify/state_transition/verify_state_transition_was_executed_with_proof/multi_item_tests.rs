use super::*;
use crate::drive::balances::balance_path_vec;
use crate::drive::document::index_only_row_commitment;
use crate::drive::tokens::paths::token_balances_path_vec;
use crate::util::common::batch_proof::batch_item_query;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use document_base_transition::{v0::DocumentBaseTransitionV0, DocumentBaseTransition};
use document_create_transition::v0::DocumentCreateTransitionV0;
use document_erase_transition::v0::DocumentEraseTransitionV0;
use document_index_only_delete_transition::v0::DocumentIndexOnlyDeleteTransitionV0;
use dpp::data_contract::accessors::{v0::DataContractV0Getters, v1::DataContractV1Getters};
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::group::{v0::GroupV0, Group};
use dpp::document::Document;
use dpp::group::GroupStateTransitionInfo;
use dpp::group::{
    action_event::GroupActionEvent,
    group_action::{v0::GroupActionV0, GroupAction},
    group_action_status::GroupActionStatus,
};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::*;
use dpp::state_transition::batch_transition::document_create_transition::DocumentFromCreateTransition;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use dpp::state_transition::proof_result::{
    BatchItemKind, CellState, StateCell, StateKey, StateTransitionProofGuarantee,
    StateTransitionProofResult, StateValue, VerifiedBatchFinalState,
};
use dpp::tokens::token_event::TokenEvent;
use grovedb::{Element, PathQuery};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use token_base_transition::{v0::TokenBaseTransitionV0, TokenBaseTransition};
use token_burn_from_pool_transition::{
    v0::TokenBurnFromPoolTransitionV0, TokenBurnFromPoolTransition,
};
use token_config_update_transition::{
    v0::TokenConfigUpdateTransitionV0, TokenConfigUpdateTransition,
};
use token_destroy_frozen_funds_transition::{
    v0::TokenDestroyFrozenFundsTransitionV0, TokenDestroyFrozenFundsTransition,
};
use token_freeze_transition::{v0::TokenFreezeTransitionV0, TokenFreezeTransition};
use token_mint_to_pool_transition::{v0::TokenMintToPoolTransitionV0, TokenMintToPoolTransition};
use token_mint_transition::{v0::TokenMintTransitionV0, TokenMintTransition};
use token_set_price_for_direct_purchase_transition::{
    v0::TokenSetPriceForDirectPurchaseTransitionV0, TokenSetPriceForDirectPurchaseTransition,
};
use token_transfer_transition::{v0::TokenTransferTransitionV0, TokenTransferTransition};
use token_unfreeze_transition::{v0::TokenUnfreezeTransitionV0, TokenUnfreezeTransition};
use BatchedTransition as Item;
use DocumentTransition as Doc;
use TokenTransition as Token;

const OWNER: Identifier = Identifier::new([37; 32]);
const SHAPES: [&str; 17] = [
    "doc",
    "log",
    "contest",
    "like",
    "mint",
    "transfer",
    "freeze",
    "price",
    "history",
    "burnPool",
    "mintPool",
    "groupMint",
    "groupFreeze",
    "groupPrice",
    "groupHistory",
    "groupBurnPool",
    "groupMintPool",
];

struct Fixture {
    drive: Drive,
    contract: Arc<DataContract>,
    version: PlatformVersion,
}

fn batch(transitions: Vec<Item>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions,
        ..Default::default()
    }))
}

impl Fixture {
    fn new() -> Self {
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_transitions_in_documents_batch = 10;
        let drive = setup_drive_with_initial_state_structure(Some(&version));
        let mut json: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/supporting_files/contract/tokens/token-example-contract.json"
        )))
        .unwrap();
        for (name, history) in [("doc", false), ("log", true)] {
            json["documentSchemas"][name] = json!({
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "documentsKeepHistory": history,
                "properties": {
                    "text": {"type": "string", "position": 0, "maxLength": 50}
                },
                "additionalProperties": false
            });
        }
        let likes: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/supporting_files/contract/yappr-likes/yappr-likes-contract.json"
        )))
        .unwrap();
        json["documentSchemas"]["like"] = likes["documentSchemas"]["like"].clone();
        json["documentSchemas"]["like"]["properties"]["postId"]
            .as_object_mut()
            .unwrap()
            .remove("refersTo");
        let contract = Arc::new(DataContract::from_json(json, true, &version).unwrap());
        drive
            .apply_contract(&contract, BlockInfo::default(), true, None, None, &version)
            .unwrap();
        let fixture = Self {
            drive,
            contract,
            version,
        };
        fixture.insert(
            balance_path_vec(),
            OWNER.as_bytes(),
            Element::new_sum_item(1234),
        );
        fixture
    }

    fn insert(&self, path: Vec<Vec<u8>>, key: &[u8], element: Element) {
        self.drive
            .grove
            .insert(
                path.as_slice(),
                key,
                element,
                None,
                None,
                &self.version.drive.grove_version,
            )
            .unwrap()
            .unwrap();
    }

    fn base(&self, n: u8) -> TokenBaseTransition {
        TokenBaseTransition::V0(TokenBaseTransitionV0 {
            identity_contract_nonce: n.into(),
            token_contract_position: 0,
            data_contract_id: self.contract.id(),
            token_id: self.contract.token_id(0).unwrap(),
            using_group_info: None,
        })
    }

    fn doc_base(&self, name: &str, n: u8) -> DocumentBaseTransition {
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::new([n; 32]),
            identity_contract_nonce: n.into(),
            document_type_name: name.into(),
            data_contract_id: self.contract.id(),
        })
    }

    fn item(&self, shape: &str, n: u8) -> Item {
        if matches!(shape, "doc" | "log" | "contest" | "like") {
            return Item::Document(Doc::Create(DocumentCreateTransition::V0(
                DocumentCreateTransitionV0 {
                    base: self.doc_base(if shape == "contest" { "doc" } else { shape }, n),
                    data: if shape == "like" {
                        BTreeMap::from([("postId".into(), Value::Identifier([5; 32]))])
                    } else {
                        BTreeMap::new()
                    },
                    entropy: [n; 32],
                    prefunded_voting_balance: (shape == "contest").then(|| ("vote".into(), 100)),
                },
            )));
        }
        let mut base = self.base(n);
        if shape.starts_with("group") {
            let TokenBaseTransition::V0(inner) = &mut base;
            inner.using_group_info = Some(GroupStateTransitionInfo {
                group_contract_position: 0,
                action_id: Identifier::new([n; 32]),
                action_is_proposer: true,
            });
        }
        let recipient = Identifier::new([n; 32]);
        let actions = || (1..=2).map(action).collect();
        Item::Token(match shape {
            "mint" | "groupMint" => Token::Mint(TokenMintTransition::V0(TokenMintTransitionV0 {
                base,
                issued_to_identity_id: Some(recipient),
                amount: 1,
                public_note: None,
            })),
            "transfer" => Token::Transfer(TokenTransferTransition::V0(TokenTransferTransitionV0 {
                base,
                recipient_id: recipient,
                amount: 1,
                ..Default::default()
            })),
            "freeze" | "groupFreeze" => {
                Token::Freeze(TokenFreezeTransition::V0(TokenFreezeTransitionV0 {
                    base,
                    identity_to_freeze_id: recipient,
                    public_note: None,
                }))
            }
            "unfreeze" => Token::Unfreeze(TokenUnfreezeTransition::V0(TokenUnfreezeTransitionV0 {
                base,
                frozen_identity_id: recipient,
                public_note: None,
            })),
            "price" | "groupPrice" => {
                Token::SetPriceForDirectPurchase(TokenSetPriceForDirectPurchaseTransition::V0(
                    TokenSetPriceForDirectPurchaseTransitionV0 {
                        base,
                        price: None,
                        public_note: None,
                    },
                ))
            }
            "history" | "groupHistory" => Token::DestroyFrozenFunds(
                TokenDestroyFrozenFundsTransition::V0(TokenDestroyFrozenFundsTransitionV0 {
                    base,
                    frozen_identity_id: recipient,
                    public_note: None,
                }),
            ),
            "burnPool" | "groupBurnPool" => Token::BurnFromPool(TokenBurnFromPoolTransition::V0(
                TokenBurnFromPoolTransitionV0 {
                    base,
                    amount: 1,
                    actions: actions(),
                    proof: vec![0; 16384],
                    ..Default::default()
                },
            )),
            "mintPool" | "groupMintPool" => {
                Token::MintToPool(TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
                    base,
                    amount: 1,
                    actions: actions(),
                    proof: vec![0; 16384],
                    ..Default::default()
                }))
            }
            "config" => Token::ConfigUpdate(TokenConfigUpdateTransition::V0(
                TokenConfigUpdateTransitionV0 {
                    base,
                    update_token_configuration_item:
                        TokenConfigurationChangeItem::NewTokensDestinationIdentity(Some(recipient)),
                    public_note: None,
                },
            )),
            _ => panic!("unknown shape {shape}"),
        })
    }

    fn proof(&self, st: &StateTransition) -> Vec<u8> {
        let result = self
            .drive
            .prove_state_transition(st, None, &self.version)
            .unwrap();
        assert!(result.is_valid(), "{:?}", result.errors);
        result.into_data().unwrap()
    }

    fn verify(
        &self,
        st: &StateTransition,
        bytes: &[u8],
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        Drive::verify_state_transition_was_executed_with_proof(
            st,
            &BlockInfo::default(),
            bytes,
            &|id| Ok((*id == self.contract.id()).then(|| self.contract.clone())),
            &self.version,
        )
    }

    fn snapshot(&self, items: Vec<Item>) -> VerifiedBatchFinalState {
        let st = batch(items);
        let bytes = self.proof(&st);
        let expected = self
            .drive
            .grove
            .root_hash(None, &self.version.drive.grove_version)
            .unwrap()
            .unwrap();
        assert_eq!(
            Drive::verify_state_transition_proof_root_before_contract_build(
                &st,
                &bytes,
                &self.version,
                &self.version
            )
            .unwrap(),
            Some(expected)
        );
        let (root, outcome) = self.verify(&st, &bytes).unwrap();
        assert_eq!(root, expected);
        assert_eq!(
            outcome.guarantee(),
            StateTransitionProofGuarantee::AffectedState
        );
        assert_eq!(outcome.owner_balance(), Some(1234));
        let StateTransitionProofResult::VerifiedBatchFinalState(result) = outcome.into_result()
        else {
            panic!("expected batch")
        };
        assert_eq!(
            result.batch_cells,
            vec![StateCell {
                key: StateKey::IdentityCreditBalance { identity_id: OWNER },
                state: CellState::Value(StateValue::Credits(1234))
            }]
        );
        let StateTransition::Batch(BatchTransition::V1(batch)) = st else {
            unreachable!()
        };
        assert_eq!(result.items.len(), batch.transitions.len());
        for (i, (item, verified)) in batch.transitions.iter().zip(&result.items).enumerate() {
            assert_eq!(usize::from(verified.item_index), i);
            assert_eq!(verified.kind, BatchItemKind::from(item.borrow_as_ref()));
            let mut query =
                batch_item_query(item.borrow_as_ref(), &self.contract, OWNER, &self.version)
                    .unwrap();
            query.query.limit = Some(47);
            let direct = self
                .drive
                .grove
                .query_keys_optional(
                    &query,
                    true,
                    true,
                    false,
                    None,
                    &self.version.drive.grove_version,
                )
                .unwrap()
                .unwrap();
            assert_eq!(verified.cells.len(), direct.len());
            for (cell, (_, _, value)) in verified.cells.iter().zip(direct) {
                assert!(!matches!(cell.key, StateKey::Other { .. }));
                assert_eq!(cell.state == CellState::Absent, value.is_none());
            }
        }
        result
    }
}

fn action(n: u8) -> SerializedAction {
    SerializedAction {
        nullifier: [n; 32],
        rk: [0; 32],
        cmx: [0; 32],
        encrypted_note: vec![0; 216],
        cv_net: [0; 32],
        spend_auth_sig: [0; 64],
    }
}

fn widest(f: &Fixture, count: u8) -> Vec<Item> {
    let mut pool = f.item("groupBurnPool", 1);
    let Item::Token(Token::BurnFromPool(TokenBurnFromPoolTransition::V0(burn))) = &mut pool else {
        unreachable!()
    };
    burn.actions = (1..=count).map(action).collect();
    std::iter::once(pool)
        .chain((2..=10).map(|n| f.item("groupMint", n)))
        .collect()
}

#[test]
fn should_prove_the_final_state_of_every_item_in_wire_order() {
    let f = Fixture::new();
    let mut pairs = 0;
    for (index, left) in SHAPES.iter().enumerate() {
        for right in &SHAPES[index..] {
            if left.ends_with("Pool") && right.ends_with("Pool") {
                continue;
            }
            let items = vec![f.item(left, 1), f.item(right, 2)];
            f.snapshot(items.clone());
            f.snapshot(items.into_iter().rev().collect());
            pairs += 1;
        }
    }
    assert_eq!(pairs, 143);
    f.snapshot(
        [
            "doc",
            "log",
            "contest",
            "like",
            "mint",
            "transfer",
            "freeze",
            "price",
            "groupHistory",
            "groupMintPool",
        ]
        .into_iter()
        .zip(1..)
        .map(|(s, n)| f.item(s, n))
        .collect(),
    );
    f.snapshot((1..=10).map(|n| f.item("doc", n)).collect());
    let same = f.snapshot(vec![f.item("mint", 1); 10]);
    assert!(same
        .items
        .iter()
        .all(|item| item.cells == same.items[0].cells));
    let max = widest(&f, 16);
    assert!(batch(max.clone()).serialize_to_bytes().unwrap().len() <= 65535);
    let wide = f.snapshot(max);
    assert_eq!(
        wide.items.iter().map(|i| i.cells.len()).sum::<usize>() + wide.batch_cells.len(),
        46
    );
    let frozen = f.snapshot(vec![f.item("freeze", 1), f.item("unfreeze", 1)]);
    assert_eq!(frozen.items[0].cells, frozen.items[1].cells);
    let token_id = f.contract.token_id(0).unwrap();
    f.insert(
        token_balances_path_vec(token_id.to_buffer()),
        OWNER.as_bytes(),
        Element::new_sum_item(17),
    );
    let transfers = f.snapshot(vec![f.item("transfer", 1), f.item("transfer", 2)]);
    for transfer in transfers.items {
        assert!(transfer.cells.contains(&StateCell {
            key: StateKey::TokenBalance {
                token_id,
                identity_id: OWNER
            },
            state: CellState::Value(StateValue::TokenAmount(17)),
        }));
    }
}

#[test]
fn should_report_absence_and_commitments_without_building_documents() {
    let f = Fixture::new();
    let ty = f.contract.document_type_for_name("like").unwrap();
    let delete = Item::Document(Doc::IndexOnlyDelete(DocumentIndexOnlyDeleteTransition::V0(
        DocumentIndexOnlyDeleteTransitionV0 {
            base: f.doc_base("like", 1),
            data: BTreeMap::from([
                ("postId".into(), Value::Identifier([5; 32])),
                ("hashtag".into(), Value::Text("old".into())),
            ]),
        },
    )));
    let create = f.item("like", 2);
    let Item::Document(Doc::Create(ref transition)) = create else {
        unreachable!()
    };
    let doc = Document::try_from_create_transition(
        transition,
        OWNER,
        &BlockInfo::default(),
        &f.contract,
        &ty,
        &f.version,
    )
    .unwrap();
    let commitment = index_only_row_commitment(&doc, ty, &f.version).unwrap();
    f.drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&doc, None)),
                    owner_id: None,
                },
                contract: &f.contract,
                document_type: ty,
            },
            false,
            BlockInfo::default(),
            true,
            None,
            &f.version,
        )
        .unwrap();
    let items = vec![delete, create];
    let present = f.snapshot(items.clone());
    assert_eq!(present.items[0].cells[0].key, present.items[1].cells[0].key);
    for (item, matches_item) in present.items.iter().zip([false, true]) {
        assert_eq!(
            item.cells[0].state,
            CellState::Commitment {
                stored: commitment,
                matches_item
            }
        );
    }
    f.drive
        .delete_index_only_document_for_contract(
            doc,
            &f.contract,
            ty,
            BlockInfo::default(),
            true,
            None,
            &f.version,
        )
        .unwrap();
    let gone = f.snapshot(items);
    assert!(gone
        .items
        .iter()
        .all(|i| i.cells[0].state == CellState::Absent));
}

#[test]
fn should_report_only_the_proved_group_signer_power() {
    let f = Fixture::new();
    let contract = f.contract.id();
    let groups = BTreeMap::from([(
        0,
        Group::V0(GroupV0 {
            members: BTreeMap::from([(OWNER, 3), (Identifier::new([42; 32]), 5)]),
            required_power: 5,
        }),
    )]);
    f.drive
        .add_new_groups(
            contract,
            &groups,
            &BlockInfo::default(),
            true,
            None,
            &f.version,
        )
        .unwrap();
    for (n, status) in [
        (1, GroupActionStatus::ActionActive),
        (2, GroupActionStatus::ActionClosed),
    ] {
        let action = GroupAction::V0(GroupActionV0 {
            contract_id: contract,
            proposer_id: OWNER,
            token_contract_position: 0,
            event: GroupActionEvent::TokenEvent(TokenEvent::Burn(1, OWNER, None)),
        });
        f.drive
            .add_group_action(
                contract,
                0,
                Some(action),
                false,
                Identifier::new([n; 32]),
                OWNER,
                3,
                &BlockInfo::default(),
                true,
                None,
                &f.version,
            )
            .unwrap();
        if n == 2 {
            f.drive
                .add_group_action(
                    contract,
                    0,
                    None,
                    true,
                    Identifier::new([n; 32]),
                    Identifier::new([42; 32]),
                    5,
                    &BlockInfo::default(),
                    true,
                    None,
                    &f.version,
                )
                .unwrap();
        }
        let result = f.snapshot(vec![f.item("groupMint", n), f.item("groupMint", 3)]);
        let signer = |cell: &&StateCell| matches!(cell.key, StateKey::GroupActionSigner { .. });
        let proved: Vec<_> = result.items[0].cells.iter().filter(signer).collect();
        assert_eq!(proved.len(), 2);
        let member = proved.iter().find(|cell| {
            matches!(cell.key, StateKey::GroupActionSigner { status: branch, .. } if branch == status)
        }).unwrap();
        assert_eq!(
            member.state,
            CellState::Value(StateValue::GroupSignerPower {
                member_power: 3,
                total_power: Some(if n == 2 { 8 } else { 3 })
            })
        );
        assert!(proved.iter().any(|cell| cell.state == CellState::Absent));
        assert!(result.items[1]
            .cells
            .iter()
            .filter(signer)
            .all(|cell| cell.state == CellState::Absent));
    }
}

#[test]
fn should_prove_a_mint_to_its_named_recipient_whatever_the_default_becomes() {
    let mut f = Fixture::new();
    let token = f.contract.token_id(0).unwrap();
    let recipient = Identifier::new([1; 32]);
    f.insert(
        token_balances_path_vec(token.to_buffer()),
        recipient.as_bytes(),
        Element::new_sum_item(91),
    );
    // The node and the client's cached contract disagree about the default.
    Arc::make_mut(&mut f.contract)
        .token_configuration_mut(0)
        .unwrap()
        .distribution_rules_mut()
        .set_new_tokens_destination_identity(Some(Identifier::new([2; 32])));
    let mint = f.item("mint", 1);
    let config = f.item("config", 2);
    for items in [
        vec![mint.clone(), config.clone()],
        vec![config, mint.clone()],
        vec![mint, f.item("doc", 3)],
    ] {
        let snapshot = f.snapshot(items);
        let item = snapshot
            .items
            .iter()
            .find(|i| i.kind == BatchItemKind::TokenMint)
            .unwrap();
        assert_eq!(
            item.cells,
            vec![StateCell {
                key: StateKey::TokenBalance {
                    token_id: token,
                    identity_id: recipient
                },
                state: CellState::Value(StateValue::TokenAmount(91))
            }]
        );
    }
}

#[test]
fn should_refuse_a_proof_with_a_key_the_merged_query_does_not_name() {
    let f = Fixture::new();
    let mint = f.item("mint", 1);
    let other = f.item("mint", 2);
    let transfer = f.item("transfer", 3);
    let st = batch(vec![mint.clone(), other.clone()]);
    let valid = f.proof(&st);
    assert!(f.verify(&st, &valid[..valid.len() / 2]).is_err());
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(f.verify(&st, &trailing).is_err());
    let old_root = f.verify(&st, &valid).unwrap().0;
    let token = f.contract.token_id(0).unwrap();
    f.insert(
        token_balances_path_vec(token.to_buffer()),
        &[1; 32],
        Element::new_sum_item(91),
    );
    f.insert(
        token_balances_path_vec(token.to_buffer()),
        &[2; 32],
        Element::new_sum_item(92),
    );
    f.insert(
        token_balances_path_vec(token.to_buffer()),
        &[3; 32],
        Element::new_sum_item(93),
    );
    assert_ne!(old_root, f.verify(&st, &f.proof(&st)).unwrap().0);
    let wider = batch(vec![mint.clone(), other, transfer]);
    assert!(f.verify(&wider, &f.proof(&st)).is_err());
    assert!(f.verify(&st, &f.proof(&wider)).is_err());
    assert!(f.verify(&st, &f.proof(&batch(vec![mint]))).is_err());
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        &st,
        &BlockInfo::default(),
        &valid,
        &|_| Ok(None),
        &f.version
    )
    .is_err());
}

#[test]
fn should_require_a_present_signer_balance_in_both_verification_steps() {
    let f = Fixture::new();
    let st = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::new([77; 32]),
        transitions: vec![f.item("mint", 1), f.item("doc", 2)],
        ..Default::default()
    }));
    let proof = f.proof(&st);
    assert!(f.verify(&st, &proof).is_err());
    assert!(
        Drive::verify_state_transition_proof_root_before_contract_build(
            &st, &proof, &f.version, &f.version
        )
        .is_err()
    );
}

fn refused(f: &Fixture, st: &StateTransition, version: &PlatformVersion) {
    assert!(f
        .drive
        .prove_state_transition(st, None, version)
        .unwrap()
        .is_err());
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        st,
        &BlockInfo::default(),
        &[],
        &|_| panic!("unexpected lookup"),
        version
    )
    .is_err());
    assert!(
        Drive::verify_state_transition_proof_root_before_contract_build(st, &[], version, version)
            .is_err()
    );
}

#[test]
fn should_bound_a_raw_proof_request_for_a_multi_item_batch() {
    let f = Fixture::new();
    let doc = f.item("doc", 1);
    let Item::Document(ref inner) = doc else {
        unreachable!()
    };
    let v0 = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
        owner_id: OWNER,
        transitions: vec![inner.clone(); 2],
        ..Default::default()
    }));
    refused(&f, &v0, &f.version);
    let erase = Item::Document(Doc::Erase(DocumentEraseTransition::V0(
        DocumentEraseTransitionV0 {
            base: f.doc_base("log", 2),
        },
    )));
    let mint = Item::Token(Token::Mint(TokenMintTransition::V0(
        TokenMintTransitionV0 {
            base: f.base(3),
            issued_to_identity_id: None,
            amount: 1,
            public_note: None,
        },
    )));
    for items in [
        vec![doc.clone(); 11],
        vec![doc.clone(), erase],
        vec![doc.clone(), mint],
        vec![f.item("burnPool", 1), f.item("mintPool", 2)],
        widest(&f, 17),
    ] {
        refused(&f, &batch(items), &f.version);
    }
    // A raw request can attach a group to a transfer, adding a 47th
    // terminal before the regular transition rules have run.
    let mut excess = widest(&f, 16);
    let Item::Token(Token::Mint(TokenMintTransition::V0(group))) = excess.pop().unwrap() else {
        unreachable!()
    };
    excess.push(Item::Token(Token::Transfer(TokenTransferTransition::V0(
        TokenTransferTransitionV0 {
            base: group.base,
            recipient_id: Identifier::new([10; 32]),
            amount: 1,
            ..Default::default()
        },
    ))));
    refused(&f, &batch(excess), &f.version);
    let mut unknown = f.version.clone();
    unknown.protocol_version = u32::MAX;
    refused(&f, &batch(vec![doc.clone(), f.item("mint", 1)]), &unknown);
    let mut limits = f.version.clone();
    limits.system_limits.max_batch_proof_keys = 45;
    let wide = batch(widest(&f, 16));
    assert!(f
        .drive
        .prove_state_transition(&wide, None, &limits)
        .unwrap()
        .is_err());
    let proof = f.proof(&wide);
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        &wide,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(Some(f.contract.clone())),
        &limits
    )
    .is_err());
    let mut small = f.version.clone();
    small.system_limits.max_batch_proof_bytes = (proof.len() - 1) as u32;
    assert!(f
        .drive
        .prove_state_transition(&wide, None, &small)
        .unwrap()
        .is_err());
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        &wide,
        &BlockInfo::default(),
        &proof,
        &|_| panic!("unexpected lookup"),
        &small
    )
    .is_err());
    assert!(
        Drive::verify_state_transition_proof_root_before_contract_build(
            &wide, &proof, &small, &small
        )
        .is_err()
    );
}

#[test]
fn should_refuse_multi_item_proof_and_verify_when_cap_is_one() {
    let f = Fixture::new();
    let st = batch(vec![f.item("mint", 1), f.item("doc", 2)]);
    let bytes = f.proof(&st);
    let version = PlatformVersion::latest();
    assert_eq!(version.system_limits.max_transitions_in_documents_batch, 1);
    refused(&f, &st, version);
    let mut disabled = f.version.clone();
    disabled
        .drive
        .methods
        .prove
        .prove_multi_item_batch_state_transition = None;
    refused(&f, &st, &disabled);
    let shipped = PlatformVersion::get(15).unwrap();
    assert!(f
        .drive
        .prove_state_transition(&st, None, shipped)
        .unwrap()
        .is_err());
    assert_eq!(
        Drive::verify_state_transition_proof_root_before_contract_build(
            &st, &bytes, shipped, shipped
        )
        .unwrap(),
        None
    );
    for (producer, caller) in [
        (version, &f.version),
        (shipped, &f.version),
        (&f.version, shipped),
    ] {
        assert!(
            Drive::verify_state_transition_was_executed_with_proof_for_query_version(
                &st,
                &BlockInfo::default(),
                &bytes,
                &|_| panic!("unexpected lookup"),
                producer,
                caller
            )
            .is_err()
        );
    }
    assert!(!Drive::state_transition_prior_state_is_readable(&st, &f.version).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&st, &f.version).unwrap());
}

#[test]
fn should_verify_single_item_proofs_exactly_as_unmodified_generation_2() {
    let f = Fixture::new();
    let item = f.item("mint", 1);
    let st = batch(vec![item]);
    let token = f.contract.token_id(0).unwrap();
    f.insert(
        token_balances_path_vec(token.to_buffer()),
        &[1; 32],
        Element::new_sum_item(91),
    );
    for producer in [
        PlatformVersion::get(15).unwrap(),
        PlatformVersion::latest(),
        &f.version,
    ] {
        let proof = f
            .drive
            .prove_state_transition(&st, None, producer)
            .unwrap()
            .into_data()
            .unwrap();
        let mut query = Drive::token_balance_for_identity_id_query(token.to_buffer(), [1; 32]);
        query.query.limit = None;
        let balance = Drive::identity_balance_query(&OWNER.to_buffer());
        let gv = &producer.drive.grove_version;
        let expected = PathQuery::merge(vec![&query, &balance], gv).unwrap();
        assert_eq!(
            proof,
            f.drive
                .grove
                .prove_query(&expected, None, gv)
                .unwrap()
                .unwrap()
        );
        let lookup = |_: &Identifier| Ok(Some(f.contract.clone()));
        let block = BlockInfo::default();
        let actual = Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            &st, &block, &proof, &lookup, producer, &f.version,
        )
        .unwrap();
        let original = Drive::verify_state_transition_was_executed_with_proof_v0(
            &st,
            &block,
            &proof,
            &lookup,
            true,
            Drive::proof_document_history_layout(producer).unwrap(),
            Drive::producer_registers_contracts_from_definitions(producer).unwrap(),
            true,
            &f.version,
        )
        .unwrap();
        assert_eq!(actual, original);
        assert_eq!(
            Drive::verify_state_transition_proof_root_before_contract_build(
                &st, &proof, producer, &f.version
            )
            .unwrap(),
            None
        );
    }
}
