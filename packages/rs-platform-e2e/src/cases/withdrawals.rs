use crate::{
    case,
    context::{CaseContext, WriteKind},
    core::utxo::{CoreRpcUtxoSource, UtxoSource},
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
    wait,
};
use anyhow::{bail, ensure, Context, Result};
use dash_sdk::{
    drive::query::{OrderClause, WhereClause, WhereOperator},
    platform::{
        documents::transitions::{
            DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentReplaceTransitionBuilder,
        },
        identity_withdrawals::IdentityWithdrawal,
        transition::{
            broadcast::TypedWaitResult, withdraw_from_identity::WithdrawFromIdentityWithWaitResult,
        },
        DocumentQuery, Fetch, FetchMany,
    },
};
use dpp::{
    consensus::{signature::SignatureError, state::state_error::StateError, ConsensusError},
    dashcore::{consensus::serialize, transaction::TransactionPayload, Address, PrivateKey},
    data_contracts::withdrawals_contract::{
        self,
        v1::document_types::withdrawal::{properties, NAME},
        WithdrawalStatus,
    },
    document::{
        document_methods::DocumentMethodsV0, Document, DocumentV0Getters, DocumentV0Setters,
    },
    identity::{
        accessors::IdentityGettersV0, convert_credits_to_duffs, core_script::CoreScript, Purpose,
        SecurityLevel,
    },
    platform_value::Value,
    prelude::{DataContract, Identifier, Identity},
    state_transition::{
        identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1,
        StateTransition, StateTransitionSigningOptions,
    },
    withdrawal::Pooling,
    ProtocolError,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

// Keep the payout above the processing fee so a fee-only debit fails the balance check.
const PAYOUT_CREDITS: u64 = 500_000_000;
const LISTING_CREDITS: u64 = 2_000_000;
const CORE_FEE_PER_BYTE: u32 = 1;
const SCENARIO_FUNDING: u64 = 2_000_000;
const REFUSAL_FUNDING: u64 = 1_000_000;

pub fn cases() -> Vec<Case> {
    vec![
        scenario(Case {
            steps: &[
                "withdraw",
                "document complete",
                "payout on Core",
                "identity balance fell",
                "delete the completed document",
            ],
            ..case!(
                "withdrawals::should_pay_a_withdrawal_out_on_core",
                Full,
                ["withdrawals#1"],
                payout
            )
        }),
        scenario(Case {
            steps: &[
                "older withdrawal complete",
                "second withdrawal",
                "listed alone by $updatedAt",
                "broadcast soon after",
                "refuse replace",
            ],
            ..case!(
                "withdrawals::should_list_a_new_withdrawal_and_guard_its_document",
                Full,
                ["withdrawals#2", "withdrawals#7"],
                list_and_guard
            )
        }),
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[Funding::AssetLock(REFUSAL_FUNDING)],
            ..case!(
                "withdrawals::should_refuse_a_withdrawal_above_the_balance",
                Full,
                ["withdrawals#3"],
                above_balance
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[Funding::AssetLock(REFUSAL_FUNDING)],
            ..case!(
                "withdrawals::should_refuse_a_withdrawal_signed_with_an_authentication_key",
                Full,
                ["withdrawals#4"],
                authentication_key
            )
        },
    ]
}

fn scenario(case: Case) -> Case {
    Case {
        // Protocol 14 deducts the Core fee from the payout and honors descending update order.
        requires: &[
            Requirement::Faucet,
            Requirement::FastBlocks,
            Requirement::MinProtocol(14),
        ],
        timeout: Duration::from_secs(600),
        core_blocks: 4,
        funding: &[Funding::AssetLock(SCENARIO_FUNDING)],
        ..case
    }
}

fn fresh_address(ctx: &CaseContext) -> Result<Address> {
    let network = ctx.e2e().config.network.core();
    let key = PrivateKey::from_byte_array(&rand::random(), network)?;
    Ok(Address::p2pkh(&key.public_key(), network))
}

async fn withdraw(
    ctx: &CaseContext,
    owner: &TestIdentity,
    amount: u64,
) -> Result<(Address, TypedWaitResult<u64>)> {
    let address = fresh_address(ctx)?;
    ctx.permit_broadcast()?;
    let waited = owner
        .identity
        .withdraw_with_wait_result(
            &ctx.e2e().sdk,
            Some(address.clone()),
            amount,
            Some(CORE_FEE_PER_BYTE),
            Some(&owner.keys[3].0),
            owner.signer.clone(),
            None,
        )
        .await?;
    ctx.accept(&waited, WriteKind::Withdrawal)?;
    Ok((address, waited))
}

fn listing(contract: &Arc<DataContract>, owner: Identifier) -> Result<DocumentQuery> {
    Ok(DocumentQuery::new(contract.clone(), NAME)?
        .with_where(WhereClause {
            field: properties::OWNER_ID.into(),
            operator: WhereOperator::Equal,
            value: owner.into(),
        })
        .with_order_by(OrderClause {
            field: properties::UPDATED_AT.into(),
            ascending: false,
        }))
}

fn read(ctx: &CaseContext, document: &Document) -> Result<IdentityWithdrawal> {
    Ok(IdentityWithdrawal::try_from_document(
        document,
        ctx.e2e().config.network.core(),
    )?)
}

async fn first_complete(ctx: &CaseContext, query: &DocumentQuery) -> Result<(Document, u64)> {
    let timeout = Duration::from_secs(360 + 3 * u64::from(ctx.e2e().facts.core_block_seconds));
    wait::until(
        "first withdrawal COMPLETE",
        timeout,
        Duration::from_secs(1),
        || async {
            let (docs, metadata) =
                Document::fetch_many_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
            ensure!(
                docs.len() == 1,
                "Expected one withdrawal, got {}",
                docs.len()
            );
            let doc = docs
                .into_values()
                .next()
                .flatten()
                .context("Missing withdrawal")?;
            let status = read(ctx, &doc)?.status;
            ensure!(
                status == WithdrawalStatus::COMPLETE,
                "Withdrawal {status} at height {}",
                metadata.height
            );
            Ok(Some((doc, metadata.time_ms)))
        },
    )
    .await
}

async fn contract(ctx: &CaseContext) -> Result<Arc<DataContract>> {
    ctx.e2e()
        .sdk
        .fetch_system_data_contract(withdrawals_contract::ID)
        .await?
        .context("Missing withdrawals contract")
}

async fn payout(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("withdraw")?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx.new_identity(SCENARIO_FUNDING).await?;
    let id = owner.identity.id();
    let contract = contract(&ctx).await?;
    let (address, waited) = withdraw(&ctx, &owner, PAYOUT_CREDITS).await?;

    ctx.step("document complete")?;
    let (doc, _) = first_complete(&ctx, &listing(&contract, id)?).await?;
    let row = read(&ctx, &doc)?;
    ensure!(
        row.owner_id == id
            && row.destination.as_ref() == Some(&address)
            && row.amount == PAYOUT_CREDITS
            && row.core_fee_per_byte == CORE_FEE_PER_BYTE,
        "Completed withdrawal differs from request: {row:?}"
    );

    ctx.step("payout on Core")?;
    check_payout(&ctx, &address, &row).await?;

    ctx.step("identity balance fell")?;
    check_debit(owner.identity.balance(), waited.value)?;
    ctx.eventually("withdrawal balance", || async {
        let (current, meta) = Identity::fetch_with_metadata(sdk, id, None).await?;
        Ok(
            current
                .filter(|i| meta.height >= waited.metadata.height && i.balance() == waited.value),
        )
    })
    .await?;

    ctx.step("delete the completed document")?;
    let delete =
        DocumentDeleteTransitionBuilder::from_document(contract.clone(), NAME.into(), &doc);
    ctx.permit_broadcast()?;
    let result = sdk
        .document_delete_with_wait_result(delete, &owner.keys[1].0, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentDelete)?;
    let DocumentDeleteResult::Deleted(deleted) = result.value;
    ensure!(deleted == doc.id(), "Deleted a different withdrawal");
    let by_id = DocumentQuery::new(contract, NAME)?.with_document_id(doc.id_ref());
    ctx.eventually("completed withdrawal absent by id", || async {
        let (found, meta) = Document::fetch_with_metadata(sdk, by_id.clone(), None).await?;
        Ok((meta.height >= result.metadata.height && found.is_none()).then_some(()))
    })
    .await
}

fn check_debit(before: u64, after: u64) -> Result<()> {
    let debit = before
        .checked_sub(after)
        .context("Balance increased after withdrawal")?;
    // If the fee reaches the payout, a fee-only debit could pass the lower bound.
    let upper_bound = 2 * PAYOUT_CREDITS;
    ensure!(
        debit > PAYOUT_CREDITS && debit < upper_bound,
        "Debited {debit} credits, expected more than {PAYOUT_CREDITS} and less than {upper_bound}"
    );
    Ok(())
}

async fn check_payout(
    ctx: &CaseContext,
    address: &Address,
    row: &IdentityWithdrawal,
) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let source = CoreRpcUtxoSource {
        rpc: ctx
            .e2e()
            .config
            .core_rpc
            .as_ref()
            .context("Missing Core UTXO source")?,
        sdk,
    };
    let coins = ctx
        .eventually("confirmed withdrawal output", || async {
            let coins = source.confirmed(address).await?;
            Ok((!coins.is_empty()).then_some(coins))
        })
        .await?;
    let [coin] = coins.as_slice() else {
        bail!("Expected one payout at {address}, got {}", coins.len());
    };
    let txid = coin.outpoint.txid.to_string();
    let tx = ctx
        .eventually("asset unlock on DAPI", || async {
            Ok(sdk.get_transaction(&txid).await?)
        })
        .await?
        .transaction;
    let Some(TransactionPayload::AssetUnlockPayloadType(payload)) = &tx.special_transaction_payload
    else {
        bail!("Payout {txid} is not an asset unlock");
    };
    ensure!(
        row.transaction_index == Some(payload.base.index),
        "Asset unlock index differs from withdrawal"
    );
    let [output] = tx.output.as_slice() else {
        bail!("Expected one asset unlock output, got {}", tx.output.len());
    };
    ensure!(
        tx.txid() == coin.outpoint.txid
            && coin.outpoint.vout == 0
            && output.script_pubkey == address.script_pubkey()
            && coin.script_pubkey == output.script_pubkey
            && output.value == coin.value
            && output.value > 0,
        "Payout output differs from the confirmed UTXO at {address}"
    );
    check_fee(output.value, payload.base.fee, serialize(&tx).len())
}

fn check_fee(output: u64, payload_fee: u32, size: usize) -> Result<()> {
    let fee = convert_credits_to_duffs(PAYOUT_CREDITS)?
        .checked_sub(output)
        .context("Payout exceeds withdrawal")?;
    let expected = u64::from(CORE_FEE_PER_BYTE) * size as u64;
    ensure!(
        fee == u64::from(payload_fee) && fee == expected,
        "Deducted {fee} duffs, asset unlock fee {payload_fee}, expected {expected}"
    );
    Ok(())
}

const WINDOW_BLOCKS: u64 = 20;
const WINDOW_TIMEOUT: Duration = Duration::from_secs(180);

struct BroadcastWindow {
    height: u64,
    weak: bool,
}

impl BroadcastWindow {
    fn from_wait(waited: &TypedWaitResult<u64>) -> Self {
        let inclusion = waited.receipt.map(|r| r.block_height);
        Self {
            height: inclusion.unwrap_or(waited.metadata.height),
            weak: inclusion.is_none(),
        }
    }

    fn observed_after(&self, observations: &[(u64, WithdrawalStatus)]) -> Option<u64> {
        observations
            .iter()
            .filter(|(_, status)| {
                matches!(
                    status,
                    WithdrawalStatus::BROADCASTED | WithdrawalStatus::COMPLETE
                )
            })
            .filter_map(|(height, _)| height.checked_sub(self.height))
            .min()
            .filter(|distance| *distance <= WINDOW_BLOCKS)
    }
}

// Use each listing as evidence too. Polling by id alone can miss a short-lived status.
async fn broadcast_soon_after(
    ctx: &CaseContext,
    query: DocumentQuery,
    window: BroadcastWindow,
    initial: [(u64, WithdrawalStatus); 2],
    started: Instant,
) -> Result<()> {
    if window.weak {
        // The affected-state withdrawal is already counted by CaseContext::accept.
        ensure!(
            ctx.e2e().facts.protocol_version < 16,
            "Missing withdrawal receipt"
        );
        tracing::warn!(
            height = window.height,
            "Weak broadcast window measured from the wait snapshot"
        );
    }
    let finished = |seen: &[(u64, WithdrawalStatus)]| {
        window.observed_after(seen).is_some()
            || seen
                .iter()
                .any(|(height, _)| *height > window.height.saturating_add(WINDOW_BLOCKS))
    };
    let observations = Mutex::new(initial.to_vec());
    let missed = || {
        format!(
            "Missed broadcast window from {}: {:?}",
            window.height,
            observations.lock().unwrap()
        )
    };
    if !finished(&initial) {
        wait::until(
            "withdrawal broadcast",
            WINDOW_TIMEOUT.saturating_sub(started.elapsed()),
            Duration::from_millis(500),
            || async {
                let (doc, meta) =
                    Document::fetch_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
                let status = read(ctx, &doc.context("Second withdrawal absent")?)?.status;
                let mut seen = observations.lock().unwrap();
                seen.push((meta.height, status));
                Ok(finished(&seen).then_some(()))
            },
        )
        .await
        .with_context(missed)?;
    }
    let seen = observations.into_inner().unwrap();
    let distance = window
        .observed_after(&seen)
        .with_context(|| format!("Missed broadcast window from {}: {seen:?}", window.height))?;
    println!(
        "Withdrawal broadcast observed {distance} blocks after height {} (weak={}): {seen:?}",
        window.height, window.weak
    );
    Ok(())
}

async fn listed(
    ctx: &CaseContext,
    query: &DocumentQuery,
    min_height: u64,
) -> Result<(Vec<IdentityWithdrawal>, u64)> {
    let (docs, height) = ctx
        .eventually("withdrawals at or after inclusion", || async {
            let (docs, meta) =
                Document::fetch_many_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
            Ok((meta.height >= min_height).then_some((docs, meta.height)))
        })
        .await?;
    let rows = docs
        .values()
        .map(|doc| read(ctx, doc.as_ref().context("Missing withdrawal row")?))
        .collect::<Result<_>>()?;
    Ok((rows, height))
}

async fn list_and_guard(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("older withdrawal complete")?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx.new_identity(SCENARIO_FUNDING).await?;
    let id = owner.identity.id();
    let contract = contract(&ctx).await?;
    let all = listing(&contract, id)?;
    withdraw(&ctx, &owner, LISTING_CREDITS).await?;
    let (older, cutoff) = first_complete(&ctx, &all).await?;
    ensure!(
        older.owner_id() == id && older.updated_at().is_some_and(|t| t <= cutoff),
        "Older withdrawal does not precede the query bound"
    );

    ctx.step("second withdrawal")?;
    let (address, waited) = withdraw(&ctx, &owner, LISTING_CREDITS).await?;
    let started = Instant::now();
    let window = BroadcastWindow::from_wait(&waited);

    ctx.step("listed alone by $updatedAt")?;
    let recent = all.clone().with_where(WhereClause {
        field: properties::UPDATED_AT.into(),
        operator: WhereOperator::GreaterThan,
        value: Value::U64(cutoff),
    });
    let (bounded, height) = listed(&ctx, &recent, window.height).await?;
    let [second] = bounded.as_slice() else {
        bail!("Expected only the second withdrawal after {cutoff}, got {bounded:?}");
    };
    ensure!(
        second.id != older.id()
            && second.owner_id == id
            && second.updated_at > cutoff
            && second.destination.as_ref() == Some(&address),
        "Wrong recent withdrawal: {second:?}"
    );
    let (unbounded, full_height) = listed(&ctx, &all, window.height).await?;
    let [newest, oldest] = unbounded.as_slice() else {
        bail!("Expected two withdrawals, got {unbounded:?}");
    };
    ensure!(
        newest.id == second.id && oldest.id == older.id() && newest.updated_at > oldest.updated_at,
        "Withdrawals out of order: {unbounded:?}"
    );

    ctx.step("broadcast soon after")?;
    let by_id = DocumentQuery::new(contract.clone(), NAME)?;
    broadcast_soon_after(
        &ctx,
        by_id.clone().with_document_id(&second.id),
        window,
        [(height, second.status), (full_height, newest.status)],
        started,
    )
    .await?;

    ctx.step("refuse replace")?;
    // Platform raises the revision during status changes. Only a completed
    // document can reach the replace trigger without racing those updates.
    let query = by_id.with_document_id(older.id_ref());
    let mut target = ctx
        .eventually("completed withdrawal by id", || async {
            let (doc, meta) = Document::fetch_with_metadata(sdk, query.clone(), None).await?;
            Ok(doc.filter(|_| meta.height >= full_height))
        })
        .await?;
    ensure!(
        target.id() == older.id() && read(&ctx, &target)?.status == WithdrawalStatus::COMPLETE,
        "Replace target is not the completed withdrawal"
    );
    prepare_replace(&mut target)?;
    let transition = DocumentReplaceTransitionBuilder::new(contract, NAME.into(), target)
        .sign(sdk, &owner.keys[1].0, &owner.signer, sdk.version())
        .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(40500)?
        .expect_message_containing("Action is not allowed")?;
    Ok(())
}

fn prepare_replace(target: &mut Document) -> Result<()> {
    target.set_u8(properties::STATUS, WithdrawalStatus::QUEUED.into());
    // Drive numbers withdrawals from zero, but the replacement schema requires at least one.
    // Use a valid index so even the first withdrawal reaches the reject trigger.
    target.set_u64(properties::TRANSACTION_INDEX, 1);
    target.increment_revision()?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Probe {
    AboveBalance,
    AuthenticationKey,
}

async fn signed_withdrawal(
    owner: &TestIdentity,
    script: CoreScript,
    nonce: u64,
    probe: Probe,
) -> Result<StateTransition> {
    let balance = owner.identity.balance();
    let (key, amount) = match probe {
        Probe::AuthenticationKey => (&owner.keys[1].0, balance / 2),
        Probe::AboveBalance => (
            &owner.keys[3].0,
            balance
                .checked_mul(2)
                .context("Withdrawal amount overflow")?,
        ),
    };
    let mut transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: owner.identity.id(),
        amount,
        core_fee_per_byte: CORE_FEE_PER_BYTE,
        pooling: Pooling::Never,
        output_script: Some(script),
        nonce,
        ..Default::default()
    }
    .into();
    transition
        .sign_external_with_options(
            key,
            &owner.signer,
            None::<fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>>,
            StateTransitionSigningOptions {
                allow_signing_with_any_purpose: matches!(probe, Probe::AuthenticationKey),
                ..Default::default()
            },
        )
        .await?;
    Ok(transition)
}

async fn above_balance(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(REFUSAL_FUNDING).await?;
    let id = owner.identity.id();
    let transition = signed_withdrawal(
        &owner,
        CoreScript::new(fresh_address(&ctx)?.script_pubkey()),
        ctx.next_identity_nonce(id).await?,
        Probe::AboveBalance,
    )
    .await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission).await?;
    refused.expect_code(40210)?;
    ensure!(
        matches!(&refused.cause, ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) if e.identity_id() == &id),
        "Wrong node-reported sender: {:?}",
        refused.cause
    );
    Ok(())
}

async fn authentication_key(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(REFUSAL_FUNDING).await?;
    let transition = signed_withdrawal(
        &owner,
        CoreScript::new(fresh_address(&ctx)?.script_pubkey()),
        ctx.next_identity_nonce(owner.identity.id()).await?,
        Probe::AuthenticationKey,
    )
    .await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission).await?;
    refused.expect_code(20011)?;
    ensure!(
        matches!(&refused.cause, ConsensusError::SignatureError(SignatureError::InvalidSignaturePublicKeyPurposeError(e))
        if e.public_key_purpose() == Purpose::AUTHENTICATION && e.allowed_key_purposes().as_slice() == [Purpose::TRANSFER, Purpose::OWNER]),
        "Unexpected node-reported key purpose: {:?}",
        refused.cause
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::offline,
        identity::{key_set, signer},
        runner::RunOptions,
    };
    use dash_sdk::platform::transition::{
        batch::VerifiedTransactionReceipt, broadcast::StateBeforeBlockVerification,
    };
    use dpp::{
        document::DocumentV0,
        identity::IdentityV0,
        native_bls::NativeBlsModule,
        state_transition::{
            identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0,
            proof_result::StateTransitionProofGuarantee::AffectedState,
        },
        version::PlatformVersion,
    };
    use rand::{rngs::StdRng, SeedableRng};
    use WithdrawalStatus::{BROADCASTED, COMPLETE, POOLED, QUEUED};

    #[test]
    fn should_prepare_a_schema_valid_index_even_for_the_first_withdrawal() -> Result<()> {
        let mut target: Document = DocumentV0 {
            revision: Some(4),
            ..Default::default()
        }
        .into();
        target.set_u8(properties::STATUS, COMPLETE.into());
        target.set_u64(properties::TRANSACTION_INDEX, 0);
        prepare_replace(&mut target)?;
        let schema = withdrawals_contract::load_documents_schemas(PlatformVersion::latest())?;
        let minimum = schema[NAME]["properties"][properties::TRANSACTION_INDEX]["minimum"]
            .as_u64()
            .unwrap();
        assert_eq!(
            target.get(properties::TRANSACTION_INDEX),
            Some(&Value::U64(minimum))
        );
        assert_eq!(
            target.get(properties::STATUS),
            Some(&Value::U8(QUEUED.into()))
        );
        assert_eq!(target.revision(), Some(5));
        Ok(())
    }

    #[test]
    fn should_require_a_withdrawal_debit_strictly_between_one_and_two_payouts() {
        let before = 1_500_000_000;
        let processing_fee = 234_069_750;
        assert!(check_debit(before, before - processing_fee).is_err());
        assert!(check_debit(before, before - PAYOUT_CREDITS).is_err());
        assert!(check_debit(before, before + 1).is_err());
        assert!(check_debit(before, before - PAYOUT_CREDITS - processing_fee).is_ok());
        assert!(check_debit(before, before - PAYOUT_CREDITS - 1).is_ok());
        assert!(check_debit(before, before - 2 * PAYOUT_CREDITS + 1).is_ok());
        assert!(check_debit(before, before - 2 * PAYOUT_CREDITS).is_err());
        assert!(check_debit(before, before - 2 * PAYOUT_CREDITS - 1).is_err());
    }

    #[test]
    fn should_require_the_requested_core_fee_even_when_the_payload_agrees() {
        let duffs = convert_credits_to_duffs(PAYOUT_CREDITS).unwrap();
        assert!(check_fee(duffs - 190, 190, 190).is_ok());
        assert!(check_fee(duffs, 0, 190).is_err());
        assert!(check_fee(duffs - 191, 191, 190).is_err());
        assert!(check_fee(duffs - 190, 189, 190).is_err());
    }

    #[test]
    fn should_gate_the_payout_and_listing_on_protocol_14() {
        let scenarios = [
            "withdrawals::should_pay_a_withdrawal_out_on_core",
            "withdrawals::should_list_a_new_withdrawal_and_guard_its_document",
        ];
        let mut found = 0;
        for case in cases() {
            let scenario = scenarios.contains(&case.name);
            found += usize::from(scenario);
            for requirement in [Requirement::MinProtocol(14), Requirement::FastBlocks] {
                assert_eq!(
                    case.requires.contains(&requirement),
                    scenario,
                    "{} {requirement:?}",
                    case.name
                );
            }
        }
        assert_eq!(found, scenarios.len());
    }

    #[test]
    fn should_require_evidence_of_broadcast_within_twenty_blocks() {
        let window = BroadcastWindow {
            height: 100,
            weak: false,
        };
        assert_eq!(window.observed_after(&[]), None);
        assert_eq!(
            window.observed_after(&[(100, QUEUED), (125, COMPLETE)]),
            None
        );
        assert_eq!(window.observed_after(&[(103, BROADCASTED)]), Some(3));
        assert_eq!(
            window.observed_after(&[(102, POOLED), (104, COMPLETE)]),
            Some(4)
        );
        assert_eq!(
            window.observed_after(&[(120, BROADCASTED), (125, COMPLETE)]),
            Some(20)
        );
        assert_eq!(window.observed_after(&[(121, COMPLETE)]), None);
        // Nodes answer at different heights, so the order of observations is not
        // the order of blocks.
        assert_eq!(
            window.observed_after(&[(99, COMPLETE), (103, BROADCASTED)]),
            Some(3)
        );
        assert_eq!(
            window.observed_after(&[(125, COMPLETE), (104, BROADCASTED)]),
            Some(4)
        );
    }

    #[test]
    fn should_start_at_inclusion_and_mark_only_the_snapshot_fallback_weak() {
        let observations = [(125, COMPLETE)];
        let mut waited = TypedWaitResult {
            value: 0,
            guarantee: AffectedState,
            owner_balance: None,
            metadata: Default::default(),
            receipt: Some(VerifiedTransactionReceipt {
                block_height: 100,
                code: 0,
                gas_used: 1,
            }),
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        };
        waited.metadata.height = 115;
        let proved = BroadcastWindow::from_wait(&waited);
        assert!(!proved.weak);
        assert_eq!(proved.observed_after(&observations), None);
        waited.receipt = None;
        let ctx = CaseContext::new(offline(15), cases()[1], &RunOptions::default());
        ctx.accept(&waited, WriteKind::Withdrawal).unwrap();
        assert_eq!(ctx.weak_writes(), 1);
        let fallback = BroadcastWindow::from_wait(&waited);
        assert!(fallback.weak);
        assert_eq!(fallback.observed_after(&observations), Some(10));
    }

    #[tokio::test]
    async fn should_sign_both_admission_probes_with_the_requested_key() -> Result<()> {
        for version in [PlatformVersion::get(15)?, PlatformVersion::latest()] {
            let mut rng = StdRng::seed_from_u64(504);
            let keys = key_set(&mut rng, version)?;
            let owner = TestIdentity {
                identity: IdentityV0 {
                    id: Identifier::new([7; 32]),
                    balance: 400_000_000,
                    ..Default::default()
                }
                .into(),
                signer: signer(&keys),
                keys,
            };
            for (probe, id, amount) in [
                (Probe::AuthenticationKey, 1, 200_000_000),
                (Probe::AboveBalance, 3, 800_000_000),
            ] {
                let signed =
                    signed_withdrawal(&owner, CoreScript::random_p2pkh(&mut rng), 1, probe).await?;
                let StateTransition::IdentityCreditWithdrawal(withdrawal) = &signed else {
                    panic!("Expected a withdrawal");
                };
                assert_eq!(withdrawal.amount(), amount);
                assert_eq!(signed.signature_public_key_id(), Some(id));
                signed.verify_identity_signed_signature(
                    &owner.keys[id as usize].0,
                    &NativeBlsModule,
                    version,
                )?;
            }
        }
        Ok(())
    }
}
