//! Identity-signed deposits into a token's shielded pool (shield, direct purchase, and mint).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
use dash_sdk::Sdk;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::shielded::builder::{
    build_token_direct_purchase_to_pool_transition, build_token_mint_to_pool_transition,
    build_token_shield_transition, OrchardProver,
};
use dpp::shielded::compute_shielded_verification_fee;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::keys::AccountViewingKeys;
use super::operations::{
    broadcast_shielded_spend_classified, default_orchard_address,
    fetch_shielded_pool_token_contract, identity_nonce_proves_unused,
    map_shield_from_identity_build_error, SpendResultWait,
};
use super::sql_helpers::{from_sql_u64, to_sql_u64};
use super::token_pool::{
    col, col_opt_u64, col_u64, exec, insert_watch, read_rows, storage, with_pool,
    ShieldedTokenPoolWatch, TokenPoolConnection, WalletResult,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

const TOKEN_SHIELD_OPERATION: &str = "token shield from identity";
const TOKEN_PURCHASE_TO_POOL_OPERATION: &str = "token purchase to pool from identity";
const TOKEN_MINT_TO_POOL_OPERATION: &str = "token mint to pool from identity";
const DEPOSIT_NUM_ACTIONS: usize = 2;

/// Minimum protocol version required for batch token transitions touching a shielded pool.
pub(super) fn token_pool_batch_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: "broadcast_state_transition",
        feature: Some("token shielded pool batch transitions"),
    }
}

/// Identity depositing into one token's shielded pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenPoolDepositor {
    pub wallet_id: WalletId,
    pub identity_id: Identifier,
    pub data_contract_id: Identifier,
    pub token_contract_position: TokenContractPosition,
}

impl TokenPoolDepositor {
    pub(crate) fn token_id(&self) -> Identifier {
        let cid = self.data_contract_id.to_buffer();
        Identifier::from(calculate_token_id(&cid, self.token_contract_position))
    }

    fn watch(&self) -> ShieldedTokenPoolWatch {
        ShieldedTokenPoolWatch {
            token_id: self.token_id(),
            data_contract_id: self.data_contract_id,
            token_contract_position: self.token_contract_position,
        }
    }
}

/// Minimum credit balance consensus requires for a single-transition batch carrying `num_actions`.
pub(super) fn token_pool_batch_credit_floor(
    num_actions: usize,
    pv: &PlatformVersion,
) -> WalletResult<Credits> {
    let fee = compute_shielded_verification_fee(num_actions, pv).map_err(|e| {
        PlatformWalletError::ShieldedBuildError(format!("compute token pool batch fee: {e}"))
    })?;
    Ok(pv
        .fee_version
        .state_transition_min_fees
        .document_batch_sub_transition
        .saturating_add(fee))
}

/// Verify protocol activation, token pool availability, caller admission, and record a watch.
pub(super) async fn ensure_pool_watched<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    wallet_id: WalletId,
    watch: &ShieldedTokenPoolWatch,
    admit: impl FnOnce(&DataContract) -> WalletResult<()>,
) -> WalletResult<()> {
    sdk.ensure_protocol_requirement(token_pool_batch_requirement())
        .await?;
    let (cid, pos) = (watch.data_contract_id, watch.token_contract_position);
    let contract = fetch_shielded_pool_token_contract(sdk, cid, pos).await?;
    admit(&contract)?;
    with_pool(store, |c| insert_watch(c, wallet_id, watch)).await
}

/// Refuse an identity whose credit balance falls short of `floor(num_actions) + principal`.
pub(super) async fn ensure_identity_holds_batch_credits(
    sdk: &Sdk,
    identity_id: Identifier,
    num_actions: usize,
    principal: Credits,
    pv: &PlatformVersion,
) -> WalletResult<()> {
    let required = token_pool_batch_credit_floor(num_actions, pv)?.saturating_add(principal);
    let available = IdentityBalance::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(identity_id))?;
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        });
    }
    Ok(())
}

/// Settlement outcome for one pending identity-contract nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NonceSettlement {
    Executable,
    AwaitingScan {
        consumed_height: u64,
        newly_consumed: bool,
    },
    Settled,
}

/// Shared identity-contract nonce settlement helper for deposits and identity-paid spends.
pub(super) struct IdentityNonceSettlement;

impl IdentityNonceSettlement {
    pub(super) async fn fetch_proven_nonce(
        sdk: &Sdk,
        iid: Identifier,
        cid: Identifier,
    ) -> WalletResult<(Option<IdentityNonce>, u64)> {
        let (n, m) =
            IdentityContractNonceFetcher::fetch_with_metadata(sdk, (iid, cid), None).await?;
        Ok((n.map(|f| f.0), m.height))
    }

    pub(super) fn judge(
        nonce: IdentityNonce,
        known_consumed_height: Option<u64>,
        covered_through: Option<u64>,
        proven_nonce: Option<IdentityNonce>,
        proven_height: u64,
    ) -> NonceSettlement {
        if known_consumed_height.is_none()
            && proven_nonce.is_none_or(|s| identity_nonce_proves_unused(s, nonce))
        {
            return NonceSettlement::Executable;
        }
        let consumed_height = known_consumed_height.unwrap_or(proven_height);
        if covered_through.is_some_and(|c| c >= consumed_height) {
            NonceSettlement::Settled
        } else {
            NonceSettlement::AwaitingScan {
                consumed_height,
                newly_consumed: known_consumed_height.is_none(),
            }
        }
    }
}

/// Height up to which the scan of `token_id`'s pool holds every leaf of the pool.
pub(super) fn scan_covered_through(c: &Connection, tid: Identifier) -> WalletResult<Option<u64>> {
    let sql = "SELECT s.scanned_height, s.pool_note_count, \
               (SELECT COUNT(*) FROM shielded_token_pool_leaves l WHERE l.token_id=s.token_id) \
               FROM shielded_token_pool_scans s WHERE s.token_id=?1";
    let scan = c
        .query_row(sql, params![tid.as_slice()], |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .optional()
        .map_err(storage("read pool scan"))?;
    match scan {
        Some((Some(h), Some(cnt), l)) if l >= cnt => Ok(Some(from_sql_u64(h, "scan height")?)),
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepositNonce {
    Fresh,
    Reuse(IdentityNonce),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct PendingDeposits {
    consumed_heights: BTreeMap<IdentityNonce, Option<u64>>,
    landed: BTreeSet<IdentityNonce>,
    covered_through: Option<u64>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DepositVerdict {
    settled: Vec<IdentityNonce>,
    newly_consumed: Vec<IdentityNonce>,
    nonce: Option<DepositNonce>,
}

fn judge_open_deposits(
    open: &BTreeMap<IdentityNonce, Option<u64>>,
    covered: Option<u64>,
    proven: Option<IdentityNonce>,
    height: u64,
) -> DepositVerdict {
    let (mut v, mut execs, mut awaiting) = (DepositVerdict::default(), Vec::new(), false);
    for (&n, &known) in open {
        match IdentityNonceSettlement::judge(n, known, covered, proven, height) {
            NonceSettlement::Executable => execs.push(n),
            NonceSettlement::Settled => v.settled.push(n),
            NonceSettlement::AwaitingScan { newly_consumed, .. } => {
                if newly_consumed {
                    v.newly_consumed.push(n);
                }
                awaiting = true;
            }
        }
    }
    v.nonce = match (awaiting, execs.as_slice()) {
        (false, []) => Some(DepositNonce::Fresh),
        (false, [n]) => Some(DepositNonce::Reuse(*n)),
        _ => None,
    };
    v
}

fn pending_deposits(c: &Connection, d: &TokenPoolDepositor) -> WalletResult<PendingDeposits> {
    let tid = d.token_id();
    let sql = "SELECT d.nonce, d.consumed_height, EXISTS ( \
               SELECT 1 FROM shielded_token_pool_leaves l WHERE l.token_id=d.token_id AND l.cmx=d.cmx) \
               FROM shielded_token_pool_deposits d \
               WHERE d.wallet_id=?1 AND d.token_id=?2 AND d.identity_id=?3";
    let p = params![
        d.wallet_id.as_slice(),
        tid.as_slice(),
        d.identity_id.as_slice()
    ];
    let mut out = PendingDeposits::default();
    let rows = read_rows(c, sql, p, "read deposits", |r| {
        let n = col_u64(r, 0, "deposit nonce")?;
        let ch = col_opt_u64(r, 1, "deposit height")?;
        Ok((n, ch, col(r, 2, "landed")?))
    })?;
    for (n, ch, landed) in rows {
        let slot = out.consumed_heights.entry(n).or_default();
        *slot = slot.or(ch);
        if landed {
            out.landed.insert(n);
        }
    }
    out.covered_through = scan_covered_through(c, tid)?;
    Ok(out)
}

fn record_deposit(
    c: &Connection,
    d: &TokenPoolDepositor,
    nonce: IdentityNonce,
    cmx: [u8; 32],
) -> WalletResult<()> {
    let (tid, n) = (d.token_id(), to_sql_u64(nonce, "deposit nonce")?);
    let (w, t, i) = (
        d.wallet_id.as_slice(),
        tid.as_slice(),
        d.identity_id.as_slice(),
    );
    let sql = "INSERT OR REPLACE INTO shielded_token_pool_deposits (wallet_id,token_id,identity_id,cmx,nonce) VALUES (?1,?2,?3,?4,?5)";
    let p = params![w, t, i, cmx.as_slice(), n];
    exec(c, sql, p, "record deposit")?;
    Ok(())
}

fn forget_deposit(c: &Connection, d: &TokenPoolDepositor, cmx: [u8; 32]) -> WalletResult<()> {
    let tid = d.token_id();
    let (w, t, i) = (
        d.wallet_id.as_slice(),
        tid.as_slice(),
        d.identity_id.as_slice(),
    );
    let sql = "DELETE FROM shielded_token_pool_deposits WHERE wallet_id=?1 AND token_id=?2 AND identity_id=?3 AND cmx=?4";
    exec(c, sql, params![w, t, i, cmx.as_slice()], "forget deposit")?;
    Ok(())
}

fn forget_nonces(
    c: &Connection,
    d: &TokenPoolDepositor,
    nonces: impl IntoIterator<Item = IdentityNonce>,
) -> WalletResult<()> {
    let tid = d.token_id();
    let (w, t, i) = (
        d.wallet_id.as_slice(),
        tid.as_slice(),
        d.identity_id.as_slice(),
    );
    let sql = "DELETE FROM shielded_token_pool_deposits WHERE wallet_id=?1 AND token_id=?2 AND identity_id=?3 AND nonce=?4";
    for nonce in nonces {
        let n = to_sql_u64(nonce, "deposit nonce")?;
        exec(c, sql, params![w, t, i, n], "settle deposit")?;
    }
    Ok(())
}

fn mark_consumed(
    c: &Connection,
    d: &TokenPoolDepositor,
    nonces: &[IdentityNonce],
    h: u64,
) -> WalletResult<()> {
    let (tid, hs) = (d.token_id(), to_sql_u64(h, "deposit height")?);
    let (w, t, i) = (
        d.wallet_id.as_slice(),
        tid.as_slice(),
        d.identity_id.as_slice(),
    );
    let sql = "UPDATE shielded_token_pool_deposits SET consumed_height=?5 \
               WHERE wallet_id=?1 AND token_id=?2 AND identity_id=?3 AND nonce=?4 AND consumed_height IS NULL";
    for &nonce in nonces {
        let n = to_sql_u64(nonce, "deposit nonce")?;
        exec(c, sql, params![w, t, i, n, hs], "mark deposit")?;
    }
    Ok(())
}

async fn settle_pending_deposits<S: TokenPoolConnection>(
    sdk: &Sdk,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
) -> WalletResult<DepositNonce> {
    let pending = with_pool(store, |c| {
        let p = pending_deposits(c, dep)?;
        forget_nonces(c, dep, p.landed.iter().copied())?;
        Ok(p)
    })
    .await?;
    let open: BTreeMap<_, _> = pending
        .consumed_heights
        .into_iter()
        .filter(|(n, _)| !pending.landed.contains(n))
        .collect();
    if open.is_empty() {
        return Ok(DepositNonce::Fresh);
    }
    let (proven, h) =
        IdentityNonceSettlement::fetch_proven_nonce(sdk, dep.identity_id, dep.data_contract_id)
            .await?;
    let v = judge_open_deposits(&open, pending.covered_through, proven, h);
    with_pool(store, |c| {
        forget_nonces(c, dep, v.settled.iter().copied())?;
        mark_consumed(c, dep, &v.newly_consumed, h)
    })
    .await?;
    v.nonce
        .ok_or(PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: dep.identity_id.to_buffer(),
        })
}

fn deposit_commitment(st: &StateTransition) -> Option<[u8; 32]> {
    let StateTransition::Batch(batch) = st else {
        return None;
    };
    batch.transitions_iter().find_map(|t| match t {
        BatchedTransitionRef::Token(tok) => tok.shielded_pool_actions()?.first().map(|a| a.cmx),
        BatchedTransitionRef::Document(_) => None,
    })
}

fn any_pool_token(_: &DataContract) -> WalletResult<()> {
    Ok(())
}

async fn prepare_deposit<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    principal: Credits,
    admit: impl FnOnce(&DataContract) -> WalletResult<()>,
) -> WalletResult<IdentityNonce> {
    ensure_pool_watched(sdk, store, dep.wallet_id, &dep.watch(), admit).await?;
    let nonce = settle_pending_deposits(sdk, store, dep).await?;
    let (iid, cid, v) = (dep.identity_id, dep.data_contract_id, sdk.version());
    ensure_identity_holds_batch_credits(sdk, iid, DEPOSIT_NUM_ACTIONS, principal, v).await?;
    match nonce {
        DepositNonce::Reuse(n) => Ok(n),
        DepositNonce::Fresh => Ok(sdk
            .get_identity_contract_nonce(iid, cid, true, None)
            .await?),
    }
}

async fn dispatch_recorded_deposit<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    nonce: IdentityNonce,
    st: &StateTransition,
    op: &'static str,
) -> WalletResult<(StateTransitionProofResult, ResponseMetadata)> {
    let cmx = deposit_commitment(st).ok_or_else(|| {
        let m = format!("the built {op} carries no shielded pool bundle");
        PlatformWalletError::ShieldedBuildError(m).before_dispatch()
    })?;
    with_pool(store, |c| record_deposit(c, dep, nonce, cmx))
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    let res =
        broadcast_shielded_spend_classified(sdk, st, op, SpendResultWait::AffectedState, || Ok(()))
            .await;
    let failure = match res {
        Ok(proved) => return Ok(proved),
        Err(f) => f,
    };
    if failure.never_delivered {
        if let Err(e) = with_pool(store, |c| forget_deposit(c, dep, cmx)).await {
            warn!(operation = op, error = %e, "dropping the record of an undelivered deposit failed");
        }
        return Err(failure.error);
    }
    match IdentityNonceSettlement::fetch_proven_nonce(sdk, dep.identity_id, dep.data_contract_id)
        .await
    {
        Ok((Some(s), h)) if !identity_nonce_proves_unused(s, nonce) => {
            if let Err(e) = with_pool(store, |c| mark_consumed(c, dep, &[nonce], h)).await {
                warn!(operation = op, error = %e, "recording a used deposit nonce failed");
            }
        }
        Ok(_) => {}
        Err(e) => warn!(operation = op, error = %e, "reading the deposit nonce failed"),
    }
    Err(failure.error)
}

/// Prepare, build, record, broadcast, and wait for an identity-signed token pool deposit.
pub(crate) async fn submit_identity_signed_token_pool_deposit<S, A, B, Fut>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    principal: Credits,
    operation: &'static str,
    admit: A,
    build: B,
) -> WalletResult<(StateTransitionProofResult, ResponseMetadata)>
where
    S: TokenPoolConnection,
    A: FnOnce(&DataContract) -> WalletResult<()>,
    B: FnOnce(IdentityNonce) -> Fut,
    Fut: Future<Output = WalletResult<StateTransition>>,
{
    let nonce = prepare_deposit(sdk, store, depositor, principal, admit)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    info!(operation, identity = %depositor.identity_id, token = %depositor.token_id(), "token pool deposit: building proof");
    let st = build(nonce)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    dispatch_recorded_deposit(sdk, store, depositor, nonce, &st, operation).await
}

fn expect_pool_balance_proof(
    proved: &StateTransitionProofResult,
    tid: Identifier,
    operation: &'static str,
) -> WalletResult<()> {
    match proved {
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(p, _) if *p == tid => Ok(()),
        other => Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation,
            reason: format!(
                "the shielded pool balance of token {tid} was expected, received {other:?}"
            ),
        }),
    }
}

enum DepositAction {
    Shield(TokenAmount),
    DirectPurchase(TokenAmount, Credits),
    Mint(TokenAmount, Option<String>),
}

#[allow(clippy::too_many_arguments)]
async fn execute_deposit<
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    key: &IdentityPublicKey,
    action: DepositAction,
    signer: &Sig,
    prover: &P,
) -> WalletResult<StateTransitionProofResult> {
    let rcpt = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let (tid, iid, cid, pos) = (
        dep.token_id(),
        dep.identity_id,
        dep.data_contract_id,
        dep.token_contract_position,
    );
    let ovk = Some(keys.outgoing_viewing_key.clone());
    let (principal, op, check_mint) = match &action {
        DepositAction::Shield(_) => (0, TOKEN_SHIELD_OPERATION, false),
        DepositAction::DirectPurchase(_, price) => {
            (*price, TOKEN_PURCHASE_TO_POOL_OPERATION, false)
        }
        DepositAction::Mint(..) => (0, TOKEN_MINT_TO_POOL_OPERATION, true),
    };
    let admit = |c: &DataContract| {
        if check_mint {
            ensure_identity_may_mint_to_pool(c, dep)
        } else {
            any_pool_token(c)
        }
    };
    let build = |n| async move {
        let v = sdk.version();
        let res = match action {
            DepositAction::Shield(a) => {
                build_token_shield_transition(
                    tid, iid, cid, pos, &rcpt, a, [0; 36], ovk, key, n, 0, signer, prover, v,
                )
                .await
            }
            DepositAction::DirectPurchase(cnt, pr) => {
                build_token_direct_purchase_to_pool_transition(
                    tid, iid, cid, pos, &rcpt, cnt, pr, [0; 36], ovk, key, n, 0, signer, prover, v,
                )
                .await
            }
            DepositAction::Mint(a, note) => {
                build_token_mint_to_pool_transition(
                    tid, iid, cid, pos, &rcpt, a, [0; 36], ovk, note, None, key, n, 0, signer,
                    prover, v,
                )
                .await
            }
        };
        res.map_err(map_shield_from_identity_build_error)
    };
    Ok(
        submit_identity_signed_token_pool_deposit(sdk, store, dep, principal, op, admit, build)
            .await?
            .0,
    )
}

/// Shield `amount` from `depositor`'s identity token balance into the token's shielded pool.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_shield_from_identity<
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<TokenAmount, PlatformWalletError> {
    let act = DepositAction::Shield(amount);
    let proved = execute_deposit(sdk, store, dep, keys, signing_key, act, signer, prover).await?;
    match proved {
        StateTransitionProofResult::VerifiedTokenBalance(o, b) if o == dep.identity_id => Ok(b),
        other => Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_SHIELD_OPERATION,
            reason: format!(
                "the token balance of identity {} was expected, received {other:?}",
                dep.identity_id
            ),
        }),
    }
}

/// Direct-purchase `token_count` into the token's shielded pool up to `total_agreed_price`.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_direct_purchase_to_pool_from_identity<
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    signer: &Sig,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    let act = DepositAction::DirectPurchase(token_count, total_agreed_price);
    let proved = execute_deposit(sdk, store, dep, keys, signing_key, act, signer, prover).await?;
    expect_pool_balance_proof(&proved, dep.token_id(), TOKEN_PURCHASE_TO_POOL_OPERATION)
}

fn ensure_identity_may_mint_to_pool(
    contract: &DataContract,
    dep: &TokenPoolDepositor,
) -> WalletResult<()> {
    let token_id = dep.token_id();
    let refused = |reason: &'static str| PlatformWalletError::TokenMintToPoolNotPermitted {
        token_id,
        identity_id: dep.identity_id,
        reason,
    };
    let cfg = contract
        .tokens()
        .get(&dep.token_contract_position)
        .ok_or_else(|| PlatformWalletError::TokenConfigurationUnavailable {
            token_id,
            reason: format!(
                "contract {} has no token at position {}",
                dep.data_contract_id, dep.token_contract_position
            ),
        })?;
    if !cfg
        .distribution_rules()
        .minting_allow_choosing_destination()
    {
        return Err(refused(
            "the token mints to a fixed destination, so it cannot be minted into its pool",
        ));
    }
    let taker = ActionTaker::SingleIdentity(dep.identity_id);
    if !cfg.manual_minting_rules().can_make_change(
        &contract.owner_id(),
        cfg.main_control_group(),
        contract.groups(),
        &taker,
        ActionGoal::ActionCompletion,
    ) {
        return Err(refused(
            "its manual minting rule does not authorize this identity alone",
        ));
    }
    Ok(())
}

/// Mint `amount` directly into the token's shielded pool as a single-identity action.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_mint_to_pool_from_identity<
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    dep: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    amount: TokenAmount,
    public_note: Option<String>,
    signer: &Sig,
    prover: &P,
) -> Result<(), PlatformWalletError> {
    let act = DepositAction::Mint(amount, public_note);
    let proved = execute_deposit(sdk, store, dep, keys, signing_key, act, signer, prover).await?;
    expect_pool_balance_proof(&proved, dep.token_id(), TOKEN_MINT_TO_POOL_OPERATION)
}

#[cfg(test)]
#[path = "token_pool_identity_tests.rs"]
pub(super) mod tests;
