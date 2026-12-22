use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::smart_contract_query::{SmartContractDriveQuery, SmartContractQueryResult};
use crate::verify::RootHash;
use dpp::balances::credits::TokenAmount;
use dpp::identifier::Identifier;
use dpp::platform_value::Bytes32;
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::asset::ContractAsset;
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::outcome::{ContractBalance, SmartContractActionOutcome};
use dpp::smart_contract::poll::ContractPollSubject;
use dpp::smart_contract::receipt::ContractInvocation;
use dpp::smart_contract::version::ContractVersionStatus;
use dpp::smart_contract::{manifest_hash, module_hash};
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::{
    SmartContractAction, SmartContractTransition,
};
use dpp::state_transition::StateTransitionOwned;
use dpp::version::PlatformVersion;
use grovedb::PathQuery;
use std::collections::{BTreeMap, BTreeSet};

/// The query that proves what a smart contract transition left.
pub(crate) fn smart_contract_execution_path_query(
    transition: &SmartContractTransition,
    platform_version: &PlatformVersion,
) -> Result<PathQuery, Error> {
    let query = execution_query(transition)?.construct_path_query(platform_version)?;
    let SmartContractAction::Deposit(deposit) = transition.action() else {
        return Ok(query);
    };
    let tokens = deposited_tokens(deposit);
    if tokens.is_empty() {
        return Ok(query);
    }
    let holder_id = token_holder_id(transition.data_contract_id(), &deposit.bucket);
    let mut token_query =
        Drive::token_balances_for_identity_id_query(&tokens, holder_id.to_buffer());
    token_query.query.limit = None;
    PathQuery::merge(
        vec![&query, &token_query],
        &platform_version.drive.grove_version,
    )
    .map_err(Error::from)
}

/// Verifies what a smart contract transition left.
///
/// # Returns
/// The root hash the proof leads to and what is left. A proof that shows the transition did not
/// execute, or that something undid it since, is an error. So is one of a call without a receipt:
/// a contract may keep none, and only the block that holds the transition tells. A version is seen
/// while it waits. What the amounts of a deposit were added to, whether a cancelled job was ever
/// there and which of several transitions with the same effect had it is not in the state.
pub(crate) fn verify_smart_contract_execution(
    proof: &[u8],
    transition: &SmartContractTransition,
    platform_version: &PlatformVersion,
) -> Result<(RootHash, SmartContractActionOutcome), Error> {
    let contract_id = transition.data_contract_id();
    let action = transition.action();
    let not_executed = || {
        Error::Proof(ProofError::IncorrectProof(format!(
            "proof of state transition execution does not show the {action} on contract {contract_id}"
        )))
    };
    let query = execution_query(transition)?;

    if let SmartContractAction::Deposit(deposit) = action {
        let (root_hash, balances) =
            verify_deposit(proof, contract_id, deposit, &query, platform_version)?;
        return Ok((
            root_hash,
            SmartContractActionOutcome::Deposited {
                bucket: deposit.bucket.clone(),
                balances,
            },
        ));
    }

    let (root_hash, answer) = query.verify_proof(proof, platform_version)?;
    let outcome = match (action, answer) {
        (SmartContractAction::Call(_), SmartContractQueryResult::Receipts(receipts)) => {
            let (receipt_id, receipt) = receipts.into_iter().next().ok_or_else(not_executed)?;
            SmartContractActionOutcome::Called {
                receipt_id,
                receipt,
            }
        }
        (SmartContractAction::StoreCode(_), SmartContractQueryResult::Modules(modules)) => {
            if modules.values().any(Option::is_none) {
                return Err(not_executed());
            }
            SmartContractActionOutcome::CodeStored {
                hashes: modules.into_keys().collect(),
            }
        }
        (SmartContractAction::Deploy(deployment), SmartContractQueryResult::State(state)) => {
            let state = state.ok_or_else(not_executed)?;
            let deployed = manifest_hash(&deployment.manifest)?;
            let pending = state.v0().pending.as_ref();
            if pending.is_none_or(|pending| pending.manifest_hash != deployed) {
                return Err(not_executed());
            }
            SmartContractActionOutcome::StateChanged { state }
        }
        (
            SmartContractAction::CancelPendingVersion { version },
            SmartContractQueryResult::State(state),
        ) => {
            let state = state.ok_or_else(not_executed)?;
            let v0 = state.v0();
            let pending = v0.pending.as_ref().map(|pending| pending.version);
            let was_deployed = *version <= v0.last_version;
            if !was_deployed || [pending, v0.active_version].contains(&Some(*version)) {
                return Err(not_executed());
            }
            SmartContractActionOutcome::StateChanged { state }
        }
        (
            SmartContractAction::SetVersionStatus { version, status },
            SmartContractQueryResult::Versions(versions),
        ) => {
            let (number, info) = versions.into_iter().next().ok_or_else(not_executed)?;
            let is_unsupported = info.v0().unsupported_from_ms.is_some();
            let has_status = match status {
                ContractVersionStatus::Deprecated => info.v0().deprecated || is_unsupported,
                ContractVersionStatus::Unsupported => is_unsupported,
            };
            if number != *version || !has_status {
                return Err(not_executed());
            }
            SmartContractActionOutcome::VersionChanged {
                version: number,
                info,
            }
        }
        (SmartContractAction::CancelJob { job_id }, SmartContractQueryResult::Job(None)) => {
            SmartContractActionOutcome::JobCancelled { job_id: *job_id }
        }
        (
            SmartContractAction::ProposeNetworkAction { .. },
            SmartContractQueryResult::Polls(polls),
        ) => {
            let (poll_id, poll) = polls.into_iter().next().ok_or_else(not_executed)?;
            SmartContractActionOutcome::ActionProposed {
                poll_id,
                poll: poll.ok_or_else(not_executed)?,
            }
        }
        _ => return Err(not_executed()),
    };
    Ok((root_hash, outcome))
}

/// What is asked to see that the transition executed. A deposit of tokens is seen in their
/// balances beside.
fn execution_query(transition: &SmartContractTransition) -> Result<SmartContractDriveQuery, Error> {
    let contract_id = transition.data_contract_id();
    let signer_id = transition.owner_id();
    let nonce = transition.identity_contract_nonce();
    let query = match transition.action() {
        SmartContractAction::Call(_) => {
            let invocation = ContractInvocation::Transaction {
                identity_id: signer_id,
                nonce,
            };
            SmartContractDriveQuery::Receipts {
                contract_id,
                receipt_ids: vec![invocation.receipt_id(contract_id)],
            }
        }
        SmartContractAction::StoreCode(upload) => SmartContractDriveQuery::Modules {
            contract_id,
            code_hashes: upload
                .modules
                .iter()
                .map(|module| Bytes32::new(module_hash(module.as_slice())))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        },
        SmartContractAction::Deploy(_) | SmartContractAction::CancelPendingVersion { .. } => {
            SmartContractDriveQuery::State { contract_id }
        }
        // The version, as the first after the one before it: no version has the number 0.
        SmartContractAction::SetVersionStatus { version, .. } => {
            SmartContractDriveQuery::Versions {
                contract_id,
                start_after: version.checked_sub(1),
                limit: 1,
            }
        }
        SmartContractAction::CancelJob { job_id } => SmartContractDriveQuery::Job {
            contract_id,
            job_id: *job_id,
        },
        SmartContractAction::Deposit(deposit) => SmartContractDriveQuery::Credits {
            contract_id,
            buckets: vec![deposit.bucket.clone()],
        },
        SmartContractAction::ProposeNetworkAction { network_action } => {
            let subject = ContractPollSubject::NetworkAction {
                proposer_id: signer_id,
                nonce,
                action: network_action.clone(),
            };
            SmartContractDriveQuery::Polls {
                poll_ids: vec![subject.poll_id(contract_id)?],
            }
        }
    };
    Ok(query)
}

fn deposited_tokens(deposit: &ContractDeposit) -> Vec<[u8; 32]> {
    deposit
        .amounts
        .iter()
        .filter_map(|amount| match amount.asset {
            ContractAsset::Credits => None,
            ContractAsset::Token { token_id } => Some(token_id.to_buffer()),
        })
        .collect()
}

/// Verifies what the bucket holds of each asset it was given: the credits and the balances of
/// the tokens are parts of one proof, read from one state.
fn verify_deposit(
    proof: &[u8],
    contract_id: Identifier,
    deposit: &ContractDeposit,
    credits_query: &SmartContractDriveQuery,
    platform_version: &PlatformVersion,
) -> Result<(RootHash, Vec<ContractBalance>), Error> {
    let corrupted = |reason: &str| Error::Proof(ProofError::CorruptedProof(reason.to_string()));
    let tokens = deposited_tokens(deposit);
    let (root_hash, answer) = if tokens.is_empty() {
        credits_query.verify_proof(proof, platform_version)?
    } else {
        credits_query.verify_proof_part(proof, platform_version)?
    };
    let SmartContractQueryResult::Credits(credits) = answer else {
        return Err(corrupted(
            "the proof of a deposit does not show what the bucket holds",
        ));
    };
    let token_balances: BTreeMap<Identifier, Option<TokenAmount>> = if tokens.is_empty() {
        BTreeMap::new()
    } else {
        let holder_id = token_holder_id(contract_id, &deposit.bucket);
        let (tokens_root_hash, balances) = Drive::verify_token_balances_for_identity_id(
            proof,
            &tokens,
            holder_id.to_buffer(),
            true,
            platform_version,
        )?;
        if tokens_root_hash != root_hash {
            return Err(corrupted(
                "the credits and the tokens of a deposit proof are read from different states",
            ));
        }
        balances
    };
    let balances = deposit
        .amounts
        .iter()
        .map(|amount| {
            let balance = match amount.asset {
                ContractAsset::Credits => credits.get(&deposit.bucket).copied(),
                ContractAsset::Token { token_id } => {
                    token_balances.get(&token_id).copied().flatten()
                }
            };
            balance
                .map(|balance| ContractBalance {
                    asset: amount.asset,
                    balance,
                })
                .ok_or_else(|| {
                    Error::Proof(ProofError::IncorrectProof(format!(
                        "proof of state transition execution does not show {} in bucket {} of contract {contract_id}",
                        amount.asset, deposit.bucket
                    )))
                })
        })
        .collect::<Result<_, _>>()?;
    Ok((root_hash, balances))
}
