//! Chains of blocks picked at random. Whatever identities, evonodes and code ask for, each block
//! goes on, the credits of the platform add up after it, and it leaves the same state to who
//! proposes it, who validates it and who replays it.

use super::bls12_381::{generator, hashed};
use super::documents::score;
use super::jobs::JOB_FEE;
use super::tokens::identity;
use super::*;
use crate::execution::check_tx::{CheckTxInput, CheckTxLevel, CheckTxResult};
use crate::platform_types::block_proposal::BlockTransactions;
use crate::platform_types::platform::PlatformRef;
use crate::test::helpers::run_block::run_block_in;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::identity::signer::Signer;
use dpp::smart_contract::abi::context::{Amount, Asset, Right};
use dpp::smart_contract::abi::host::{
    AfterRetries, Bls12381Operation, Condition, ContractCall, DocumentQuery, HashFunction,
    JobRequest, OnFailure, Operator, Order, Payment, PowerHolder, Recipient, Select, Start,
    TokenAction, TokenConfigurationChange, TokenPower, TokenPrice, Window, WindowSelection,
};
use dpp::smart_contract::abi::manifest::{ReceiptPolicy, UpdatePolicy};
use dpp::smart_contract::abi::predicate::DocumentAction;
use dpp::smart_contract::abi::value::{Properties, Value};
use dpp::smart_contract::abi::Id;
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::version::ContractVersionStatus;
use dpp::state_transition::split_form::{slot_message, split_signed_part, RawStateTransition};
use dpp::validation::ValidationResult;
use rand::Rng;
use std::collections::{BTreeMap, BTreeSet};

const BLOCKS: usize = 40;
const DOCUMENT_TYPES: [&str; 8] = [SCORE, NOTE, PASS, WARE, REVIEW, REMINDER, LABEL, BULK];
const METHODS: [&str; 10] = [
    RUN, RUN, RUN, RUN, RUN, RUN, RUN, RUN_FROZEN, RUN_FROZEN, "none",
];
const PROPERTIES: [&str; 9] = [
    "player",
    "points",
    "place",
    "grade",
    "tags",
    "text",
    "$ownerId",
    "$createdAt",
    "$id",
];

/// Picks what happens next, and knows the ids that exist.
struct Dice {
    rng: StdRng,
    contracts: [Id; 2],
    tokens: [Id; 2],
    identities: Vec<Id>,
    documents: BTreeMap<String, Vec<Id>>,
    jobs: Vec<Id>,
    receipts: Vec<Id>,
    now_ms: u64,
}

impl Dice {
    fn below(&mut self, count: usize) -> usize {
        self.rng.gen_range(0..count)
    }

    fn percent(&mut self, chance: u32) -> bool {
        self.rng.gen_ratio(chance, 100)
    }

    fn one<T: Clone>(&mut self, choices: &[T]) -> T {
        choices[self.below(choices.len())].clone()
    }

    fn maybe<T>(&mut self, chance: u32, value: impl FnOnce(&mut Self) -> T) -> Option<T> {
        self.percent(chance).then(|| value(self))
    }

    fn some<T>(&mut self, most: usize, mut value: impl FnMut(&mut Self) -> T) -> Vec<T> {
        (0..self.below(most + 1)).map(|_| value(self)).collect()
    }

    fn contract(&mut self) -> Id {
        let id = self.one(&self.contracts.clone());
        if self.percent(3) {
            [9; 32]
        } else {
            id
        }
    }

    fn identity(&mut self) -> Id {
        match self.below(20) {
            0 => self.contract(),
            1 => [7; 32],
            _ => self.one(&self.identities.clone()),
        }
    }

    /// Mostly the id of something recent.
    fn recent(&mut self, ids: &[Id]) -> Id {
        if ids.is_empty() || self.percent(3) {
            return [8; 32];
        }
        self.one(&ids[ids.len().saturating_sub(20)..])
    }

    fn document(&mut self, document_type: &str) -> Id {
        let stored = self.documents.get(document_type).cloned();
        self.recent(&stored.unwrap_or_default())
    }

    fn job_id(&mut self) -> Id {
        self.recent(&self.jobs.clone())
    }

    fn amount(&mut self) -> u64 {
        if self.percent(85) {
            return self.rng.gen_range(1..200);
        }
        self.one(&[
            0,
            1_000_000,
            JOB_FEE,
            30_000_000_000,
            i64::MAX as u64,
            u64::MAX,
        ])
    }

    fn bucket(&mut self) -> String {
        match self.below(20) {
            0 => self.one(&["", "none"]).to_string(),
            1..=3 => "side".to_string(),
            _ => MAIN.to_string(),
        }
    }

    fn asset(&mut self) -> Asset {
        match self.below(10) {
            0..=4 => Asset::Credits,
            5..=8 => Asset::Token(self.one(&self.tokens.clone())),
            _ => Asset::Token([6; 32]),
        }
    }

    fn value_amount(&mut self) -> Amount {
        Amount {
            asset: self.asset(),
            amount: self.amount(),
        }
    }

    fn contract_amount(&mut self) -> ContractAmount {
        let Amount { asset, amount } = self.value_amount();
        let asset = match asset {
            Asset::Credits => ContractAsset::Credits,
            Asset::Token(token_id) => ContractAsset::Token {
                token_id: token_id.into(),
            },
        };
        ContractAmount { asset, amount }
    }

    /// Now and then twice the same asset, which is refused.
    fn deposits(&mut self) -> Vec<ContractAmount> {
        let mut deposits = self.some(2, Self::contract_amount);
        if self.percent(97) {
            deposits.sort_by_key(|deposit| deposit.asset);
            deposits.dedup_by_key(|deposit| deposit.asset);
        }
        deposits
    }

    fn recipient(&mut self) -> Recipient {
        if self.percent(50) {
            Recipient::Identity(self.identity())
        } else {
            Recipient::Contract {
                contract_id: self.contract(),
                bucket: self.bucket(),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Value {
        match self.below(if depth == 0 { 11 } else { 13 }) {
            0 => Value::Null,
            1 => Value::Bool(true),
            2 => Value::U64(self.amount()),
            3 => Value::I64(-1),
            4 => Value::F64(0.5),
            5 => Value::Text(String::new()),
            6 => Value::Text("é".repeat(40)),
            7 => Value::Text("abc".to_string()),
            8 => Value::Bytes(vec![255; self.below(40)]),
            9 => Value::Identifier(self.identity()),
            10 => Value::U128(u128::MAX),
            11 => Value::Array(self.some(5, |dice| dice.value(depth - 1))),
            _ => {
                let inside = self.value(depth - 1);
                Value::Map([("a".to_string(), inside)].into_iter().collect())
            }
        }
    }

    fn curve_operation(&mut self) -> Bls12381Operation {
        // The generator, and now and then no point at all.
        let points = self.some(3, |dice| {
            if dice.percent(90) {
                generator()
            } else {
                [1; 48]
            }
        });
        match self.below(3) {
            0 => Bls12381Operation::SumG1 { points },
            1 => Bls12381Operation::HashToG2 {
                message: vec![1; self.below(100)],
                domain: vec![2; self.below(260)],
            },
            _ => Bls12381Operation::CheckPairing {
                pairs: points
                    .into_iter()
                    .map(|point| (point, hashed(b"block")))
                    .collect(),
            },
        }
    }

    fn word(&mut self) -> String {
        self.one(&["a", "b", "noon", "night"]).to_string()
    }

    /// Mostly what the type asks for.
    fn properties(&mut self, document_type: &str) -> Properties {
        let word = Value::Text(self.word());
        let mut properties = match document_type {
            SCORE => score(self.identity(), self.below(50) as u64),
            REVIEW => {
                let tags = self.some(4, |dice| Value::Text(dice.word()));
                let grade = Value::U64(self.below(110) as u64);
                [
                    ("place", word),
                    ("grade", grade),
                    ("tags", Value::Array(tags)),
                ]
                .map(|(name, value)| (name.to_string(), value))
                .into_iter()
                .collect()
            }
            BULK => (0..self.below(BULK_PAGES))
                .map(|page| (format!("page{page}"), Value::Text("p".repeat(PAGE_BYTES))))
                .collect(),
            _ => [("text".to_string(), word)].into_iter().collect(),
        };
        if self.percent(12) {
            let name = self.one(&PROPERTIES).to_string();
            let value = self.value(2);
            let others = properties
                .iter()
                .filter(|(other, _)| **other != name)
                .map(|(other, value)| (other.clone(), value.clone()));
            properties = others.collect::<Vec<_>>().into_iter().collect();
            if self.percent(70) {
                let all = properties
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()));
                properties = all.chain([(name, value)]).collect();
            }
        }
        properties
    }

    fn query(&mut self) -> DocumentQuery {
        let property = |dice: &mut Self| dice.one(&PROPERTIES).to_string();
        let measured = property(self);
        DocumentQuery {
            contract_id: self.maybe(40, Self::contract),
            document_type: self.one(&DOCUMENT_TYPES).to_string(),
            select: self.one(&[
                Select::Documents,
                Select::Documents,
                Select::Count,
                Select::Sum("points".to_string()),
                Select::Sum(measured.clone()),
                Select::CountAndSum("grade".to_string()),
                Select::Average("grade".to_string()),
            ]),
            conditions: self.some(2, |dice| Condition {
                property: property(dice),
                operator: dice.one(&[
                    Operator::Equal,
                    Operator::Equal,
                    Operator::GreaterThan,
                    Operator::LessThanOrEqual,
                    Operator::Between,
                    Operator::In,
                    Operator::StartsWith,
                    Operator::Contains,
                    Operator::ContainsAny,
                ]),
                value: dice.value(1),
            }),
            window: self.maybe(10, |dice| Window {
                property: "$createdAt".to_string(),
                selection: dice.one(&[
                    WindowSelection::Newest,
                    WindowSelection::Oldest,
                    WindowSelection::StartingAt(START_MS),
                ]),
                grid: None,
            }),
            group_by: self.some(1, property),
            having: None,
            order_by: self.some(2, |dice| Order {
                property: dice
                    .one(&["place", "points", "$count", "tags", "$createdAt", "player"])
                    .to_string(),
                ascending: dice.percent(50),
            }),
            limit: self.one(&[None, Some(1), Some(3), Some(100), Some(u16::MAX)]),
            offset: self.maybe(5, |dice| dice.below(5) as u32),
            start: self.maybe(10, |dice| Start::After(dice.document(SCORE))),
        }
    }

    fn token_action(&mut self) -> TokenAction {
        match self.below(12) {
            0..=3 => TokenAction::Mint {
                recipient: self.recipient(),
                amount: self.amount(),
            },
            4 => TokenAction::Burn {
                bucket: self.bucket(),
                amount: self.amount(),
            },
            5 => TokenAction::SetFrozen {
                identity_id: self.identity(),
                frozen: self.percent(60),
            },
            6 => TokenAction::DestroyFrozen {
                identity_id: self.identity(),
            },
            7 => TokenAction::SetPaused {
                paused: self.percent(30),
            },
            8 => TokenAction::SetPrice {
                price: self.maybe(80, |dice| match dice.below(2) {
                    0 => TokenPrice::PerUnit(dice.amount()),
                    _ => TokenPrice::ByAmount(vec![(1, dice.amount()), (10, dice.amount())]),
                }),
            },
            9 => TokenAction::Configure(TokenConfigurationChange::MaxSupply(
                self.maybe(80, Self::amount),
            )),
            10 => TokenAction::Configure(TokenConfigurationChange::MintDestination(
                self.maybe(80, Self::identity),
            )),
            _ => {
                let power = self.one(&[TokenPower::Mint, TokenPower::Freeze, TokenPower::Pause]);
                let holder = match self.below(3) {
                    0 => PowerHolder::ContractOwner,
                    1 => PowerHolder::MainGroup,
                    _ => PowerHolder::Identity(self.contract()),
                };
                TokenAction::Configure(TokenConfigurationChange::Holder { power, holder })
            }
        }
    }

    fn job(&mut self, depth: usize) -> JobRequest {
        let minute_ms = 60 * SECOND_MS;
        JobRequest {
            contract_id: self.maybe(30, Self::contract),
            method: self.one(&METHODS).to_string(),
            arguments: script(&self.steps(depth - 1)).to_vec(),
            first_run_ms: self.now_ms + self.one(&[0, 1, minute_ms, minute_ms, HOUR_MS]),
            period_ms: self.maybe(40, |dice| dice.one(&[1, minute_ms, HOUR_MS])),
            payer_bucket: self.bucket(),
            max_fee: self.one(&[JOB_FEE, JOB_FEE, JOB_FEE, 1, u64::MAX]),
            on_failure: match self.below(3) {
                0 => OnFailure::Drop,
                1 => OnFailure::Skip,
                _ => OnFailure::Retry {
                    attempts: self.below(4) as _,
                    interval_ms: minute_ms,
                    then: self.one(&[AfterRetries::Drop, AfterRetries::Skip]),
                },
            },
            cancel_authority: self.maybe(50, Self::identity),
        }
    }

    fn storage_payer(&mut self) -> StoragePayer {
        self.one(&[
            StoragePayer::Call,
            StoragePayer::Call,
            StoragePayer::Contract,
        ])
    }

    fn request(&mut self, depth: usize) -> HostRequest {
        let document_type = self.one(&DOCUMENT_TYPES).to_string();
        match self.below(if depth == 0 { 24 } else { 32 }) {
            0..=5 => HostRequest::CreateDocument {
                properties: self.properties(&document_type),
                document_type,
                storage_payer: self.storage_payer(),
            },
            6 | 7 => HostRequest::ReplaceDocument {
                id: self.document(&document_type),
                revision: self.maybe(20, |dice| dice.below(3) as u64),
                properties: self.properties(&document_type),
                document_type,
                storage_payer: self.storage_payer(),
            },
            8 => HostRequest::DeleteDocument {
                id: self.document(&document_type),
                document_type,
            },
            9 => HostRequest::TransferDocument {
                id: self.document(&document_type),
                document_type,
                recipient: self.identity(),
                storage_payer: self.storage_payer(),
            },
            10 | 11 => HostRequest::QueryDocuments(self.query()),
            12 => HostRequest::GetDocument {
                contract_id: self.maybe(50, Self::contract),
                id: self.document(&document_type),
                document_type,
            },
            13 | 14 => HostRequest::Pay {
                bucket: self.bucket(),
                asset: self.asset(),
                payments: self.some(3, |dice| Payment {
                    recipient: dice.recipient(),
                    amount: dice.amount(),
                }),
            },
            15 => HostRequest::Pull {
                bucket: self.bucket(),
                amount: self.value_amount(),
            },
            16..=18 => HostRequest::IssueToken {
                position: self.one(&[0, 0, 0, 0, 1]),
                action: self.token_action(),
            },
            19 => HostRequest::BucketBalance {
                contract_id: self.maybe(50, Self::contract),
                bucket: self.bucket(),
                asset: self.asset(),
            },
            20 => HostRequest::DeleteReceipt {
                receipt_id: self.recent(&self.receipts.clone()),
            },
            21 => HostRequest::CancelJob {
                job_id: self.job_id(),
            },
            22 => match self.below(5) {
                0 => HostRequest::SetFrozen {
                    frozen: self.percent(50),
                },
                1 => HostRequest::ApproveUpdate {
                    manifest_hash: self.maybe(50, |_| [5; 32]),
                },
                2 => HostRequest::TokenFrozen {
                    token_id: self.one(&self.tokens.clone()),
                    identity_id: self.identity(),
                },
                3 => HostRequest::TokenPaused {
                    token_id: self.one(&self.tokens.clone()),
                },
                _ => HostRequest::TokenSupply {
                    token_id: self.one(&self.tokens.clone()),
                },
            },
            23 => match self.below(5) {
                0 => HostRequest::Context,
                1 => HostRequest::Hash {
                    function: HashFunction::Blake3,
                    data: vec![1; self.below(1_000)],
                },
                2 => HostRequest::PublishMessage {
                    message: vec![1; self.below(1_100)],
                },
                3 => HostRequest::Bls12381(self.curve_operation()),
                _ => HostRequest::HoldsRole {
                    contract_id: self.maybe(50, Self::contract),
                    role: "$owner".to_string(),
                    identity_id: self.identity(),
                },
            },
            24..=27 => HostRequest::ScheduleJob(self.job(depth)),
            _ => HostRequest::CallContract(ContractCall {
                contract_id: self.contract(),
                method: self.one(&METHODS).to_string(),
                arguments: script(&self.steps(depth - 1)).to_vec(),
                bucket: self.bucket(),
                deposits: self.some(2, Self::value_amount),
                rights: self.some(1, |dice| Right::Pull(dice.value_amount())),
            }),
        }
    }

    fn steps(&mut self, depth: usize) -> Vec<Step> {
        let mut steps: Vec<_> = self
            .some(5, |dice| dice.request(depth))
            .into_iter()
            .map(Step::Ask)
            .collect();
        match self.below(40) {
            0 => steps.push(Step::Reject),
            1 => steps.push(Step::Trap),
            2 => steps.push(Step::Spin),
            3..=9 if depth > 0 => {
                steps.push(Step::Ask(HostRequest::ScheduleJob(self.job(depth))));
                steps.push(Step::Return);
            }
            _ => steps.push(Step::Return),
        }
        steps
    }

    fn call(&mut self) -> ContractMethodCall {
        ContractMethodCall {
            method: self.one(&METHODS).to_string(),
            version: self.maybe(20, |dice| 1 + dice.below(4) as u32),
            deposits: self.deposits(),
            rights: self.some(1, |dice| pull(dice.contract_amount())),
            max_units: match self.below(20) {
                0 => 1,
                1 => self.rng.gen_range(1_000..1_000_000),
                _ => MAX_UNITS,
            },
            max_fee: match self.below(20) {
                0 => 1,
                1 => self.rng.gen_range(1_000_000..100_000_000),
                _ => MAX_FEE,
            },
            ..run(&self.steps(2))
        }
    }

    fn manifest(&mut self, manifest: &mut ManifestV0) {
        manifest.policy.receipts = self.one(&[
            ReceiptPolicy::Keep,
            ReceiptPolicy::KeepFor(HOUR_MS),
            ReceiptPolicy::Discard,
        ]);
        manifest.policy.notice_ms = self.one(&[0, HOUR_MS]);
        if self.percent(10) {
            manifest.policy.update = UpdatePolicy::OwnerWithContractApproval;
        }
        if self.percent(30) {
            let lost = self.below(manifest.capabilities.len());
            manifest.capabilities.remove(lost);
        }
        let actions = [
            DocumentAction::Create,
            DocumentAction::Replace,
            DocumentAction::Delete,
        ];
        for action in actions {
            if self.percent(40) {
                manifest.predicates.push(Predicate {
                    document_type: NOTE.to_string(),
                    action,
                    module: MAIN.to_string(),
                    export: self
                        .one(&["allow", "allow", "deny", "write", "spin"])
                        .to_string(),
                    max_units: 500_000,
                });
            }
        }
    }

    fn action(&mut self) -> SmartContractAction {
        match self.below(29) {
            0 | 1 => SmartContractAction::Deposit(ContractDeposit {
                bucket: self.bucket(),
                amounts: self.deposits(),
            }),
            2 | 3 => {
                let mark = self.below(3) as u8;
                SmartContractAction::Deploy(deployment(mark, |manifest| self.manifest(manifest)))
            }
            4 => SmartContractAction::CancelPendingVersion {
                version: 1 + self.below(5) as u32,
            },
            5 => SmartContractAction::SetVersionStatus {
                version: 1 + self.below(5) as u32,
                status: self.one(&[
                    ContractVersionStatus::Deprecated,
                    ContractVersionStatus::Unsupported,
                ]),
            },
            6 => SmartContractAction::CancelJob {
                job_id: self.job_id().into(),
            },
            _ => SmartContractAction::Call(self.call()),
        }
    }
}

#[derive(Debug, Default)]
struct Counts {
    succeeded: usize,
    others: BTreeMap<String, usize>,
}

impl Counts {
    fn add(&mut self, results: &[StateTransitionExecutionResult]) {
        for result in results {
            match result {
                StateTransitionExecutionResult::SuccessfulExecution { .. } => self.succeeded += 1,
                refused => *self.others.entry(kind_of(refused)).or_default() += 1,
            }
        }
    }
}

/// What something is, without its ids.
fn kind_of(what: &impl std::fmt::Debug) -> String {
    let text = format!("{what:?}");
    let mut parts = text.split("Identifier(IdentifierBytes32([");
    let first = parts.next().unwrap_or_default().to_string();
    let kind = parts.fold(first, |kind, part| {
        kind + part.split_once("]))").map_or(part, |(_, after)| after)
    });
    kind.chars()
        .filter(|character| !character.is_ascii_digit())
        .take(300)
        .collect()
}

/// Transitions as a node gets them, and how many bytes of signatures a proposer has room for.
struct Sent {
    transactions: Vec<Vec<u8>>,
    witnesses: Vec<Vec<u8>>,
    budget: usize,
}

impl Sent {
    fn new(transitions: Vec<RawStateTransition>, budget: usize) -> Self {
        let (transactions, witnesses) = transitions
            .into_iter()
            .map(|sent| (sent.transaction, sent.witness.unwrap_or_default()))
            .unzip();
        Self {
            transactions,
            witnesses,
            budget,
        }
    }

    fn block(&self) -> BlockTransactions<'_> {
        BlockTransactions {
            txs: &self.transactions,
            witnesses: Some(&self.witnesses),
            header: None,
            budget: self.budget,
        }
    }
}

impl World {
    /// A transition as its signer sends it, maybe with the signature beside it. One that is too
    /// large has no such form.
    pub(super) async fn send(
        &self,
        transition: &StateTransition,
        split: bool,
    ) -> RawStateTransition {
        let platform_version = PlatformVersion::latest();
        let actor = [&self.owner, &self.user]
            .into_iter()
            .find(|actor| split && transition.owner_id() == Some(actor.id()));
        let signed_part = split_signed_part(transition, platform_version).ok();
        let Some((actor, signed_part)) = actor.zip(signed_part) else {
            return RawStateTransition {
                transaction: transition
                    .serialize_to_bytes()
                    .expect("expected to serialize a transition"),
                witness: None,
            };
        };
        let key_id = transition
            .signature_public_key_id()
            .expect("expected the key of an identity");
        let message = slot_message(&signed_part, 0).expect("expected the message to sign");
        let signature = actor
            .signer
            .sign(&actor.identity.public_keys()[&key_id], &message)
            .await
            .expect("expected to sign");
        let mut transition = transition.clone();
        transition.set_signature(signature);
        RawStateTransition::split(&transition, None, platform_version)
            .expect("expected to split a transition")
    }

    pub(super) fn checked(
        &self,
        sent: &RawStateTransition,
        level: CheckTxLevel,
    ) -> ValidationResult<CheckTxResult, ConsensusError> {
        let input = match sent.witness {
            Some(_) => CheckTxInput::Pair(sent),
            None => CheckTxInput::Transaction(&sent.transaction),
        };
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &self.platform.state.load(),
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        self.platform
            .check_tx(input, level, &platform_ref, PlatformVersion::latest())
            .expect("expected check tx to answer")
    }

    /// Proposes a block, replays what is left of it as an archive does that has no signatures,
    /// and then has it validated and committed. Returns what the proposer saw.
    fn random_block(
        &self,
        transitions: &[StateTransition],
        sent: Vec<RawStateTransition>,
        budget: usize,
    ) -> Vec<StateTransitionExecutionResult> {
        let admitted: Vec<_> = sent
            .iter()
            .filter(|sent| self.checked(sent, CheckTxLevel::FirstTimeCheck).is_valid())
            .cloned()
            .collect();
        for sent in &admitted {
            self.checked(sent, CheckTxLevel::Recheck);
        }
        let block_info = BlockInfo {
            time_ms: self.now_ms.get(),
            height: self.platform.state.load().last_committed_block_height() + 1,
            core_height: 42,
            epoch: Default::default(),
        };
        let drive: &Drive = &self.platform.drive;
        let run = |block: BlockTransactions<'_>, proposing| {
            let transaction = drive.grove.start_transaction();
            let results = run_block_in(&self.platform, block, proposing, &block_info, &transaction);
            let grove_version = &PlatformVersion::latest().drive.grove_version;
            let root_hash = drive
                .grove
                .root_hash(Some(&transaction), grove_version)
                .unwrap()
                .expect("expected the root hash of a block");
            (results, root_hash)
        };

        let (proposed, root_hash) = run(Sent::new(sent.clone(), budget).block(), true);
        let (mut kept, mut expected) = (vec![], vec![]);
        for ((result, sent), transition) in proposed.iter().zip(sent).zip(transitions) {
            match result {
                StateTransitionExecutionResult::InternalError(_) => {
                    panic!("{result:?} of {transition:?}")
                }
                StateTransitionExecutionResult::SuccessfulExecution { .. }
                | StateTransitionExecutionResult::PaidConsensusError { .. } => {
                    kept.push(sent);
                    expected.push(result);
                }
                StateTransitionExecutionResult::UnpaidConsensusError(_)
                | StateTransitionExecutionResult::NotExecuted(_) => {}
            }
        }
        let expected = format!("{expected:?}");
        let kept = Sent::new(kept, 0);
        let replayed = BlockTransactions {
            witnesses: None,
            ..kept.block()
        };
        let (replayed, replayed_root_hash) = run(replayed, false);
        assert_eq!(format!("{replayed:?}"), expected);
        assert_eq!(replayed_root_hash, root_hash);

        let results = run_block(&self.platform, kept.block(), &block_info);
        assert_eq!(format!("{results:?}"), expected);
        assert_eq!(
            committed_root_hash(drive, PlatformVersion::latest()),
            root_hash
        );
        for sent in &admitted {
            self.checked(sent, CheckTxLevel::Recheck);
        }
        if let ([StateTransitionExecutionResult::SuccessfulExecution { .. }], [transition]) =
            (results.as_slice(), transitions)
        {
            self.prove(transition, &block_info);
        }
        proposed
    }
}

async fn run_random_chain(seed: u64) {
    let mut world = World::new().await;
    let second_id = world.add_contract().await;
    let contracts = [world.id(), second_id];
    let mut dice = Dice {
        rng: StdRng::seed_from_u64(seed),
        contracts: contracts.map(|id| id.to_buffer()),
        tokens: contracts.map(|id| token_of(id).to_buffer()),
        identities: vec![world.owner.id().to_buffer(), world.user.id().to_buffer()],
        documents: Default::default(),
        jobs: vec![],
        receipts: vec![],
        now_ms: 0,
    };
    for _ in 0..2 {
        world.turn_to_other(true);
        world.fund(20 * JOB_FEE).await;
        world.mint(identity(&world.user), 1_000).await;
        world.mint(identity(&world.owner), 1_000).await;
    }
    let mut subjects = vec![];
    let mut counts = Counts::default();
    let mut seen = BTreeSet::new();
    for _ in 0..BLOCKS {
        world.turn_to_other(dice.percent(50));
        let pause_ms = dice.one(&[SECOND_MS, SECOND_MS, 60 * SECOND_MS, HOUR_MS, 3 * HOUR_MS]);
        world.pass(pause_ms);
        dice.now_ms = world.now_ms.get();
        for document_type in DOCUMENT_TYPES {
            let ids = world
                .stored(document_type)
                .iter()
                .map(|document| document.id().to_buffer())
                .collect();
            dice.documents.insert(document_type.to_string(), ids);
        }

        let (mut transitions, mut called) = (vec![], vec![]);
        if let Some(pending) = world
            .try_state()
            .and_then(|state| state.v0().pending.clone())
        {
            let subject = ContractPollSubject::VersionReady {
                version: pending.version,
                manifest_hash: pending.manifest_hash,
            };
            if !subjects.contains(&(world.id(), subject.clone())) {
                subjects.push((world.id(), subject));
            }
        }
        subjects.retain(|(id, subject)| world.open_poll(*id, subject).is_some());
        if !subjects.is_empty() && dice.percent(60) {
            let (contract_id, subject) = dice.one(&subjects);
            let poll_id = world
                .open_poll(contract_id, &subject)
                .expect("expected the poll");
            for index in 0..4 {
                let vote = world.vote(index, poll_id, dice.percent(95)).await;
                transitions.push(vote);
            }
        }
        for _ in 0..dice.below(4) {
            let by_owner = dice.percent(50);
            let actor = if by_owner { &world.owner } else { &world.user };
            let nonce = actor.contract_nonce();
            let action = dice.action();
            let invocation = ContractInvocation::Transaction {
                identity_id: actor.id(),
                nonce,
            };
            called.push(invocation.receipt_id(world.id()));
            transitions.push(act_on(actor, world.id(), action, nonce).await);
        }
        for _ in 0..dice.below(3) {
            transitions.extend(world.native_transition(&mut dice).await);
        }
        let mut sent = vec![];
        for transition in &transitions {
            sent.push(world.send(transition, dice.percent(50)).await);
        }
        let budget = dice.maybe(10, |dice| dice.below(400));
        let results = world.random_block(&transitions, sent, budget.unwrap_or(usize::MAX));
        for id in called {
            let returned = world
                .receipt(id)
                .and_then(|receipt| match &receipt.v0().outcome {
                    ContractCallOutcome::Succeeded {
                        returned: ReturnedValue::Bytes { bytes },
                    } => decode(bytes.as_slice()).ok(),
                    _ => None,
                });
            dice.receipts.push(id.to_buffer());
            if let Some(HostResponse::Id(id)) = returned {
                dice.jobs.push(id);
            }
        }
        counts.add(&results);
        for job_id in &dice.jobs {
            for (run, attempt) in [(0, 1), (0, 2), (1, 1), (2, 1)] {
                let invocation = ContractInvocation::Job {
                    job_id: (*job_id).into(),
                    run,
                    attempt,
                };
                let receipt_id = invocation.receipt_id(world.id());
                if let Some(receipt) = world.receipt(receipt_id) {
                    if seen.insert(receipt_id) {
                        let kind = kind_of(&receipt.v0().outcome);
                        *counts.others.entry(format!("job {kind}")).or_default() += 1;
                    }
                }
            }
        }
        if dice.percent(20) {
            world.expire_documents();
        }
    }
    let issues = world
        .platform
        .drive
        .grove
        .verify_grovedb(
            None,
            true,
            false,
            &PlatformVersion::latest().drive.grove_version,
        )
        .expect("expected to verify the database");
    assert!(issues.is_empty(), "{issues:?}");
    println!("{counts:?}");
}

fn token_of(contract_id: Identifier) -> Identifier {
    dpp::tokens::calculate_token_id(contract_id.as_bytes(), 0).into()
}

impl World {
    fn open_poll(
        &self,
        contract_id: Identifier,
        subject: &ContractPollSubject,
    ) -> Option<Identifier> {
        let poll_id = subject.poll_id(contract_id).expect("expected the id");
        self.platform
            .drive
            .fetch_contract_poll(poll_id, None, &mut vec![], PlatformVersion::latest())
            .expect("expected to fetch a poll")
            .map(|_| poll_id)
    }

    /// Something the user does without calling code.
    async fn native_transition(&self, dice: &mut Dice) -> Option<StateTransition> {
        let mut kept = self.stored(NOTE);
        kept.retain(|note| note.owner_id() == self.user.id());
        let mut note = (!kept.is_empty()).then(|| kept[dice.below(kept.len())].clone());
        let word = dice.word();
        Some(match dice.below(7) {
            0 | 1 => self.create_note(&word).await.1,
            2 => self.create_pass().await,
            3 => self.create_document(WARE, &word, None).await.1,
            4 => {
                let note = note.as_mut()?;
                note.set("text", word.into());
                note.increment_revision().expect("expected a revision");
                self.replace_note(note.clone()).await
            }
            5 => self.delete_note(note?).await,
            _ => {
                let amount = 1 + dice.below(20) as u64;
                self.purchase(amount, amount * 200).await
            }
        })
    }

    fn turn_to_other(&mut self, other: bool) {
        if other {
            let id = self.contracts[0].id();
            self.turn_to(id);
        }
    }
}

#[tokio::test]
async fn should_go_on_whatever_happens() {
    let seeds: Vec<u64> = std::env::var("CHAINS")
        .map(|seeds| {
            seeds
                .split(',')
                .map(|seed| seed.parse().expect("a seed"))
                .collect()
        })
        .unwrap_or(vec![1, 2, 3]);
    for seed in seeds {
        println!("chain {seed}");
        run_random_chain(seed).await;
    }
}
