use super::{Args, Group};
use document_base_transition::{v0::DocumentBaseTransitionV0 as DB0, DocumentBaseTransition as DB};
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::data_contract::{
    accessors::{v0::DataContractV0Getters, v1::DataContractV1Getters},
    conversion::json::DataContractJsonConversionMethodsV0,
};
use dpp::document::{Document, DocumentV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, SecurityLevel};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{
    batch_transition::{batched_transition::*, BatchTransition, BatchTransitionV1},
    StateTransition as ST,
};
use dpp::{
    block::block_info::BlockInfo, identifier::Identifier as Id, platform_value::Value,
    prelude::DataContract, version::PlatformVersion,
};
use drive::grovedb::Transaction as Tx;
use drive::util::{
    object_size_info::{DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo},
    storage_flags::StorageFlags,
};
use drive_abci::gate13_bench::{CheckTxInput, Time};
use drive_abci::platform_types::platform::Platform as Node;
use drive_abci::{
    platform_types::platform::PlatformRef,
    rpc::core::MockCoreRPCLike,
    test::helpers::setup::{TempPlatform, TestPlatformBuilder},
};
use rand::{rngs::StdRng, SeedableRng};
use serde_json::json;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap as Map;
use token_base_transition::{v0::TokenBaseTransitionV0 as TB0, TokenBaseTransition as TB};
use BatchedTransition as Bt;
use DocumentTransition as Dt;
use TokenTransition as Tt;
pub type Platform = TempPlatform<MockCoreRPCLike>;
fn pv() -> &'static PlatformVersion {
    PlatformVersion::latest()
}
pub fn block() -> BlockInfo {
    BlockInfo {
        height: 500,
        time_ms: 1700000000000,
        core_height: 1000,
        ..Default::default()
    }
}
pub fn root(p: &Platform, t: &Tx) -> [u8; 32] {
    p.drive
        .grove
        .root_hash(Some(t), &pv().drive.grove_version)
        .unwrap()
        .unwrap()
}
struct User {
    id: Id,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}
fn user(p: &Platform, seed: u64) -> User {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut signer = SimpleSigner::default();
    let (m, k) =
        IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(0, &mut rng, pv())
            .unwrap();
    signer.add_identity_public_key(m.clone(), k);
    let (key, k) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
        1,
        &mut rng,
        pv(),
    )
    .unwrap();
    signer.add_identity_public_key(key.clone(), k);
    let id = Id::random_with_rng(&mut rng);
    let i: Identity = IdentityV0 {
        id,
        public_keys: Map::from([(0, m), (1, key.clone())]),
        balance: 100_000_000_000_000,
        revision: 0,
    }
    .into();
    p.drive
        .add_new_identity(i, false, &BlockInfo::default(), true, None, pv())
        .unwrap();
    User { id, signer, key }
}
fn contract(p: &Platform, u: &User) -> DataContract {
    let mut c: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/supporting_files/contract/basic-token/basic-token.json"
    )))
    .unwrap();
    c["ownerId"] = json!(format!("{}", u.id));
    c["tokens"]["0"]["baseSupply"] = json!(1000000000);
    c["tokens"]["0"]["keepsHistory"] = json!({"$formatVersion":"0","keepsTransferHistory":false});
    for name in ["log", "tiny", "huge", "price", "hist", "uniqueDoc"] {
        let hist = matches!(name, "log" | "hist");
        let mut schema = json!({"type":"object","documentsMutable":true,"canBeDeleted":true,"documentsKeepHistory":hist,"properties":{"body":{"type":"array","byteArray":true,"minItems":1,"maxItems":65535,"position":0}},"required":["body"],"additionalProperties":false});
        if name == "tiny" {
            schema["properties"]["body"]["maxItems"] = json!(438);
        }
        if name == "uniqueDoc" {
            schema["properties"]["key"] = json!({"type":"integer","position":1});
            schema["required"] = json!(["body", "key"]);
            schema["indices"] =
                json!([{"name":"byKey","properties":[{"key":"asc"}],"unique":true}]);
        }
        if name == "price" {
            schema["tradeMode"] = json!(1);
            schema["transferable"] = json!(1);
        }
        if hist || matches!(name, "huge" | "price") {
            schema.as_object_mut().unwrap().remove("required");
            schema["properties"] = json!({});
            for i in 0..13 {
                schema["properties"][((b'a' + i) as char).to_string()] =
                    json!({"type":"array","byteArray":true,"maxItems":5120,"position":i});
            }
        }
        if hist {
            schema["canBeErased"] = json!(true);
        }
        c["documentSchemas"][name] = schema;
    }
    for n in [10] {
        let mut schema = json!({"type":"object","additionalProperties":false,"properties":{},"indices":[],"required":[]});
        for i in 0..n {
            let k = format!("k{i}");
            schema["properties"][&k] = json!({"type":"integer","position":i});
            schema["required"].as_array_mut().unwrap().push(json!(&k));
            schema["indices"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name":format!("by{i}"),"properties":[{(k):"asc"}],"unique":false}));
        }
        c["documentSchemas"][format!("ix{n}")] = schema;
    }
    let c = DataContract::from_json(c, true, pv()).unwrap();
    p.drive
        .apply_contract(
            &c,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv(),
        )
        .unwrap();
    c
}
fn entropy(seed: u64) -> [u8; 32] {
    *blake3::hash(&seed.to_le_bytes()).as_bytes()
}
fn blob(size: usize, v: u8) -> Map<String, Value> {
    let mut out = Map::new();
    let mut rem = size;
    for i in 0..13 {
        if rem == 0 {
            break;
        }
        let m = rem.min(5120);
        out.insert(((b'a' + i) as char).to_string(), Value::Bytes(vec![v; m]));
        rem -= m;
    }
    assert_eq!(rem, 0);
    out
}
fn item(
    u: &User,
    c: &DataContract,
    kind: &str,
    n: u64,
    seed: u64,
    size: usize,
    recipient: Id,
) -> Bt {
    let cid = c.id();
    if kind == "tok" {
        let base = TB::V0(TB0 {
            identity_contract_nonce: n,
            token_contract_position: 0,
            data_contract_id: cid,
            token_id: c.token_id(0).unwrap(),
            using_group_info: None,
        });
        return Bt::Token(Tt::Transfer(
            token_transfer_transition::TokenTransferTransition::V0(
                token_transfer_transition::v0::TokenTransferTransitionV0 {
                    base,
                    recipient_id: recipient,
                    amount: 1,
                    public_note: None,
                    private_encrypted_note: None,
                    shared_encrypted_note: None,
                },
            ),
        ));
    }
    let entropy = entropy(seed);
    let id = Document::generate_document_id(&cid, &u.id, kind, &entropy, n, pv()).unwrap();
    let base = DB::V0(DB0 {
        id,
        identity_contract_nonce: n,
        document_type_name: kind.into(),
        data_contract_id: cid,
    });
    if kind == "log" {
        return Bt::Document(Dt::Erase(
            document_erase_transition::DocumentEraseTransition::V0(
                document_erase_transition::v0::DocumentEraseTransitionV0 { base },
            ),
        ));
    }
    if kind == "price" {
        return Bt::Document(Dt::UpdatePrice(
            document_update_price_transition::DocumentUpdatePriceTransition::V0(
                document_update_price_transition::v0::DocumentUpdatePriceTransitionV0 {
                    base,
                    revision: 2,
                    price: 100000000,
                },
            ),
        ));
    }
    if kind == "hist" {
        return Bt::Document(Dt::Replace(
            document_replace_transition::DocumentReplaceTransition::V0(
                document_replace_transition::v0::DocumentReplaceTransitionV0 {
                    base,
                    revision: 2,
                    data: blob(64, 21),
                },
            ),
        ));
    }
    let data = if kind == "uniqueDoc" {
        Map::from([
            ("key".to_owned(), Value::I64(seed as i64)),
            ("body".to_owned(), Value::Bytes(vec![25; size])),
        ])
    } else if kind == "huge" {
        blob(size, 15)
    } else if let Some(s) = kind.strip_prefix("ix") {
        (0..s.parse::<usize>().unwrap())
            .map(|i| (format!("k{i}"), Value::I64((seed as i64) * 11 + i as i64)))
            .collect()
    } else {
        Map::from([("body".to_string(), Value::Bytes(vec![25; size]))])
    };
    Bt::Document(Dt::Create(
        document_create_transition::DocumentCreateTransition::V0(
            document_create_transition::v0::DocumentCreateTransitionV0 {
                base,
                entropy,
                data,
                prefunded_voting_balance: None,
            },
        ),
    ))
}
fn batch(u: &User, transitions: Vec<Bt>) -> ST {
    ST::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: u.id,
        transitions,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: vec![1; 65].into(),
    }))
}
fn history(p: &Platform, u: &User, c: &DataContract, n: u64, seed: u64, name: &str) {
    let size = 65000;
    let erase = name == "log";
    let dt = c.document_type_for_name(name).unwrap();
    let doc_id =
        Document::generate_document_id(&c.id(), &u.id, name, &entropy(seed), n, pv()).unwrap();
    let t = p.drive.grove.start_transaction();
    for rev in 1..=if erase { 100 } else { 1 } {
        let obj = Document::V0(DocumentV0 {
            id: doc_id,
            owner_id: u.id,
            properties: blob(size, rev as u8),
            revision: Some(rev),
            ..Default::default()
        });
        p.drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentInfo::DocumentRefInfo((
                            &obj,
                            StorageFlags::optional_default_as_cow(),
                        )),
                        owner_id: None,
                    },
                    contract: c,
                    document_type: dt,
                },
                rev > 1,
                BlockInfo::default_with_time(1000 + rev),
                true,
                Some(&t),
                pv(),
            )
            .unwrap();
    }
    if erase {
        let ops = p
            .drive
            .delete_document_for_contract_operations(
                doc_id,
                c,
                dt,
                &BlockInfo::default_with_time(2000),
                Some(u.id),
                None,
                &mut None,
                Some(&t),
                pv(),
            )
            .unwrap();
        p.drive
            .apply_batch_low_level_drive_operations(None, Some(&t), ops, &mut vec![], &pv().drive)
            .unwrap();
    }
    p.drive.grove.commit_transaction(t).unwrap().unwrap();
}

async fn sign(u: &User, items: Vec<Bt>, split: bool) -> RawStateTransition {
    let mut t = batch(u, items);
    // The external signer fixes the error type of its security-level callback.
    #[allow(clippy::result_large_err)]
    let level = Some(|_: Id, _: String| Ok(SecurityLevel::CRITICAL));
    if split {
        t.sign_external_split(&u.key, &u.signer, level, Default::default(), pv())
            .await
            .unwrap();
        RawStateTransition::split(&t, Some(u.key.key_type()), pv()).unwrap()
    } else {
        t.sign_external(&u.key, &u.signer, level).await.unwrap();
        RawStateTransition {
            transaction: t.serialize_to_bytes().unwrap(),
            witness: Some(vec![]),
        }
    }
}

pub fn admit(p: &Platform, raw: &RawStateTransition, v: &PlatformVersion) -> [(Time, u64, u64); 2] {
    let state = p.state.load();
    let reference = PlatformRef {
        drive: &p.drive,
        state: &state,
        config: &p.config,
        core_rpc: &p.core_rpc,
    };
    [0i32, 1i32].map(|level| {
        let now = Time::now();
        let result = p
            .check_tx(
                CheckTxInput::Pair(raw),
                level.try_into().unwrap(),
                &reference,
                v,
            )
            .unwrap();
        let elapsed = Time::now() - now;
        assert!(result.is_valid(), "{level:?} {:?}", result.errors);
        let data = result.into_data().unwrap();
        (
            elapsed,
            data.gas_wanted,
            data.fee_result
                .map_or(0, |f| f.checked_total_fee().unwrap()),
        )
    })
}

async fn group(p: &Platform, u: &User, items: Vec<Bt>, args: &Args, v: &PlatformVersion) -> Group {
    let raw = sign(u, items, args.split).await;
    assert!(raw.transaction.len() <= 65535);
    let checks = admit(p, &raw, v);
    Group {
        owner: u.id,
        raw,
        checks,
    }
}

pub struct Fixture {
    pub p: Platform,
    pub contract: Id,
    pub filler: Vec<Group>,
    pub suffix: Vec<Group>,
    pub prior: Vec<Group>,
    pub success: Group,
    pub failures: Vec<Group>,
}

impl Fixture {
    pub async fn new(a: &Args, v: &PlatformVersion) -> Self {
        let mut p = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        assert_ne!(block().height, p.config.abci.genesis_height);
        assert_eq!(p.config.abci.proposer_batch_rewind_limit, 8);
        p.config.abci.proposer_batch_rewind_limit = a.c as u16;
        p.config.testing_configs.store_platform_state = true;
        p.config.testing_configs.block_commit_signature_verification = false;
        let mut state = p.state.load().as_ref().clone();
        state.last_committed_block_info = Some(
            ExtendedBlockInfoV0 {
                basic_info: BlockInfo {
                    height: block().height - 1,
                    ..block()
                },
                app_hash: [0; 32],
                quorum_hash: [0; 32],
                block_id_hash: [0; 32],
                proposer_pro_tx_hash: [0; 32],
                signature: [0; 96],
                round: 0,
            }
            .into(),
        );
        p.state.store(state.into());
        let issuer = user(&p, 100);
        let c = contract(&p, &issuer);
        let rcpt = user(&p, 101).id;
        let mut failures = vec![];
        let mut success = None;
        let kind = match a.workload.as_str() {
            "tiny" => "uniqueDoc",
            "price_upd" => "price",
            "tok" => "tok",
            "hist" => "hist",
            _ => panic!("unknown workload"),
        };
        for i in 0..=if a.fail.is_some() {
            a.c.max(a.r + 1)
        } else {
            0
        } {
            let u = user(&p, 1000 + i as u64);
            assert!(!p
                .drive
                .merge_identity_contract_nonce(
                    u.id.to_buffer(),
                    c.id().to_buffer(),
                    1,
                    &block(),
                    true,
                    None,
                    &mut vec![],
                    v
                )
                .unwrap()
                .is_error());
            if kind == "tok" {
                p.drive
                    .token_mint(
                        c.token_id(0).unwrap().to_buffer(),
                        u.id.to_buffer(),
                        100000,
                        false,
                        false,
                        &block(),
                        true,
                        None,
                        v,
                    )
                    .unwrap();
            }
            let mut items = vec![];
            let seed = 100_000 + i as u64 * 100;
            for j in 0..a.n {
                let nonce = 2 + j as u64;
                if matches!(kind, "hist" | "price") {
                    history(&p, &u, &c, nonce, seed + j as u64, kind);
                }
                let collision = i > 0 && a.fail == Some(j) && matches!(kind, "price" | "hist");
                let mut next = item(
                    &u,
                    &c,
                    if collision { "uniqueDoc" } else { kind },
                    nonce,
                    seed + j as u64,
                    435,
                    rcpt,
                );
                if i > 0 {
                    let fail = a.fail.unwrap();
                    match &mut next {
                        Bt::Token(Tt::Transfer(
                            token_transfer_transition::TokenTransferTransition::V0(t),
                        )) => {
                            if j == fail {
                                t.amount = if fail == 0 { 100001 } else { 50000 };
                            } else if j == 0 {
                                t.amount = 50002 - fail as u64;
                            }
                        }
                        Bt::Document(Dt::Create(
                            document_create_transition::DocumentCreateTransition::V0(t),
                        )) if j == fail => {
                            // A committed conflict at zero or the first item's unique key later.
                            if j == 0 || collision {
                                let obj = Document::V0(DocumentV0 {
                                    id: entropy(seed).into(),
                                    owner_id: u.id,
                                    properties: t.data.clone(),
                                    revision: Some(1),
                                    ..Default::default()
                                });
                                p.drive
                                    .add_document_for_contract(
                                        DocumentAndContractInfo {
                                            owned_document_info: OwnedDocumentInfo {
                                                document_info: DocumentInfo::DocumentRefInfo((
                                                    &obj,
                                                    StorageFlags::optional_default_as_cow(),
                                                )),
                                                owner_id: None,
                                            },
                                            contract: &c,
                                            document_type: c
                                                .document_type_for_name("uniqueDoc")
                                                .unwrap(),
                                        },
                                        false,
                                        BlockInfo::default_with_time(20),
                                        true,
                                        None,
                                        v,
                                    )
                                    .unwrap();
                            }
                            if !collision {
                                t.data.insert("key".into(), Value::I64(seed as i64));
                            }
                        }
                        _ => {}
                    }
                }
                items.push(next);
            }
            let g = group(&p, &u, items, a, v).await;
            if i == 0 {
                success = Some(g);
            } else {
                failures.push(g);
            }
        }
        let success = success.unwrap();
        let mut suffix = vec![];
        let mut prior = vec![];
        for i in 0..a.prior {
            let u = user(&p, 2000 + i as u64);
            let items = (1..=2)
                .map(|j| item(&u, &c, "tiny", j, 20000 + i as u64 * 10 + j, 435, rcpt))
                .collect();
            prior.push(group(&p, &u, items, a, v).await);
        }
        for i in 0..5 {
            let u = user(&p, 3000 + i);
            for j in 1..=20 {
                suffix.push(
                    group(
                        &p,
                        &u,
                        vec![item(&u, &c, "tiny", j, 30000 + i * 20 + j, 435, rcpt)],
                        a,
                        v,
                    )
                    .await,
                );
            }
        }
        let (name, width) = match a.f {
            1 => ("tiny", 1),
            2 | 3 => ("ix10", 1),
            4 => ("huge", 1),
            5 => ("ix10", 10),
            6 => ("log", 1),
            _ => panic!("unknown filler"),
        };
        let mut filler = vec![];
        let mut size = super::Cost::default();
        let mut users = vec![];
        for i in 0..10000usize {
            let start = i * width;
            if start % 20 == 0 {
                users.push(user(&p, 4000 + users.len() as u64));
            }
            let u = users.last().unwrap();
            let mut items = vec![];
            for j in 0..width {
                let x = (start + j) as u64;
                let nonce = x % 20 + 1;
                let seed = 1_000_000 + x;
                if a.f == 6 {
                    history(&p, u, &c, nonce, seed, name);
                }
                let make = |len| item(u, &c, name, nonce, seed, len, rcpt);
                if a.f == 4 {
                    let trial = sign(u, vec![make(64000)], a.split).await;
                    items.push(make(
                        64000 + 65535
                            - trial.transaction.len()
                            - trial.witness.as_ref().unwrap().len(),
                    ));
                } else {
                    items.push(make(435));
                }
            }
            let g = group(&p, u, items, a, v).await;
            if a.f == 4 {
                assert_eq!(
                    g.raw.transaction.len() + g.raw.witness.as_ref().unwrap().len(),
                    65535
                );
            }
            size.add(&g);
            filler.push(g);
            if size.exceeded(a).is_some() {
                break;
            }
        }
        p.drive.cache.data_contracts.merge_and_clear_block_cache();
        p.store_platform_state(&p.state.load(), None, v).unwrap();
        let p = checkpoint(&p);
        let mut success = success;
        // Admission must reflect the completed database, including final tree heights.
        for g in filler
            .iter_mut()
            .chain(&mut suffix)
            .chain(&mut prior)
            .chain(&mut failures)
            .chain(std::iter::once(&mut success))
        {
            g.checks = admit(&p, &g.raw, v);
        }
        Self {
            p,
            contract: c.id(),
            filler,
            suffix,
            prior,
            success,
            failures,
        }
    }
}

pub fn checkpoint(p: &Platform) -> Platform {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("db");
    p.drive.grove.create_checkpoint(&path).unwrap();
    let mut config = p.config.clone();
    config.db_path = path.clone();
    let platform = Node::<MockCoreRPCLike>::open(path, Some(config), Some(16)).unwrap();
    assert_eq!(
        root(p, &p.drive.grove.start_transaction()),
        root_node(&platform)
    );
    TempPlatform { platform, tempdir }
}

fn root_node(p: &Node<MockCoreRPCLike>) -> [u8; 32] {
    p.drive
        .grove
        .root_hash(None, &pv().drive.grove_version)
        .value
        .unwrap()
}
