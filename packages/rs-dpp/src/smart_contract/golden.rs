//! The JSON of every type clients exchange about smart contracts, in `golden.json`, which the
//! Swift and the Kotlin SDK's tests read too: a change of a shape fails there as well. Run the
//! test with `UPDATE_GOLDEN_FIXTURES=1` to write the file again after a deliberate change.

use super::abi::host::{AfterRetries, OnFailure};
use super::abi::manifest::{
    Callers, Capability, Deposits, Manifest, ManifestV0, Method, Module, Policy, Predicate,
    ReceiptPolicy, TokenDeposits, UpdatePolicy,
};
use super::abi::predicate::DocumentAction;
use super::action::{
    ContractCodeUpload, ContractDeployment, ContractDeposit, ContractMethodCall,
    SmartContractAction,
};
use super::asset::{ContractAmount, ContractAsset, ContractRight};
use super::job::{ContractJob, ContractJobV0};
use super::network_action::{ContractActionObstacle, ContractNetworkAction, ContractTokenRecovery};
use super::outcome::{ContractBalance, SmartContractActionOutcome};
use super::poll::{
    ContractPoll, ContractPollOutcome, ContractPollSubject, ContractPollV0, StoredContractVote,
    StoredContractVoteV0,
};
use super::receipt::{
    ContractCallFailure, ContractCallOutcome, ContractInvocation, ContractReceipt,
    ContractReceiptV0, ReturnedValue,
};
use super::refusal::ContractRequestRefusal;
use super::state::{ContractExecutionState, ContractExecutionStateV0, PendingContractVersion};
use super::version::{ContractVersion, ContractVersionStatus, ContractVersionV0};
use platform_value::{BinaryData, Bytes32, Identifier};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;

const TIME_MS: u64 = 1_800_000_000_000;

fn id(byte: u8) -> Identifier {
    Identifier::new([byte; 32])
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Golden {
    actions: Vec<SmartContractAction>,
    outcomes: Vec<SmartContractActionOutcome>,
    states: Vec<ContractExecutionState>,
    versions: Vec<ContractVersion>,
    receipts: Vec<ContractReceipt>,
    jobs: Vec<ContractJob>,
    polls: Vec<ContractPoll>,
    votes: Vec<StoredContractVote>,
}

fn manifests() -> [Manifest; 3] {
    let deposits = |tokens| Deposits {
        credits: true,
        tokens,
        bucket: "pot".to_string(),
    };
    let manifest = |policy| ManifestV0 {
        abi_version: 1,
        modules: vec![Module {
            name: "game".to_string(),
            code_hash: [1; 32],
            exports: vec!["score".to_string()],
            dependencies: vec!["rules".to_string()],
        }],
        methods: vec![Method {
            name: "game.play".to_string(),
            module: "game".to_string(),
            export: "play".to_string(),
            callers: Callers {
                identities: true,
                contracts: false,
                jobs: true,
            },
            deposits: deposits(TokenDeposits::Listed(vec![[2; 32]])),
            while_frozen: true,
        }],
        predicates: vec![Predicate {
            document_type: "move".to_string(),
            action: DocumentAction::UpdatePrice,
            module: "rules".to_string(),
            export: "legal".to_string(),
            max_units: 500_000,
        }],
        capabilities: vec![Capability::ReadDocuments, Capability::Jobs],
        policy,
    };
    [
        Policy {
            update: UpdatePolicy::Owner,
            notice_ms: 0,
            receipts: ReceiptPolicy::Keep,
            deposits: deposits(TokenDeposits::Any),
        },
        Policy {
            update: UpdatePolicy::OwnerWithContractApproval,
            notice_ms: 86_400_000,
            receipts: ReceiptPolicy::KeepFor(TIME_MS),
            deposits: deposits(TokenDeposits::None),
        },
        Policy {
            update: UpdatePolicy::Never,
            receipts: ReceiptPolicy::Discard,
            ..Default::default()
        },
    ]
    .map(|policy| Manifest::V0(manifest(policy)))
}

fn network_actions() -> Vec<ContractNetworkAction> {
    vec![
        ContractNetworkAction::Freeze,
        ContractNetworkAction::Unfreeze,
        ContractNetworkAction::Wipe,
        ContractNetworkAction::RecoverTokens {
            recovery: ContractTokenRecovery {
                bucket: "pot".to_string(),
                token_id: id(3),
                amount: u64::MAX,
                recipient_id: id(4),
            },
        },
    ]
}

fn actions() -> Vec<SmartContractAction> {
    let credits = ContractAmount {
        asset: ContractAsset::Credits,
        amount: 7,
    };
    let tokens = ContractAmount {
        asset: ContractAsset::Token { token_id: id(3) },
        amount: u64::MAX,
    };
    let [manifest, ..] = manifests();
    let mut actions = vec![
        SmartContractAction::Call(ContractMethodCall {
            method: "game.play".to_string(),
            version: Some(2),
            arguments: BinaryData::new(vec![1, 2, 3]),
            deposits: vec![credits],
            rights: vec![ContractRight::Pull { amount: tokens }],
            max_units: 1_000_000,
            max_fee: u64::MAX,
        }),
        SmartContractAction::Call(ContractMethodCall {
            method: "game.look".to_string(),
            version: None,
            arguments: BinaryData::default(),
            deposits: vec![],
            rights: vec![],
            max_units: 1,
            max_fee: 2,
        }),
        SmartContractAction::StoreCode(ContractCodeUpload {
            modules: vec![BinaryData::new(vec![0, 97, 115, 109])],
        }),
        SmartContractAction::Deploy(ContractDeployment {
            manifest,
            modules: vec![BinaryData::new(vec![0, 97, 115, 109])],
        }),
        SmartContractAction::CancelPendingVersion { version: 2 },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Deprecated,
        },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Unsupported,
        },
        SmartContractAction::CancelJob { job_id: id(5) },
        SmartContractAction::Deposit(ContractDeposit {
            bucket: "pot".to_string(),
            amounts: vec![credits, tokens],
        }),
    ];
    let propose = |network_action| SmartContractAction::ProposeNetworkAction { network_action };
    actions.extend(network_actions().into_iter().map(propose));
    actions
}

fn states() -> Vec<ContractExecutionState> {
    let pending = |activates_at_ms| PendingContractVersion {
        version: 2,
        manifest_hash: Bytes32::new([6; 32]),
        deployed_at_ms: TIME_MS,
        activates_at_ms,
    };
    vec![
        ContractExecutionStateV0 {
            last_version: 2,
            pending: Some(pending(None)),
            ..Default::default()
        }
        .into(),
        ContractExecutionStateV0 {
            active_version: Some(1),
            last_version: 2,
            pending: Some(pending(Some(TIME_MS + 1))),
            notice_ms: 3_600_000,
            frozen_by_contract: true,
            frozen_by_network: true,
            wiped: true,
            approved_manifest: Some(Bytes32::new([6; 32])),
        }
        .into(),
    ]
}

fn versions() -> Vec<ContractVersion> {
    manifests()
        .into_iter()
        .enumerate()
        .map(|(index, manifest)| {
            let deprecated = index > 0;
            ContractVersionV0 {
                manifest,
                deployed_at_ms: TIME_MS,
                activated_at_ms: deprecated.then_some(TIME_MS + 1),
                deprecated,
                unsupported_from_ms: deprecated.then_some(TIME_MS + 2),
            }
            .into()
        })
        .collect()
}

fn receipts() -> Vec<ContractReceipt> {
    let transaction = ContractInvocation::Transaction {
        identity_id: id(1),
        nonce: 9,
    };
    let job = ContractInvocation::Job {
        job_id: id(5),
        run: 3,
        attempt: 1,
    };
    let failed = |failure| (job, ContractCallOutcome::Failed { failure });
    let returned = |returned| (transaction, ContractCallOutcome::Succeeded { returned });
    vec![
        returned(ReturnedValue::Bytes {
            bytes: BinaryData::new(vec![3, 7]),
        }),
        returned(ReturnedValue::Hash {
            length: 5_000,
            sha256: Bytes32::new([8; 32]),
        }),
        failed(ContractCallFailure::OutOfUnits),
        failed(ContractCallFailure::OutOfFee),
        failed(ContractCallFailure::StackOverflow),
        failed(ContractCallFailure::OutOfMemory),
        failed(ContractCallFailure::Trapped),
        failed(ContractCallFailure::Request {
            refusal: ContractRequestRefusal::BalanceTooLow,
        }),
        failed(ContractCallFailure::Rejected {
            contract_id: id(2),
            code: 4,
            message: "not your turn".to_string(),
        }),
        failed(ContractCallFailure::Refused { code: 40_500 }),
        failed(ContractCallFailure::Internal),
    ]
    .into_iter()
    .map(|(invocation, outcome)| {
        ContractReceiptV0 {
            invocation,
            version: 2,
            method: "game.play".to_string(),
            outcome,
            units: 12_345,
            fee: u64::MAX,
            block_height: 77,
            block_time_ms: TIME_MS,
            core_block_height: 1_234,
            expires_at_ms: (invocation == job).then_some(TIME_MS + 1),
        }
        .into()
    })
    .collect()
}

fn jobs() -> Vec<ContractJob> {
    let retry = |then| OnFailure::Retry {
        attempts: 3,
        interval_ms: 60_000,
        then,
    };
    [
        OnFailure::Drop,
        OnFailure::Skip,
        retry(AfterRetries::Drop),
        retry(AfterRetries::Skip),
    ]
    .into_iter()
    .map(|on_failure| {
        let repeats = on_failure != OnFailure::Drop;
        ContractJobV0 {
            target_contract_id: id(2),
            method: "game.tick".to_string(),
            arguments: BinaryData::new(vec![0]),
            planned_for_ms: TIME_MS,
            due_at_ms: TIME_MS + 1,
            period_ms: repeats.then_some(3_600_000),
            payer_bucket: "main".to_string(),
            max_fee: 5,
            on_failure,
            cancel_authority: repeats.then_some(id(1)),
            run: 4,
            attempts: 1,
        }
        .into()
    })
    .collect()
}

fn polls() -> Vec<ContractPoll> {
    let ready = ContractPollSubject::VersionReady {
        version: 2,
        manifest_hash: Bytes32::new([6; 32]),
    };
    let subjects = network_actions()
        .into_iter()
        .map(|action| ContractPollSubject::NetworkAction {
            proposer_id: id(1),
            nonce: 9,
            action,
        });
    let outcomes = [
        ContractPollOutcome::Open,
        ContractPollOutcome::Applied,
        ContractPollOutcome::NotApplicable {
            obstacle: ContractActionObstacle::AlreadyFrozen,
        },
        ContractPollOutcome::NotApplicable {
            obstacle: ContractActionObstacle::Refused { code: 40_500 },
        },
        ContractPollOutcome::Expired,
    ];
    std::iter::once(ready)
        .chain(subjects)
        .zip(outcomes)
        .map(|(subject, outcome)| {
            let closes = matches!(subject, ContractPollSubject::NetworkAction { .. });
            ContractPollV0 {
                contract_id: id(2),
                subject,
                opened_at_ms: TIME_MS,
                closes_at_ms: closes.then_some(TIME_MS + 1),
                in_favour: 40,
                outcome,
            }
            .into()
        })
        .collect()
}

fn votes() -> Vec<StoredContractVote> {
    [(true, 1), (false, 2)]
        .map(|(in_favour, changes)| StoredContractVoteV0 { in_favour, changes }.into())
        .to_vec()
}

fn outcomes() -> Vec<SmartContractActionOutcome> {
    let [state, _] = &states()[..] else {
        panic!("expected two states");
    };
    vec![
        SmartContractActionOutcome::Called {
            receipt_id: id(7),
            receipt: receipts().into_iter().next(),
        },
        SmartContractActionOutcome::Called {
            receipt_id: id(7),
            receipt: None,
        },
        SmartContractActionOutcome::CodeStored {
            hashes: vec![Bytes32::new([6; 32])],
        },
        SmartContractActionOutcome::StateChanged {
            state: state.clone(),
        },
        SmartContractActionOutcome::VersionChanged {
            version: 1,
            info: versions().swap_remove(0),
        },
        SmartContractActionOutcome::JobCancelled { job_id: id(5) },
        SmartContractActionOutcome::Deposited {
            bucket: "pot".to_string(),
            balances: vec![
                ContractBalance {
                    asset: ContractAsset::Credits,
                    balance: u64::MAX,
                },
                ContractBalance {
                    asset: ContractAsset::Token { token_id: id(3) },
                    balance: 5,
                },
            ],
        },
        SmartContractActionOutcome::ActionProposed {
            poll_id: id(8),
            poll: polls().swap_remove(1),
        },
    ]
}

fn assert_round_trips<T: Serialize + DeserializeOwned + PartialEq + Debug>(original: &T) {
    let json = serde_json::to_value(original).expect("expected JSON");
    assert_eq!(
        &serde_json::from_value::<T>(json).expect("expected to read the JSON"),
        original
    );
    let value = platform_value::to_value(original).expect("expected a value");
    assert_eq!(
        &platform_value::from_value::<T>(value).expect("expected to read the value"),
        original
    );
}

#[test]
fn should_write_the_json_every_client_reads() {
    let golden = Golden {
        actions: actions(),
        outcomes: outcomes(),
        states: states(),
        versions: versions(),
        receipts: receipts(),
        jobs: jobs(),
        polls: polls(),
        votes: votes(),
    };
    assert_round_trips(&golden);

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/smart_contract/golden.json"
    );
    let mut json = serde_json::to_string_pretty(&golden).expect("expected JSON");
    json.push('\n');
    if std::env::var("UPDATE_GOLDEN_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(path, json).expect("expected to write the golden file");
        return;
    }
    let written = std::fs::read_to_string(path).expect("expected the golden file");
    assert_eq!(json, written);
}

#[test]
fn should_refuse_an_action_with_a_field_it_does_not_have() {
    for action in actions() {
        let mut json = serde_json::to_value(&action).expect("expected JSON");
        json["deposit"] = serde_json::Value::Null;
        serde_json::from_value::<SmartContractAction>(json).expect_err("expected an error");
    }
}
