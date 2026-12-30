use super::*;
use crate::drive::balances::balance_path_vec;
use crate::drive::document::index_only_row_commitment;
use crate::drive::tokens::paths::{token_balances_path_vec, token_identity_infos_path_vec};
use crate::drive::votes::paths::vote_contested_resource_contract_documents_storage_path_vec;
use crate::util::common::batch_proof::batch_item_query;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use document_base_transition::{
    v0::DocumentBaseTransitionV0, v1::DocumentBaseTransitionV1, DocumentBaseTransition,
};
use document_create_transition::v0::DocumentCreateTransitionV0;
use document_erase_transition::v0::DocumentEraseTransitionV0;
use document_index_only_delete_transition::v0::DocumentIndexOnlyDeleteTransitionV0;
use dpp::data_contract::accessors::{v0::DataContractV0Getters, v1::DataContractV1Getters};
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::group::{v0::GroupV0, Group};
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::{Document, DocumentV0Getters};
use dpp::group::GroupStateTransitionInfo;
use dpp::group::{
    action_event::GroupActionEvent,
    group_action::{v0::GroupActionV0, GroupAction},
    group_action_status::GroupActionStatus,
};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::serialization::{PlatformSerializable, PlatformSerializableWithPlatformVersion};
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::*;
use dpp::state_transition::batch_transition::document_create_transition::DocumentFromCreateTransition;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use dpp::state_transition::proof_result::{
    BatchItemKind, EntryState, StateEntry, StateKey, StateTransitionProofGuarantee,
    StateTransitionProofResult, StateValue, VerifiedBatchFinalState,
};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::info::IdentityTokenInfo;
use dpp::tokens::token_event::TokenEvent;
use dpp::tokens::token_payment_info::{
    v1::{TokenPaymentInfoV1, TokenShieldedPayment},
    TokenPaymentInfo,
};
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use grovedb::{Element, PathQuery};
use serde_json::json;
use share_base_transition::{v0::ShareBaseTransitionV0, ShareBaseTransition};
use share_purchase_transition::{SharePurchaseTransition, SharePurchaseTransitionV0};
use share_transition::ShareTransition;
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

pub(in crate::verify::state_transition) const OWNER: Identifier = Identifier::new([37; 32]);
pub(in crate::verify::state_transition) const SHAPES: [&str; 17] = [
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

pub(in crate::verify::state_transition) struct Fixture {
    pub(in crate::verify::state_transition) drive: Drive,
    pub(in crate::verify::state_transition) contract: Arc<DataContract>,
    pub(in crate::verify::state_transition) version: PlatformVersion,
}

pub(in crate::verify::state_transition) fn batch(transitions: Vec<Item>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions,
        ..Default::default()
    }))
}

impl Fixture {
    pub(in crate::verify::state_transition) fn new() -> Self {
        let version = PlatformVersion::latest().clone();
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

    pub(in crate::verify::state_transition) fn insert(
        &self,
        path: Vec<Vec<u8>>,
        key: &[u8],
        element: Element,
    ) {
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

    pub(in crate::verify::state_transition) fn store_document(&self, doc: &Document, name: &str) {
        self.drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((doc, None)),
                        owner_id: None,
                    },
                    contract: &self.contract,
                    document_type: self.contract.document_type_for_name(name).unwrap(),
                },
                false,
                BlockInfo::default(),
                true,
                None,
                &self.version,
            )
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

    pub(in crate::verify::state_transition) fn item(&self, shape: &str, n: u8) -> Item {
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

    pub(in crate::verify::state_transition) fn proof(&self, st: &StateTransition) -> Vec<u8> {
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
        assert!(result.batch_entries.is_empty());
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
            assert_eq!(verified.entries.len(), direct.len());
            for (entry, (_, _, value)) in verified.entries.iter().zip(direct) {
                assert!(!matches!(entry.key, StateKey::Other { .. }));
                assert_eq!(entry.state == EntryState::Absent, value.is_none());
                // Compare decoded values with the bytes or sum read directly from GroveDB.
                if let (EntryState::Value(decoded), Some(element)) = (&entry.state, value) {
                    let bytes = match decoded {
                        StateValue::TokenInfo(info) => info.serialize_to_bytes().unwrap(),
                        StateValue::TokenPricingSchedule(price) => price
                            .serialize_to_bytes_with_platform_version(&self.version)
                            .unwrap(),
                        StateValue::RawBytes(raw) => raw.clone(),
                        StateValue::TokenAmount(amount) => {
                            assert_eq!(
                                element.as_sum_item_value().unwrap(),
                                i64::try_from(*amount).unwrap()
                            );
                            continue;
                        }
                        StateValue::Document(doc) => {
                            let history;
                            let (contract, name) = match &entry.key {
                                StateKey::Document { document_type, .. } => {
                                    (&*self.contract, document_type)
                                }
                                StateKey::TokenHistoryDocument { document_type, .. } => {
                                    history = load_system_data_contract(
                                        SystemDataContract::TokenHistory,
                                        &self.version,
                                    )
                                    .unwrap();
                                    (&history, document_type)
                                }
                                _ => panic!("unexpected document key"),
                            };
                            doc.serialize(
                                contract.document_type_for_name(name).unwrap(),
                                contract,
                                &self.version,
                            )
                            .unwrap()
                        }
                        StateValue::GroupSignerPower { member_power, .. } => {
                            assert_eq!(
                                element.as_sum_item_value().unwrap(),
                                i64::from(*member_power)
                            );
                            continue;
                        }
                        _ => panic!("unexpected entry value {decoded:?}"),
                    };
                    assert_eq!(element.as_item_bytes().unwrap(), bytes.as_slice());
                }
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
        .all(|item| item.entries == same.items[0].entries));
    let max = widest(&f, 16);
    assert!(batch(max.clone()).serialize_to_bytes().unwrap().len() <= 65535);
    let wide = f.snapshot(max);
    assert_eq!(
        wide.items.iter().map(|i| i.entries.len()).sum::<usize>(),
        45
    );
    let frozen = f.snapshot(vec![f.item("freeze", 1), f.item("unfreeze", 1)]);
    assert_eq!(frozen.items[0].entries, frozen.items[1].entries);
    let token_id = f.contract.token_id(0).unwrap();
    f.insert(
        token_balances_path_vec(token_id.to_buffer()),
        OWNER.as_bytes(),
        Element::new_sum_item(17),
    );
    let transfers = f.snapshot(vec![f.item("transfer", 1), f.item("transfer", 2)]);
    for transfer in transfers.items {
        assert!(transfer.entries.contains(&StateEntry {
            key: StateKey::TokenBalance {
                token_id,
                identity_id: OWNER
            },
            state: EntryState::Value(StateValue::TokenAmount(17)),
        }));
    }
}

#[test]
fn should_decode_populated_token_and_history_entries() {
    let f = Fixture::new();
    let v = &f.version;
    let token = f.contract.token_id(0).unwrap();
    let id = token.to_buffer();
    let block = BlockInfo::default();
    let frozen = IdentityTokenInfo::new(true, v).unwrap();
    f.insert(
        token_identity_infos_path_vec(id),
        &[1; 32],
        Element::new_item(frozen.serialize_to_bytes().unwrap()),
    );
    let price = TokenPricingSchedule::SinglePrice(900);
    f.drive
        .token_set_direct_purchase_price(id, Some(price.clone()), &block, true, None, v)
        .unwrap();
    let history = load_system_data_contract(SystemDataContract::TokenHistory, v).unwrap();
    f.drive
        .insert_contract(&history, block, true, None, v)
        .unwrap();
    let event = TokenEvent::DestroyFrozenFunds(Identifier::new([3; 32]), 72, None);
    let ops = f
        .drive
        .add_token_transaction_history_operations(
            token, OWNER, 3, event, &block, &mut None, None, v,
        )
        .unwrap();
    let pool = f
        .drive
        .create_token_shielded_pool_trees_operations(id, true, &mut None, None, v)
        .unwrap();
    for operations in [
        ops,
        pool,
        Drive::update_token_pool_total_balance_op(id, 27, v).unwrap(),
        Drive::insert_token_pool_nullifiers(id, &[[1; 32]], v).unwrap(),
    ] {
        f.drive
            .apply_batch_low_level_drive_operations(None, None, operations, &mut vec![], &v.drive)
            .unwrap();
    }

    let log = f.item("log", 4);
    let Item::Document(Doc::Create(ref create)) = log else {
        unreachable!()
    };
    let doc = Document::try_from_create_transition(
        create,
        OWNER,
        &block,
        &f.contract,
        &f.contract.document_type_for_name("log").unwrap(),
        v,
    )
    .unwrap();
    f.store_document(&doc, "log");
    let result = f.snapshot(vec![
        f.item("freeze", 1),
        f.item("price", 2),
        f.item("history", 3),
        log,
        f.item("mintPool", 5),
    ]);
    let values: Vec<_> = result
        .items
        .into_iter()
        .map(|mut item| item.entries.remove(0).state)
        .collect();
    assert_eq!(values[0], EntryState::Value(StateValue::TokenInfo(frozen)));
    assert_eq!(
        values[1],
        EntryState::Value(StateValue::TokenPricingSchedule(price))
    );
    assert!(matches!(
        values[2],
        EntryState::Value(StateValue::Document(_))
    ));
    assert_eq!(
        values[3],
        EntryState::Value(StateValue::Document(Box::new(doc)))
    );
    assert_eq!(values[4], EntryState::Value(StateValue::TokenAmount(27)));

    // The nullifier query requires its own bundle.
    let burn = f.snapshot(vec![f.item("burnPool", 6), f.item("doc", 7)]);
    assert_eq!(
        burn.items[0].entries[0].state,
        EntryState::Value(StateValue::RawBytes(vec![]))
    );
    assert_eq!(burn.items[0].entries[1].state, EntryState::Absent);
}

#[test]
fn should_distinguish_a_resolved_contest_from_the_winners_ordinary_location() {
    let f = Fixture::new();
    let ty = f.contract.document_type_for_name("doc").unwrap();
    let contest = f.item("contest", 1);
    let Item::Document(Doc::Create(ref create)) = contest else {
        unreachable!()
    };
    let winner = Document::try_from_create_transition(
        create,
        OWNER,
        &BlockInfo::default(),
        &f.contract,
        &ty,
        &f.version,
    )
    .unwrap();
    let path = vote_contested_resource_contract_documents_storage_path_vec(
        f.contract.id().as_bytes(),
        "doc",
    );
    let grove = &f.version.drive.grove_version;
    for (i, key) in path.iter().enumerate().skip(3) {
        f.drive
            .grove
            .insert_if_not_exists(&path[..i], key, Element::empty_tree(), None, grove)
            .unwrap()
            .unwrap();
    }
    f.insert(
        path.clone(),
        winner.id().as_bytes(),
        Element::new_item(winner.serialize(ty, &f.contract, &f.version).unwrap()),
    );
    let items = vec![contest, f.item("doc", 1)];
    let pending = f.snapshot(items.clone());
    let expected = EntryState::Value(StateValue::Document(Box::new(winner.clone())));
    assert_eq!(pending.items[0].entries[0].state, expected);
    assert_eq!(pending.items[1].entries[0].state, EntryState::Absent);

    // Model the two writes made at resolution. The create still names the contest.
    f.drive
        .grove
        .delete(path.as_slice(), winner.id().as_bytes(), None, None, grove)
        .unwrap()
        .unwrap();
    f.store_document(&winner, "doc");
    let resolved = f.snapshot(items);
    let contender = &resolved.items[0].entries[0];
    let ordinary = &resolved.items[1].entries[0];
    assert_eq!(contender.state, EntryState::Absent);
    assert_eq!(ordinary.state, expected);
    assert!(matches!(
        contender.key,
        StateKey::Document {
            contested: true,
            ..
        }
    ));
    assert!(matches!(
        ordinary.key,
        StateKey::Document {
            contested: false,
            ..
        }
    ));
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
    f.store_document(&doc, "like");
    let items = vec![delete, create];
    let present = f.snapshot(items.clone());
    assert_eq!(
        present.items[0].entries[0].key,
        present.items[1].entries[0].key
    );
    for (item, matches_item) in present.items.iter().zip([false, true]) {
        assert_eq!(
            item.entries[0].state,
            EntryState::Commitment {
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
        .all(|i| i.entries[0].state == EntryState::Absent));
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
        let signer = |entry: &&StateEntry| matches!(entry.key, StateKey::GroupActionSigner { .. });
        let proved: Vec<_> = result.items[0].entries.iter().filter(signer).collect();
        assert_eq!(proved.len(), 2);
        let member = proved.iter().find(|entry| {
            matches!(entry.key, StateKey::GroupActionSigner { status: branch, .. } if branch == status)
        }).unwrap();
        assert_eq!(
            member.state,
            EntryState::Value(StateValue::GroupSignerPower {
                member_power: 3,
                total_power: Some(if n == 2 { 8 } else { 3 })
            })
        );
        assert!(proved.iter().any(|entry| entry.state == EntryState::Absent));
        assert!(result.items[1]
            .entries
            .iter()
            .filter(signer)
            .all(|entry| entry.state == EntryState::Absent));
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
            item.entries,
            vec![StateEntry {
                key: StateKey::TokenBalance {
                    token_id: token,
                    identity_id: recipient
                },
                state: EntryState::Value(StateValue::TokenAmount(91))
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
fn should_bound_shielded_document_payments_before_looking_up_contracts() {
    let f = Fixture::new();
    let paid = |n: u8, count: usize| {
        let Item::Document(Doc::Create(DocumentCreateTransition::V0(mut create))) =
            f.item("doc", n)
        else {
            unreachable!()
        };
        create.base = DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            id: Identifier::new([n; 32]),
            document_type_name: "doc".into(),
            data_contract_id: f.contract.id(),
            identity_contract_nonce: n.into(),
            token_payment_info: Some(TokenPaymentInfo::V1(TokenPaymentInfoV1 {
                shielded_payment: Box::new(TokenShieldedPayment {
                    actions: vec![action(n); count],
                    ..Default::default()
                }),
                ..Default::default()
            })),
        });
        Item::Document(Doc::Create(DocumentCreateTransition::V0(create)))
    };
    let max = usize::from(f.version.system_limits.max_shielded_transition_actions);
    let plain = f.item("doc", 2);
    let valid = batch(vec![paid(1, max), plain.clone()]);
    let proof = f.proof(&valid);
    for items in [
        vec![paid(1, 1), paid(2, 1)],
        vec![f.item("burnPool", 1), paid(2, 1)],
        vec![paid(1, 0), plain.clone()],
        vec![paid(1, max + 1), plain],
    ] {
        let st = batch(items);
        refused(&f, &st, &f.version);
        assert!(
            Drive::verify_state_transition_proof_root_before_contract_build(
                &st, &proof, &f.version, &f.version
            )
            .is_err()
        );
        assert!(Drive::verify_state_transition_was_executed_with_proof(
            &st,
            &BlockInfo::default(),
            &proof,
            &|_| panic!("unexpected lookup"),
            &f.version
        )
        .is_err());
    }
    // A document payment selects the document alone, regardless of its actions.
    let mut narrow = f.version.clone();
    narrow.system_limits.max_batch_proof_keys = 3;
    assert!(f
        .drive
        .prove_state_transition(&valid, None, &narrow)
        .unwrap()
        .is_valid());
}

#[test]
fn should_reject_an_unknown_outer_prover_for_both_merged_checks() {
    let f = Fixture::new();
    let st = batch(vec![f.item("mint", 1), f.item("doc", 2)]);
    let proof = f.proof(&st);
    let mut producer = f.version.clone();
    producer.drive.methods.prove.prove_state_transition = 255;
    let root = Drive::verify_state_transition_proof_root_before_contract_build(
        &st, &proof, &producer, &f.version,
    );
    let full = Drive::verify_state_transition_was_executed_with_proof_for_query_version(
        &st,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(Some(f.contract.clone())),
        &producer,
        &f.version,
    );
    for err in [root.unwrap_err(), full.unwrap_err()] {
        assert!(
            matches!(err, Error::Drive(DriveError::UnknownVersionMismatch { method, received: 255, .. }) if method == "prove_state_transition")
        );
    }
}

#[test]
fn should_verify_merged_proofs_by_the_callers_grove_rules() {
    let f = Fixture::new();
    let st = batch(vec![f.item("mint", 1), f.item("doc", 2)]);
    let proof = f.proof(&st);
    let mut other = f.version.clone();
    let rules = &mut other.drive.grove_version.grovedb_versions.operations.proof;
    rules.verify_query_with_absence_proof = 255;
    rules.verify_subset_query_with_absence_proof = 255;
    assert!(
        Drive::verify_state_transition_proof_root_before_contract_build(
            &st, &proof, &f.version, &other
        )
        .is_err()
    );
    let verify = |producer: &PlatformVersion, caller: &PlatformVersion| {
        Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            &st,
            &BlockInfo::default(),
            &proof,
            &|_| Ok(Some(f.contract.clone())),
            producer,
            caller,
        )
    };
    assert!(verify(&f.version, &other).is_err());
    let (root, _) = verify(&other, &f.version).unwrap();
    assert_eq!(
        Drive::verify_state_transition_proof_root_before_contract_build(
            &st, &proof, &other, &f.version
        )
        .unwrap(),
        Some(root)
    );
}

/// A purchase of one of the contract's fee shares from `seller`
fn purchase(f: &Fixture, seller: u8, n: u8) -> Item {
    Item::Share(ShareTransition::Purchase(SharePurchaseTransition::V0(
        SharePurchaseTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: n.into(),
                data_contract_id: f.contract.id(),
            }),
            seller_id: Identifier::new([seller; 32]),
            shares: 1,
            total_agreed_price: 1,
        },
    )))
}

/// The most keys a batch names are the 16 nullifiers and two signer branches of a grouped
/// burn from the pool, the four keys of each of nine purchases beside the signer's balance,
/// and that balance: 55, the limit. Such a batch is proved and verified at the limit and at
/// nothing below it, and so are ten purchases, from ten sellers or from one.
#[test]
fn should_prove_as_many_purchases_as_a_batch_may_carry() {
    let f = Fixture::new();
    let mut widest = widest(&f, 16);
    widest.truncate(1);
    widest.extend((2..=10).map(|n| purchase(&f, 100 + n, n)));
    for (items, keys) in [
        (widest, 55),
        ((1..=10).map(|n| purchase(&f, 100 + n, n)).collect(), 41),
        (vec![purchase(&f, 101, 1); 10], 41),
    ] {
        let st = batch(items);
        let mut limits = f.version.clone();
        limits.system_limits.max_batch_proof_keys = keys;
        let proof = f
            .drive
            .prove_state_transition(&st, None, &limits)
            .unwrap()
            .into_data()
            .unwrap();
        assert_eq!(proof, f.proof(&st));
        f.verify(&st, &proof).unwrap();
        limits.system_limits.max_batch_proof_keys = keys - 1;
        refused(&f, &st, &limits);
    }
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
    // A group on a transfer adds a key to what a grouped mint names: one past a limit of 46.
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
    let mut limits = f.version.clone();
    limits.system_limits.max_batch_proof_keys = 46;
    refused(&f, &batch(excess), &limits);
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
    let mut capped = f.version.clone();
    capped.system_limits.max_transitions_in_documents_batch = 1;
    let version = &capped;
    refused(&f, &st, version);
    let mut disabled = f.version.clone();
    disabled.drive.methods.prove.prove_batch_state_transition = None;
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
    // With a cap of one no node proves the batch, before its block or after, so the prover
    // declares no fixed keys for it. Where the cap admits it, both sides are proved
    assert!(!Drive::state_transition_proof_has_fixed_keys(&st, version).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&st, &disabled).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&st, shipped).unwrap());
    assert!(!Drive::state_transition_prior_state_is_readable(&st, shipped).unwrap());
    assert!(Drive::state_transition_prior_state_is_readable(&st, &f.version).unwrap());
    assert!(Drive::state_transition_proof_has_fixed_keys(&st, &f.version).unwrap());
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
            Drive::proof_names_identity_keys(producer).unwrap(),
            Drive::proof_of_owner_pot_claim_covers_fee_shares(producer).unwrap(),
            Drive::proof_document_history_layout(producer).unwrap(),
            Drive::producer_registers_contracts_from_definitions(producer).unwrap(),
            true,
            written_document_as_stored,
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
