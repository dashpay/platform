// Experiment 1, extended with a second engine and an explicit successful close.
// Run against the pinned GroveDB checkout through the local Cargo patch.
use document_base_transition::{v0::DocumentBaseTransitionV0 as DB0, DocumentBaseTransition as DB};
use dpp::data_contract::{
    accessors::{v0::DataContractV0Getters, v1::DataContractV1Getters},
    conversion::json::DataContractJsonConversionMethodsV0,
};
use dpp::document::{Document, DocumentV0};
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, SecurityLevel};
use dpp::serialization::PlatformSerializable;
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
use drive_abci::{
    platform_types::platform::PlatformRef,
    rpc::core::MockCoreRPCLike,
    test::helpers::setup::{TempPlatform, TestPlatformBuilder},
};
use rand::{rngs::StdRng, SeedableRng};
use serde_json::json;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap as Map;
use std::time::Instant;
use token_base_transition::{v0::TokenBaseTransitionV0 as TB0, TokenBaseTransition as TB};
use BatchedTransition as Bt;
use DocumentTransition as Dt;
use TokenTransition as Tt;
type Platform = TempPlatform<MockCoreRPCLike>;
fn pv() -> &'static PlatformVersion {
    PlatformVersion::latest()
}
fn block() -> BlockInfo {
    BlockInfo {
        height: 500,
        time_ms: 1700000000000,
        core_height: 1000,
        ..Default::default()
    }
}
fn root(p: &Platform, t: &Tx) -> [u8; 32] {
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
    for name in ["doc", "log", "tiny", "huge"] {
        let hist = name == "log";
        let mut schema = json!({"type":"object","documentsMutable":true,"canBeDeleted":true,"documentsKeepHistory":hist,"properties":{"body":{"type":"array","byteArray":true,"minItems":1,"maxItems":65535,"position":0}},"required":["body"],"additionalProperties":false});
        if name == "tiny" {
            schema["properties"]["body"]["maxItems"] = json!(438);
        }
        if hist || name == "huge" {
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
    for n in [1, 4, 8, 10] {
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
    let data = if kind == "huge" {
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
async fn raw(u: &User, items: Vec<Bt>) -> Vec<u8> {
    let mut t = batch(u, items);
    t.sign_external(
        &u.key,
        &u.signer,
        Some(|_: Id, _: String| Ok(SecurityLevel::CRITICAL)),
    )
    .await
    .unwrap();
    let v = t.serialize_to_bytes().unwrap();
    assert!(v.len() <= 65535);
    v
}
fn check(p: &Platform, bytes: &[u8]) -> (u64, u64, u64) {
    let state = p.state.load();
    let r = PlatformRef {
        drive: &p.drive,
        state: &state,
        core_rpc: &p.core_rpc,
        config: &p.config,
    };
    let result = p
        .check_tx(bytes, 0i32.try_into().unwrap(), &r, pv())
        .unwrap();
    assert!(result.is_valid(), "{:?}", result.errors);
    let v = result.into_data().unwrap();
    let f = v.fee_result.unwrap();
    (v.gas_wanted, f.processing_fee, f.storage_fee)
}
fn exec(p: &Platform, t: &Tx, v: &[Vec<u8>], prop: bool) -> (u64, u64) {
    let state = p.state.load();
    let r = p
        .process_raw_state_transitions(v, &state, &block(), t, pv(), prop, None)
        .unwrap();
    assert_eq!(r.valid_count(),v.len(),"{:?}",r.execution_results().iter().find(|a|!matches!(a,drive_abci::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::SuccessfulExecution{..})));
    let fees = r.aggregated_fees();
    (fees.processing_fee, fees.storage_fee)
}
fn history(p: &Platform, u: &User, c: &DataContract, n: u64, seed: u64, size: usize) {
    let name = "log";
    let dt = c.document_type_for_name(name).unwrap();
    let doc_id =
        Document::generate_document_id(&c.id(), &u.id, name, &entropy(seed), n, pv()).unwrap();
    let t = p.drive.grove.start_transaction();
    for rev in 1..=100 {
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
    p.drive.grove.commit_transaction(t).unwrap().unwrap();
}
const BLOCK: usize = 2_097_152 - 11 - 726 - 132 - 260;
const GAS: u64 = 57_631_392_000;
const BIG: usize = 65246;
const HIST: usize = 65247;
#[derive(Default, Clone, Copy, Debug, serde::Serialize)]
struct Cost {
    bytes: usize,
    gas: u64,
    items: usize,
    wire: usize,
}
impl Cost {
    fn plus(self, o: Self) -> Self {
        Self {
            bytes: self.bytes + o.bytes,
            gas: self.gas + o.gas,
            items: self.items + o.items,
            wire: self.wire + o.wire,
        }
    }
    fn fits(self) -> bool {
        self.bytes <= BLOCK && self.gas <= GAS
    }
}
struct Group {
    raw: Vec<Vec<u8>>,
    cost: Cost,
    id: Id,
}
async fn group(p: &Platform, u: &User, its: Vec<Bt>) -> Group {
    let bytes = raw(u, its.clone()).await.len();
    let mut data = vec![];
    let mut gas = 0;
    for i in its {
        let v = raw(u, vec![i]).await;
        gas += check(p, &v).0;
        data.push(v);
    }
    Group {
        cost: Cost {
            bytes,
            gas,
            items: data.len(),
            wire: 1,
        },
        raw: data,
        id: u.id,
    }
}
fn packed(u: &User, c: &DataContract, n: usize, start: u64, rcpt: Id) -> Vec<Bt> {
    let make = |z: usize| {
        let mut b = vec![item(u, c, "log", 1, start, 0, rcpt)];
        for i in 1..n {
            b.push(item(
                u,
                c,
                "huge",
                i as u64 + 1,
                start + i as u64,
                z / (n - 1) + usize::from(i <= z % (n - 1)),
                rcpt,
            ))
        }
        b
    };
    if n == 1 {
        return make(0);
    }
    let mut lo = 0;
    let mut hi = 65536;
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if batch(u, make(mid))
            .serialize_to_bytes()
            .map(|r| r.len() <= 65535)
            .unwrap_or(false)
        {
            lo = mid
        } else {
            hi = mid
        }
    }
    let x = make(lo);
    let len = batch(u, x.clone()).serialize_to_bytes().unwrap().len();
    assert!(len <= 65535 && len > 65515, "{len}");
    x
}
struct Data {
    p: Platform,
    us: Vec<User>,
    c: DataContract,
    f: usize,
    k: String,
    prefix: Vec<Group>,
    suffix: Vec<Vec<u8>>,
    sc: Cost,
    prior: Vec<Group>,
    ng: usize,
}
impl Data {
    async fn new(f: usize, k: &str, ng: usize) -> Self {
        let p = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let us: Vec<_> = (0..64 + ng).map(|i| user(&p, i as u64 + 4400)).collect();
        let c = contract(&p, &us[0]);
        let rcpt = us[49].id;
        if k == "tok" {
            for u in &us[64..] {
                p.drive
                    .token_mint(
                        c.token_id(0).unwrap().to_buffer(),
                        u.id.to_buffer(),
                        10000,
                        false,
                        false,
                        &block(),
                        true,
                        None,
                        pv(),
                    )
                    .unwrap();
            }
        }
        if k == "cost" {
            for (idx, u) in us[64..].iter().enumerate() {
                history(&p, u, &c, 1, 40000 + idx as u64 * 20, HIST);
            }
        }
        let mut prefix = vec![];
        let mut suffix = vec![];
        let mut prior = vec![];
        let mut sc = Cost::default();
        for i in 0..100 {
            let u = &us[32 + i / 20];
            let g = group(
                &p,
                u,
                vec![item(
                    u,
                    &c,
                    "tiny",
                    1 + (i % 20) as u64,
                    10000 + i as u64,
                    435 + usize::from(i < 36),
                    rcpt,
                )],
            )
            .await;
            sc = sc.plus(g.cost);
            suffix.extend(g.raw);
        }
        assert_eq!(sc.bytes, 65536);
        for i in 0..10 {
            let u = &us[37 + i];
            prior.push(
                group(
                    &p,
                    u,
                    (1..=2)
                        .map(|j| item(u, &c, "tiny", j, 20000 + i as u64 * 10 + j, 435, rcpt))
                        .collect(),
                )
                .await,
            );
        }
        let (kind, cnt, width) = match f {
            0 => ("tiny", 0, 1),
            1 => ("tiny", 100, 1),
            2 | 3 => ("ix10", 300, 1),
            4 => ("huge", 32, 1),
            5 => ("ix10", 30, 10),
            6 => ("log", 35, 1),
            _ => unreachable!(),
        };
        for i in 0..cnt {
            let u = &us[1 + i * width / 20];
            let mut items = vec![];
            for j in 0..width {
                let x = i * width + j;
                let nonce = (x % 20 + 1) as u64;
                let seed = 1000 + x as u64;
                if f == 6 {
                    history(&p, u, &c, nonce, seed, HIST);
                }
                items.push(item(
                    u,
                    &c,
                    kind,
                    nonce,
                    seed,
                    if f == 4 {
                        BIG
                    } else {
                        435 + usize::from(i < 36)
                    },
                    rcpt,
                ));
            }
            let g = group(&p, u, items).await;
            if f == 4 {
                assert_eq!(g.cost.bytes, 65535)
            }
            prefix.push(g);
        }
        Self {
            p,
            us,
            c,
            f,
            k: k.to_string(),
            prefix,
            suffix,
            sc,
            prior,
            ng,
        }
    }
    async fn groups(&self, n: usize) -> Vec<Group> {
        let mut v = vec![];
        for h in 0..self.ng {
            let u = &self.us[h + 64];
            let seed = 40000 + h as u64 * 20;
            let rcpt = self.us[49].id;
            let items = if self.k == "cost" {
                packed(u, &self.c, n, seed, rcpt)
            } else {
                (0..n)
                    .map(|j| {
                        item(
                            u,
                            &self.c,
                            &self.k,
                            j as u64 + 1,
                            seed + j as u64,
                            435,
                            self.us[49 + j].id,
                        )
                    })
                    .collect()
            };
            v.push(group(&self.p, u, items).await);
        }
        v
    }
}
fn sum(gs: &[Group]) -> Cost {
    gs.iter().fold(Cost::default(), |a, g| a.plus(g.cost))
}
#[cfg(target_os = "macos")]
fn rss() -> u64 {
    unsafe {
        let mut u: libc::rusage_info_v2 = std::mem::zeroed();
        assert_eq!(
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                (&mut u as *mut libc::rusage_info_v2).cast()
            ),
            0
        );
        u.ri_resident_size
    }
}
#[cfg(target_os = "linux")]
fn rss() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: u64 = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    assert!(page_size > 0);
    pages * page_size as u64
}
fn peak() -> u64 {
    unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut u), 0);
        let bytes_per_unit = if cfg!(target_os = "linux") { 1024 } else { 1 };
        u.ru_maxrss as u64 * bytes_per_unit
    }
}
fn timed<T>(fun: impl FnOnce() -> T) -> (u64, T) {
    let start = Instant::now();
    let result = fun();
    (start.elapsed().as_nanos() as u64, result)
}
fn args(k: &str, n: usize) -> usize {
    std::env::var(k)
        .ok()
        .map(|s| s.parse().unwrap())
        .unwrap_or(n)
}
fn say(v: serde_json::Value) {
    println!("RB {}", v)
}
#[tokio::test]
async fn bench() {
    assert!(!cfg!(debug_assertions));
    assert_eq!(pv().protocol_version, 16);
    let f = args("F", 1);
    let k = std::env::var("K").unwrap_or("tiny".into());
    let ng = args("NG", 1);
    let d = Data::new(f, &k, ng).await;
    for n in args("MIN", 1)..=args("MAX", 10) {
        let groups = d.groups(n).await;
        run(&d, n, &groups);
    }
}
#[derive(Default, serde::Serialize)]
struct Row {
    journal: bool,
    close_ns: Vec<u64>,
    group_fees: Vec<(u64, u64)>,
    role: String,
    trial: usize,
    f: usize,
    k: String,
    n: usize,
    prior: usize,
    target: usize,
    fit: usize,
    groups: usize,
    paid: usize,
    internals: usize,
    delayed: usize,
    outer: usize,
    prefix: Cost,
    group: Cost,
    suffix: Cost,
    early: Cost,
    total: Cost,
    next: Cost,
    marks_before: usize,
    marks_after: usize,
    block_ns: u64,
    early_ns: u64,
    set_ns: Vec<u64>,
    loop_ns: Vec<u64>,
    items_ns: Vec<u64>,
    rb_ns: Vec<u64>,
    outer_ns: u64,
    after_ns: u64,
    proc: u64,
    storage: u64,
    r0: u64,
    rf: u64,
    rmax: u64,
    hi: u64,
    lo: u64,
    start: String,
    end: String,
    nonce_dirty: bool,
}
impl Row {
    fn sample(&mut self) {
        self.rmax = self.rmax.max(rss());
    }
}
fn nonce(d: &Data, t: &Tx, g: &Group, paid: bool, fee: u64) {
    let id = g.id.to_buffer();
    let cid = d.c.id().to_buffer();
    let old =
        d.p.drive
            .fetch_identity_contract_nonce(id, cid, true, Some(t), pv())
            .unwrap();
    assert!(old.is_none() || old == Some(0));
    assert!(!d
        .p
        .drive
        .merge_identity_contract_nonce(id, cid, 1, &block(), true, Some(t), &mut vec![], pv())
        .unwrap()
        .is_error());
    assert_eq!(
        d.p.drive
            .fetch_identity_contract_nonce(id, cid, true, Some(t), pv())
            .unwrap(),
        Some(1)
    );
    if paid {
        let charge = dpp::fee::fee_result::FeeResult {
            processing_fee: fee,
            ..Default::default()
        };
        d.p.drive
            .apply_balance_change_from_fee_to_identity(
                charge.into_balance_change(g.id),
                &block(),
                Some(t),
                pv(),
            )
            .unwrap();
    }
}
#[allow(unexpected_cfgs)]
fn trial(
    journal: bool,
    d: &Data,
    n: usize,
    gs: &[Group],
    trial: usize,
    role: &str,
    early: usize,
    want: usize,
    paid_limit: usize,
    fee: u64,
) {
    let p = &d.p;
    let proposer = role.starts_with('P');
    let stress = role.starts_with('X');
    let bare = role.ends_with("bare");
    let ctrl = role.ends_with("ctrl") || bare;
    let suffix = role.ends_with("win") || role.ends_with("ctrl") || role.ends_with("singlebare");
    let replay = role.contains("rep");
    let marked_prefix = !bare && !role.starts_with('A') && !stress;
    let repeated_cost = if replay { Cost::default() } else { d.sc };
    let mut a = Row {
        journal,
        role: role.into(),
        trial,
        f: d.f,
        k: d.k.clone(),
        n,
        prior: early,
        target: want,
        group: gs[0].cost,
        suffix: if suffix { d.sc } else { Cost::default() },
        early: sum(&d.prior[..early]),
        ..Default::default()
    };
    let mut base = Cost::default();
    let keep = if d.f == 0 {
        0
    } else if d.f == 1 {
        100
    } else {
        1
    };
    let fixed = sum(&d.prefix[..keep]).plus(a.early).plus(repeated_cost);
    let mut num = 0;
    for g in gs.iter().take(want) {
        if !fixed.plus(base).plus(g.cost).fits() {
            break;
        }
        base = base.plus(g.cost);
        num += 1;
    }
    assert!(num > 0, "no fit {} {}", d.f, role);
    a.groups = num;
    let reserve = base.plus(repeated_cost).plus(a.early);
    let mut cut = 0;
    for g in &d.prefix {
        let y = a.prefix.plus(g.cost);
        if !stress && (!y.plus(reserve).fits() || (d.f == 2 && y.bytes > 524288)) {
            a.next = g.cost;
            break;
        }
        if stress && d.f == 3 && !y.fits() {
            a.next = g.cost;
            break;
        }
        a.prefix = y;
        cut += 1;
    }
    assert!(cut >= keep);
    #[cfg(wb_diag)]
    if let Some(limit) = prefix_limit() {
        assert!(limit > 0 && limit <= cut);
        cut = limit;
        a.prefix = sum(&d.prefix[..cut]);
    }
    a.total = a.prefix.plus(a.early).plus(base).plus(a.suffix);
    let avail = a.prefix.plus(a.early).plus(a.suffix);
    a.fit = ((BLOCK.saturating_sub(avail.bytes)) / a.group.bytes)
        .min((GAS.saturating_sub(avail.gas) / a.group.gas) as usize);
    assert!(stress || (a.total.fits() && a.fit >= num));
    for g in &gs[..num] {
        assert_eq!(g.cost.bytes, a.group.bytes);
        assert_eq!(g.cost.gas, a.group.gas)
    }
    let pref = &d.prefix[..cut];
    let t = p.drive.grove.start_transaction();
    #[cfg(wb_reserve)]
    let (t, reserve_ns) = {
        let mut t = t;
        let bytes = args("WB_RESERVE_BYTES", 0);
        let ns = if bytes > 0 {
            timed(|| t.wb_reserve(bytes)).0
        } else {
            0
        };
        (t, ns)
    };
    #[cfg(wb_trace)]
    let mut trace = Trace::new(&t, num);
    macro_rules! phase {
        ($name:literal, $call:expr) => {{
            #[cfg(wb_trace)]
            let pre = trace.before(&t);
            let result = $call;
            #[cfg(wb_trace)]
            trace.after(&t, pre, $name, a.items_ns.len());
            result
        }};
    }
    a.r0 = rss();
    a.lo = peak();
    a.sample();
    let (ns, (pr, st)) = timed(|| {
        let mut pr = 0;
        let mut st = 0;
        for g in pref {
            if d.f == 5 && marked_prefix {
                if proposer {
                    t.set_savepoint();
                }
                t.set_savepoint();
            }
            let (v, w) = exec(p, &t, &g.raw, proposer && !bare && d.f != 5);
            pr += v;
            st += w;
        }
        (pr, st)
    });
    a.block_ns = ns;
    a.proc = pr;
    a.storage = st;
    a.rf = rss();
    a.sample();
    a.marks_before = if !marked_prefix {
        0
    } else if d.f == 5 {
        cut * (1 + proposer as usize)
    } else if proposer {
        cut
    } else {
        0
    };
    a.early_ns = timed(|| {
        for g in &d.prior[..early] {
            if marked_prefix {
                t.set_savepoint();
            }
            let r = root(p, &t);
            exec(p, &t, &g.raw, false);
            assert_ne!(r, root(p, &t));
        }
    })
    .0;
    if marked_prefix {
        a.marks_before += early;
    }
    a.marks_after = a.marks_before;
    // The filler and earlier markers are identical in both arms. Replace both
    // trial scopes so a failed settlement can rewind its own nonce in O(batch).
    let begin = || {
        if journal {
            t.begin_undo_scope().unwrap()
        } else {
            t.set_savepoint()
        }
    };
    let rewind = || {
        if journal {
            t.rollback_undo_scope().unwrap()
        } else {
            t.rollback_to_savepoint().unwrap()
        }
    };
    let mut ids = std::collections::BTreeSet::new();
    for (j, g) in gs[..num].iter().enumerate() {
        assert!(ids.insert(g.id));
        let start = root(p, &t);
        if j == 0 {
            a.start = hex::encode(start);
        }
        if proposer && !bare {
            a.loop_ns.push(timed(begin).0);
            a.marks_after += 1;
        }
        if !ctrl {
            a.set_ns.push(timed(begin).0);
            a.marks_after += 1;
        }
        let (dt, (pr, st)) = phase!("items", timed(|| exec(p, &t, &g.raw, false)));
        a.items_ns.push(dt);
        a.group_fees.push((pr, st));
        assert_ne!(start, root(p, &t));
        a.sample();
        if ctrl || suffix {
            if journal && !bare {
                a.close_ns.push(
                    timed(|| {
                        if !ctrl {
                            t.finish_undo_scope().unwrap();
                            a.marks_after -= 1;
                        }
                        if proposer {
                            t.finish_undo_scope().unwrap();
                            a.marks_after -= 1;
                        }
                    })
                    .0,
                );
            }
            continue;
        }
        let full = role == "Prepfull";
        let injected = full && j + 1 < num;
        let failure: Result<(), &'static str> = if injected {
            Err("internal after successful writes")
        } else {
            Ok(())
        };
        a.rb_ns.push(phase!("rewind", timed(rewind).0));
        a.marks_after -= 1;
        assert_eq!(root(p, &t), start);
        a.sample();
        if failure.is_err() {
            assert_eq!(a.paid, 0);
            a.internals += 1;
            if journal {
                a.close_ns
                    .push(phase!("close", timed(|| t.finish_undo_scope().unwrap()).0));
                a.marks_after -= 1;
            }
            continue;
        }
        if role == "Plose" || full {
            assert_eq!(a.paid, 0);
            assert!(paid_limit > 0);
            phase!("settlement", nonce(d, &t, g, false, 0));
            assert_ne!(start, root(p, &t));
            a.nonce_dirty = true;
            let failure: Result<(), &str> = Err("settlement stopped after nonce");
            if failure.is_err() {
                a.outer_ns = phase!("outer", timed(rewind).0);
                a.outer += 1;
                a.marks_after -= 1;
                assert_eq!(root(p, &t), start);
            }
        } else if replay {
            if a.paid < paid_limit {
                phase!("settlement", nonce(d, &t, g, true, fee + pr));
                assert_ne!(start, root(p, &t));
                a.paid += 1;
            } else {
                a.delayed += 1;
            }
            if journal && proposer {
                a.close_ns
                    .push(phase!("close", timed(|| t.finish_undo_scope().unwrap()).0));
                a.marks_after -= 1;
            }
        }
    }
    a.sample();
    if suffix {
        let before = root(p, &t);
        a.after_ns = timed(|| exec(p, &t, &d.suffix, proposer)).0;
        assert_ne!(before, root(p, &t));
        if proposer {
            a.marks_after += 100;
        }
    }
    a.end = hex::encode(root(p, &t));
    a.sample();
    a.hi = peak();
    if !bare && !suffix && (role == "Prepfull" || role == "Plose" || !replay) {
        assert_eq!(a.start, a.end);
    }
    if role == "Prepfull" {
        assert_eq!(a.internals + 1, num);
        assert_eq!(a.outer, 1);
    }
    if role == "Prepord" || role == "Vrep" || role == "Vrepplus" {
        assert_eq!(a.paid, paid_limit.min(num));
        assert_eq!(a.paid + a.delayed, num);
    }
    #[cfg(wb_trace)]
    trace.finish(&t);
    #[cfg(wb_reserve)]
    println!("SETUP {reserve_ns}");
    #[cfg(wb_diag)]
    if verifying() {
        t.commit().unwrap();
    } else {
        drop(t);
    }
    #[cfg(not(wb_diag))]
    drop(t);
    say(serde_json::to_value(a).unwrap());
}
fn run(d: &Data, n: usize, gs: &[Group]) {
    let how = std::env::var("HOW").unwrap_or("A".into());
    let r = args("R", 1);
    let c = args("C", 3);
    let fee = args("FEE", 0) as u64;
    let mut roles = vec![];
    if how == "A" {
        roles.extend([("Alose", 0, 1), ("Asinglebare", 0, 1), ("Awin", 0, 1)]);
    }
    if how == "B" {
        roles.extend([("Plose", 0, 1), ("Pwin", 0, 1), ("Pctrl", 0, 1)]);
        for e in [0, 1, 10] {
            roles.extend([("Vlose", e, 1), ("Vwin", e, 1), ("Vctrl", e, 1)]);
        }
    }
    if how == "X" {
        roles.push(("Xstress", 0, 1));
    }
    if how == "rep" {
        roles.extend([
            ("Vrep", 0, r),
            ("Vrepplus", 0, r + 1),
            ("Prepord", 0, c - 1),
            ("Prepfull", 0, c - 1),
            ("Vrepbare", 0, r),
            ("Vrepplusbare", 0, r + 1),
            ("Prepbare", 0, c - 1),
        ]);
    }
    assert!(!roles.is_empty());
    let engines: &[bool] = match std::env::var("ENGINE").as_deref() {
        Ok("native") => &[false],
        Ok("journal") => &[true],
        Ok("both") => &[false, true],
        _ => panic!("choose ENGINE"),
    };
    for i in 0..args("RUNS", 35) {
        if i % 2 == 1 {
            roles.reverse();
        }
        for &(role, e, want) in &roles {
            for j in 0..engines.len() {
                let journal = engines[(j + i) % engines.len()];
                if !journal && engines.len() == 2 && role.ends_with("bare") {
                    continue;
                }
                trial(journal, d, n, gs, i, role, e, want, r, fee);
            }
        }
        if i % 2 == 1 {
            roles.reverse();
        }
    }
}
