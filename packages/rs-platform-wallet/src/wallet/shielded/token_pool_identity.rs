//! Deposits into a token's shielded pool that an identity signs and pays for in credits.
//!
//! An accepted deposit comes with what its wait established, under the step of its transition
//! (`token_shield`, `token_direct_purchase_to_pool`, `token_mint_to_pool`, read from
//! [`TokenPoolWrite`]). The proof in that wait shows the state the deposit
//! affects (the identity's token balance for a shield, the pool's balance for a purchase and
//! a mint), which alone does not prove that this transition executed. A verified receipt of
//! its success, when the node sent one, does
//! ([`TypedWaitResult::is_execution_proved`]).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::archive_fee::archive_fee;
use dpp::fee::Credits;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::shielded::builder::{
    build_token_direct_purchase_to_pool_transition, build_token_mint_to_pool_transition,
    build_token_shield_transition, OrchardProver,
};
use dpp::shielded::compute_shielded_verification_fee;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::{
    TokenShieldedTransferTransition, TokenShieldedTransferTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::keys::AccountViewingKeys;
use super::note_selection::largest_action;
use super::operations::{
    broadcast_shielded_spend_waited, default_orchard_address, fetch_shielded_pool_token_contract,
    identity_nonce_proves_unused, map_shield_from_identity_build_error, SpendResultWait,
};
use super::token_pool::{
    from_sql_u64, insert_watch, storage, to_sql_u64, ShieldedTokenPoolWatch, TokenPoolConnection,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{is_pool_deposit, TokenPoolWrite};
use crate::wallet::platform_wallet::WalletId;
use crate::write_evidence::{split_typed_wait, WriteEvidence, Written};

const TOKEN_SHIELD_OPERATION: &str = "token shield from identity";

const TOKEN_PURCHASE_TO_POOL_OPERATION: &str = "token purchase to pool from identity";

const TOKEN_MINT_TO_POOL_OPERATION: &str = "token mint to pool from identity";

const DEPOSIT_NUM_ACTIONS: usize = 2;

pub(super) fn token_pool_batch_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: "broadcast_state_transition",
        feature: Some("token shielded pool batch transitions"),
    }
}

/// One identity of a wallet depositing into one token's shielded pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenPoolDepositor {
    /// The wallet the identity belongs to.
    pub wallet_id: WalletId,
    /// The identity that signs the deposit and pays its fee.
    pub identity_id: Identifier,
    /// The contract that defines the token.
    pub data_contract_id: Identifier,
    /// The token's position in its contract.
    pub token_contract_position: TokenContractPosition,
}

impl TokenPoolDepositor {
    pub(crate) fn token_id(&self) -> Identifier {
        Identifier::from(calculate_token_id(
            &self.data_contract_id.to_buffer(),
            self.token_contract_position,
        ))
    }
}

/// The credits an identity needs for any batch that carries one token pool bundle of
/// `num_actions` actions and is signed with a key of `key_type`: the batch rule's flat minimum
/// and compute fee, and the archive fee of the batch's bytes.
///
/// Never more than Platform asks for, so no batch it would take is refused here. It asks for more:
/// the fee of what the batch writes, which only Drive meters. An identity between the two is
/// refused by the node the batch is sent to.
pub(super) fn token_pool_batch_credit_floor(
    num_actions: usize,
    key_type: KeyType,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    let fee_error = |e: ProtocolError| {
        PlatformWalletError::ShieldedBuildError(format!("compute token pool batch fee: {e}"))
    };
    let compute_fee =
        compute_shielded_verification_fee(num_actions, platform_version).map_err(fee_error)?;
    let archive_fee = smallest_token_pool_batch(num_actions)
        .legacy_archive_bytes(key_type)
        .and_then(|bytes| archive_fee(bytes, platform_version))
        .map_err(fee_error)?;
    Ok(platform_version
        .fee_version
        .state_transition_min_fees
        .document_batch_sub_transition
        .saturating_add(compute_fee)
        .saturating_add(archive_fee))
}

/// A transfer inside the pool with every number zero: the other kinds of token pool batch carry
/// the same fields and more, so none is smaller for the same number of actions.
fn smallest_token_pool_batch(num_actions: usize) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        transitions: vec![BatchedTransition::Token(TokenTransition::ShieldedTransfer(
            TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
                actions: vec![largest_action(); num_actions],
                ..Default::default()
            }),
        ))],
        ..Default::default()
    })
}

/// The nonce the next deposit is built on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepositNonce {
    /// Nothing unsettled: the next identity contract nonce.
    Fresh,
    /// An earlier deposit on this nonce may still execute: the same nonce, so that at most
    /// one of the two does.
    Reuse(IdentityNonce),
}

/// The depositor's unsettled deposits, as one read of the store shows them.
#[derive(Debug, Default, PartialEq, Eq)]
struct PendingDeposits {
    consumed_heights: BTreeMap<IdentityNonce, Option<u64>>,
    landed: BTreeSet<IdentityNonce>,
    /// Deposits of a batch the wallet signed and has not resolved: the batch holds their
    /// nonces.
    held_by_batch: BTreeSet<IdentityNonce>,
    covered_through: Option<u64>,
}

/// What a proof of the identity contract nonce settles of the deposits that have not landed.
#[derive(Debug, Default, PartialEq, Eq)]
struct DepositVerdict {
    settled: Vec<IdentityNonce>,
    newly_consumed: Vec<IdentityNonce>,
    nonce: Option<DepositNonce>,
}

/// A deposit `held_by_batch` belongs to a batch nothing resolved yet: the batch may still
/// execute with its nonce, so that nonce is never offered to another deposit and the next one
/// waits, whatever the proved window shows.
fn judge_open_deposits(
    open: &BTreeMap<IdentityNonce, Option<u64>>,
    held_by_batch: &BTreeSet<IdentityNonce>,
    covered_through: Option<u64>,
    proven_nonce: Option<IdentityNonce>,
    proven_height: u64,
) -> DepositVerdict {
    let mut verdict = DepositVerdict::default();
    let mut executable = Vec::new();
    let mut awaiting_scan = false;
    for (&nonce, &known_height) in open {
        if held_by_batch.contains(&nonce) {
            awaiting_scan = true;
            continue;
        }
        if known_height.is_none()
            && proven_nonce.is_none_or(|stored| identity_nonce_proves_unused(stored, nonce))
        {
            executable.push(nonce);
            continue;
        }
        let consumed_height = known_height.unwrap_or(proven_height);
        if covered_through.is_some_and(|covered| covered >= consumed_height) {
            verdict.settled.push(nonce);
        } else {
            if known_height.is_none() {
                verdict.newly_consumed.push(nonce);
            }
            awaiting_scan = true;
        }
    }
    verdict.nonce = match (awaiting_scan, executable.as_slice()) {
        (false, []) => Some(DepositNonce::Fresh),
        (false, [nonce]) => Some(DepositNonce::Reuse(*nonce)),
        _ => None,
    };
    verdict
}

fn pending_deposits(
    conn: &Connection,
    depositor: &TokenPoolDepositor,
) -> Result<PendingDeposits, PlatformWalletError> {
    let token_id = depositor.token_id();
    let mut pending = PendingDeposits::default();
    let mut statement = conn
        .prepare(
            "SELECT d.nonce, d.consumed_height, EXISTS ( \
                 SELECT 1 FROM shielded_token_pool_leaves l \
                 WHERE l.token_id = d.token_id AND l.cmx = d.cmx), EXISTS ( \
                 SELECT 1 FROM shielded_pending_batch_nonces n \
                 JOIN shielded_pending_batches b ON b.intent_id = n.intent_id \
                 WHERE b.wallet_id = d.wallet_id AND b.identity_id = d.identity_id \
                   AND n.contract_id = ?4 \
                   AND d.nonce BETWEEN n.first_nonce AND n.last_nonce) \
             FROM shielded_token_pool_deposits d \
             WHERE d.wallet_id = ?1 AND d.token_id = ?2 AND d.identity_id = ?3",
        )
        .map_err(storage("read deposits"))?;
    let rows = statement
        .query_map(
            params![
                depositor.wallet_id.as_slice(),
                token_id.as_slice(),
                depositor.identity_id.as_slice(),
                depositor.data_contract_id.as_slice()
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )
        .map_err(storage("read deposits"))?;
    for row in rows {
        let (nonce, consumed_height, landed, held_by_batch) =
            row.map_err(storage("read deposits"))?;
        let nonce = from_sql_u64(nonce, "deposit nonce")?;
        let consumed_height = consumed_height
            .map(|height| from_sql_u64(height, "deposit height"))
            .transpose()?;
        let known = pending.consumed_heights.entry(nonce).or_default();
        *known = known.or(consumed_height);
        if landed {
            pending.landed.insert(nonce);
        }
        if held_by_batch {
            pending.held_by_batch.insert(nonce);
        }
    }
    pending.covered_through = scan_covered_through(conn, token_id)?;
    Ok(pending)
}

pub(super) fn scan_covered_through(
    conn: &Connection,
    token_id: Identifier,
) -> Result<Option<u64>, PlatformWalletError> {
    let scan = conn
        .query_row(
            "SELECT s.scanned_height, s.pool_note_count, \
                 (SELECT COUNT(*) FROM shielded_token_pool_leaves l WHERE l.token_id = s.token_id) \
             FROM shielded_token_pool_scans s WHERE s.token_id = ?1",
            params![token_id.as_slice()],
            |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage("read pool scan"))?;
    match scan {
        Some((Some(height), Some(count), leaves)) if leaves >= count => {
            Ok(Some(from_sql_u64(height, "scan height")?))
        }
        _ => Ok(None),
    }
}

fn record_deposit(
    conn: &Connection,
    depositor: &TokenPoolDepositor,
    nonce: IdentityNonce,
    cmx: [u8; 32],
) -> Result<(), PlatformWalletError> {
    conn.execute(
        "INSERT OR REPLACE INTO shielded_token_pool_deposits \
         (wallet_id, token_id, identity_id, cmx, nonce) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            depositor.wallet_id.as_slice(),
            depositor.token_id().as_slice(),
            depositor.identity_id.as_slice(),
            cmx.as_slice(),
            to_sql_u64(nonce, "deposit nonce")?
        ],
    )
    .map_err(storage("record deposit"))?;
    Ok(())
}

fn forget_deposit(
    conn: &Connection,
    depositor: &TokenPoolDepositor,
    cmx: [u8; 32],
) -> Result<(), PlatformWalletError> {
    conn.execute(
        "DELETE FROM shielded_token_pool_deposits \
         WHERE wallet_id = ?1 AND token_id = ?2 AND identity_id = ?3 AND cmx = ?4",
        params![
            depositor.wallet_id.as_slice(),
            depositor.token_id().as_slice(),
            depositor.identity_id.as_slice(),
            cmx.as_slice()
        ],
    )
    .map_err(storage("forget deposit"))?;
    Ok(())
}

fn forget_nonces(
    conn: &Connection,
    depositor: &TokenPoolDepositor,
    nonces: impl IntoIterator<Item = IdentityNonce>,
) -> Result<(), PlatformWalletError> {
    for nonce in nonces {
        conn.execute(
            "DELETE FROM shielded_token_pool_deposits \
             WHERE wallet_id = ?1 AND token_id = ?2 AND identity_id = ?3 AND nonce = ?4",
            params![
                depositor.wallet_id.as_slice(),
                depositor.token_id().as_slice(),
                depositor.identity_id.as_slice(),
                to_sql_u64(nonce, "deposit nonce")?
            ],
        )
        .map_err(storage("settle deposit"))?;
    }
    Ok(())
}

fn mark_consumed(
    conn: &Connection,
    depositor: &TokenPoolDepositor,
    nonces: &[IdentityNonce],
    height: u64,
) -> Result<(), PlatformWalletError> {
    for nonce in nonces {
        conn.execute(
            "UPDATE shielded_token_pool_deposits SET consumed_height = ?5 \
             WHERE wallet_id = ?1 AND token_id = ?2 AND identity_id = ?3 AND nonce = ?4 \
               AND consumed_height IS NULL",
            params![
                depositor.wallet_id.as_slice(),
                depositor.token_id().as_slice(),
                depositor.identity_id.as_slice(),
                to_sql_u64(*nonce, "deposit nonce")?,
                to_sql_u64(height, "deposit height")?
            ],
        )
        .map_err(storage("mark deposit"))?;
    }
    Ok(())
}

async fn proven_contract_nonce(
    sdk: &dash_sdk::Sdk,
    depositor: &TokenPoolDepositor,
) -> Result<(Option<IdentityNonce>, u64), PlatformWalletError> {
    let (nonce, metadata) = IdentityContractNonceFetcher::fetch_with_metadata(
        sdk,
        (depositor.identity_id, depositor.data_contract_id),
        None,
    )
    .await?;
    Ok((nonce.map(|fetched| fetched.0), metadata.height))
}

async fn settle_pending_deposits<S: TokenPoolConnection>(
    sdk: &dash_sdk::Sdk,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
) -> Result<DepositNonce, PlatformWalletError> {
    let pending = store.read().await.with_token_pool_conn(|conn| {
        let pending = pending_deposits(conn, depositor)?;
        forget_nonces(conn, depositor, pending.landed.iter().copied())?;
        Ok(pending)
    })?;
    let open: BTreeMap<IdentityNonce, Option<u64>> = pending
        .consumed_heights
        .into_iter()
        .filter(|(nonce, _)| !pending.landed.contains(nonce))
        .collect();
    if open.is_empty() {
        return Ok(DepositNonce::Fresh);
    }
    let (proven_nonce, proven_height) = proven_contract_nonce(sdk, depositor).await?;
    let verdict = judge_open_deposits(
        &open,
        &pending.held_by_batch,
        pending.covered_through,
        proven_nonce,
        proven_height,
    );
    store.read().await.with_token_pool_conn(|conn| {
        forget_nonces(conn, depositor, verdict.settled.iter().copied())?;
        mark_consumed(conn, depositor, &verdict.newly_consumed, proven_height)
    })?;
    verdict
        .nonce
        .ok_or(PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: depositor.identity_id.to_buffer(),
        })
}

fn deposit_commitment(state_transition: &StateTransition) -> Option<[u8; 32]> {
    let StateTransition::Batch(batch) = state_transition else {
        return None;
    };
    batch
        .transitions_iter()
        .find_map(|transition| match transition {
            BatchedTransitionRef::Token(token) => token
                .shielded_pool_actions()
                .and_then(|actions| actions.first())
                .map(|action| action.cmx),
            BatchedTransitionRef::Document(_) | BatchedTransitionRef::Share(_) => None,
        })
}

/// Record the pool deposits a batch of `identity_id` in `wallet_id` carries, each under the
/// nonce its item was signed with, and watch their tokens' pools: a shield, a mint into the
/// pool by the identity alone and a direct purchase into the pool. While the batch is
/// unresolved its record holds that nonce, so a later deposit of the same token waits
/// (`ShieldedIdentityDebitPending`) and never takes the nonce the batch may still execute
/// with. Once the batch is resolved the deposit is judged as any other unsettled deposit. A
/// deposit already recorded keeps what was learned of it since.
pub(crate) fn record_batch_deposits(
    conn: &Connection,
    wallet_id: WalletId,
    identity_id: Identifier,
    state_transition: &StateTransition,
) -> Result<(), PlatformWalletError> {
    let StateTransition::Batch(batch) = state_transition else {
        return Ok(());
    };
    for item in batch.transitions_iter() {
        let BatchedTransitionRef::Token(token) = item else {
            continue;
        };
        let deposit = is_pool_deposit(token);
        let Some(cmx) = deposit
            .then(|| token.shielded_pool_actions())
            .flatten()
            .and_then(|actions| actions.first())
            .map(|action| action.cmx)
        else {
            continue;
        };
        let depositor = TokenPoolDepositor {
            wallet_id,
            identity_id,
            data_contract_id: token.base().data_contract_id(),
            token_contract_position: token.base().token_contract_position(),
        };
        insert_watch(
            conn,
            wallet_id,
            &ShieldedTokenPoolWatch {
                token_id: depositor.token_id(),
                data_contract_id: depositor.data_contract_id,
                token_contract_position: depositor.token_contract_position,
            },
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO shielded_token_pool_deposits \
             (wallet_id, token_id, identity_id, cmx, nonce) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                wallet_id.as_slice(),
                depositor.token_id().as_slice(),
                identity_id.as_slice(),
                cmx.as_slice(),
                to_sql_u64(token.base().identity_contract_nonce(), "deposit nonce")?
            ],
        )
        .map_err(storage("record batch deposit"))?;
    }
    Ok(())
}

/// The admission of a kind of deposit that asks nothing of the token's contract beyond its
/// pool: the shield and the direct purchase.
fn any_pool_token(_contract: &DataContract) -> Result<(), PlatformWalletError> {
    Ok(())
}

async fn prepare_deposit<S, A>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    signing_key_type: KeyType,
    principal: Credits,
    admit: A,
) -> Result<IdentityNonce, PlatformWalletError>
where
    S: TokenPoolConnection,
    A: FnOnce(&DataContract) -> Result<(), PlatformWalletError>,
{
    sdk.ensure_protocol_requirement(token_pool_batch_requirement())
        .await?;
    let contract = fetch_shielded_pool_token_contract(
        sdk,
        depositor.data_contract_id,
        depositor.token_contract_position,
    )
    .await?;
    admit(&contract)?;
    let watch = ShieldedTokenPoolWatch {
        token_id: depositor.token_id(),
        data_contract_id: depositor.data_contract_id,
        token_contract_position: depositor.token_contract_position,
    };
    store
        .read()
        .await
        .with_token_pool_conn(|conn| insert_watch(conn, depositor.wallet_id, &watch))?;
    let nonce = settle_pending_deposits(sdk, store, depositor).await?;

    let required =
        token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, signing_key_type, sdk.version())?
            .saturating_add(principal);
    let available = IdentityBalance::fetch(sdk, depositor.identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            depositor.identity_id,
        ))?;
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id: depositor.identity_id,
            required,
            available,
        });
    }
    match nonce {
        DepositNonce::Reuse(nonce) => Ok(nonce),
        DepositNonce::Fresh => Ok(sdk
            .get_identity_contract_nonce(
                depositor.identity_id,
                depositor.data_contract_id,
                true,
                None,
            )
            .await?),
    }
}

async fn dispatch_recorded_deposit<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    nonce: IdentityNonce,
    state_transition: &StateTransition,
    operation: &'static str,
) -> Result<TypedWaitResult<StateTransitionProofResult>, PlatformWalletError> {
    let cmx = deposit_commitment(state_transition).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "the built {operation} carries no shielded pool bundle"
        ))
        .before_dispatch()
    })?;
    store
        .read()
        .await
        .with_token_pool_conn(|conn| record_deposit(conn, depositor, nonce, cmx))
        .map_err(PlatformWalletError::before_dispatch)?;

    let failure = match broadcast_shielded_spend_waited(
        sdk,
        state_transition,
        operation,
        SpendResultWait::AffectedState,
        || Ok(()),
    )
    .await
    {
        Ok(waited) => return Ok(waited),
        Err(failure) => failure,
    };
    if failure.never_delivered {
        if let Err(e) = store
            .read()
            .await
            .with_token_pool_conn(|conn| forget_deposit(conn, depositor, cmx))
        {
            warn!(operation, error = %e, "dropping the record of an undelivered deposit failed");
        }
        return Err(failure.error);
    }
    match proven_contract_nonce(sdk, depositor).await {
        Ok((Some(stored), height)) if !identity_nonce_proves_unused(stored, nonce) => {
            if let Err(e) = store
                .read()
                .await
                .with_token_pool_conn(|conn| mark_consumed(conn, depositor, &[nonce], height))
            {
                warn!(operation, error = %e, "recording a used deposit nonce failed");
            }
        }
        Ok(_) => {}
        Err(e) => warn!(operation, error = %e, "reading the deposit nonce failed"),
    }
    Err(failure.error)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn submit_identity_signed_token_pool_deposit<S, A, B, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    signing_key_type: KeyType,
    principal: Credits,
    operation: &'static str,
    admit: A,
    build: B,
) -> Result<TypedWaitResult<StateTransitionProofResult>, PlatformWalletError>
where
    S: TokenPoolConnection,
    A: FnOnce(&DataContract) -> Result<(), PlatformWalletError>,
    B: FnOnce(IdentityNonce) -> Fut,
    Fut: Future<Output = Result<StateTransition, PlatformWalletError>>,
{
    let nonce = prepare_deposit(sdk, store, depositor, signing_key_type, principal, admit)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    info!(
        operation,
        identity = %depositor.identity_id,
        token = %depositor.token_id(),
        "token pool deposit: building proof"
    );
    let state_transition = build(nonce)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    dispatch_recorded_deposit(sdk, store, depositor, nonce, &state_transition, operation).await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_shield_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<Written<TokenAmount>, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let identity_id = depositor.identity_id;
    let waited = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
        signing_key.key_type(),
        0, // a shield pays its fee only
        TOKEN_SHIELD_OPERATION,
        any_pool_token,
        |nonce| async move {
            build_token_shield_transition(
                depositor.token_id(),
                identity_id,
                depositor.data_contract_id,
                depositor.token_contract_position,
                &recipient,
                amount,
                [0u8; 36],
                Some(keys.outgoing_viewing_key.clone()),
                signing_key,
                nonce,
                0, // user_fee_increase
                signer,
                prover,
                sdk.version(),
            )
            .await
            .map_err(map_shield_from_identity_build_error)
        },
    )
    .await?;
    shielded_token_balance(identity_id, waited)
}

/// The identity's token balance an accepted shield's wait proved, with what that wait
/// established ([`TokenPoolWrite::Shield`]). A wait that proved anything else leaves the
/// shield unconfirmed and hands out nothing.
fn shielded_token_balance(
    identity_id: Identifier,
    waited: TypedWaitResult<StateTransitionProofResult>,
) -> Result<Written<TokenAmount>, PlatformWalletError> {
    let (proved, wait) = split_typed_wait(waited);
    match proved {
        StateTransitionProofResult::VerifiedTokenBalance(owner, balance)
            if owner == identity_id =>
        {
            Ok(Written {
                value: balance,
                evidence: WriteEvidence::waited(TokenPoolWrite::Shield.step(), wait),
            })
        }
        other => Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_SHIELD_OPERATION,
            reason: format!(
                "the token balance of identity {identity_id} was expected, received {other:?}"
            ),
            refusal: None,
        }),
    }
}

/// A deposit into a token's pool whose accepted wait proves the pool's balance: the name it
/// goes by in logs and in an unconfirmed outcome, and the write its step is read from. The
/// two are paired here and nowhere else, so a purchase cannot be reported as a mint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoolDeposit {
    operation: &'static str,
    write: TokenPoolWrite,
}

impl PoolDeposit {
    /// A purchase of the token into its pool (`TokenTransition::DirectPurchaseToPool`).
    const fn purchase() -> Self {
        Self {
            operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
            write: TokenPoolWrite::PurchaseToPool,
        }
    }

    /// A mint of the token into its pool (`TokenTransition::MintToPool`).
    const fn mint() -> Self {
        Self {
            operation: TOKEN_MINT_TO_POOL_OPERATION,
            write: TokenPoolWrite::MintToPool,
        }
    }
}

/// An accepted `deposit` into `token_id`'s pool whose wait proved that pool's balance, with
/// what that wait established, under the deposit's step. A wait that proved anything else
/// leaves the deposit unconfirmed and hands out nothing ([`expect_pool_balance_proof`]).
fn deposited_into_pool(
    waited: TypedWaitResult<StateTransitionProofResult>,
    token_id: Identifier,
    deposit: PoolDeposit,
) -> Result<Written<()>, PlatformWalletError> {
    let (proved, wait) = split_typed_wait(waited);
    expect_pool_balance_proof(&proved, token_id, deposit.operation)?;
    Ok(Written {
        value: (),
        evidence: WriteEvidence::waited(deposit.write.step(), wait),
    })
}

fn expect_pool_balance_proof(
    proved: &StateTransitionProofResult,
    token_id: Identifier,
    operation: &'static str,
) -> Result<(), PlatformWalletError> {
    match proved {
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(pool, _)
            if *pool == token_id =>
        {
            Ok(())
        }
        other => Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation,
            reason: format!(
                "the shielded pool balance of token {token_id} was expected, received {other:?}"
            ),
            refusal: None,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_direct_purchase_to_pool_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    signer: &Sig,
    prover: &P,
) -> Result<Written<()>, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let deposit = PoolDeposit::purchase();
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let waited = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
        signing_key.key_type(),
        total_agreed_price,
        deposit.operation,
        any_pool_token,
        |nonce| async move {
            build_token_direct_purchase_to_pool_transition(
                depositor.token_id(),
                depositor.identity_id,
                depositor.data_contract_id,
                depositor.token_contract_position,
                &recipient,
                token_count,
                total_agreed_price,
                [0u8; 36],
                Some(keys.outgoing_viewing_key.clone()),
                signing_key,
                nonce,
                0, // user_fee_increase
                signer,
                prover,
                sdk.version(),
            )
            .await
            .map_err(map_shield_from_identity_build_error)
        },
    )
    .await?;
    deposited_into_pool(waited, depositor.token_id(), deposit)
}

fn ensure_identity_may_mint_to_pool(
    contract: &DataContract,
    depositor: &TokenPoolDepositor,
) -> Result<(), PlatformWalletError> {
    let token_id = depositor.token_id();
    let refused = |reason: &'static str| PlatformWalletError::TokenMintToPoolNotPermitted {
        token_id,
        identity_id: depositor.identity_id,
        reason,
    };
    let configuration = contract
        .tokens()
        .get(&depositor.token_contract_position)
        .ok_or_else(|| PlatformWalletError::TokenConfigurationUnavailable {
            token_id,
            reason: format!(
                "contract {} has no token at position {}",
                depositor.data_contract_id, depositor.token_contract_position
            ),
        })?;
    if !configuration
        .distribution_rules()
        .minting_allow_choosing_destination()
    {
        return Err(refused(
            "the token mints to a fixed destination, so it cannot be minted into its pool",
        ));
    }
    if !configuration.manual_minting_rules().can_make_change(
        &contract.owner_id(),
        configuration.main_control_group(),
        contract.groups(),
        &ActionTaker::SingleIdentity(depositor.identity_id),
        ActionGoal::ActionCompletion,
    ) {
        return Err(refused(
            "its manual minting rule does not authorize this identity alone",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_mint_to_pool_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    keys: &AccountViewingKeys,
    signing_key: &IdentityPublicKey,
    amount: TokenAmount,
    public_note: Option<String>,
    signer: &Sig,
    prover: &P,
) -> Result<Written<()>, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let deposit = PoolDeposit::mint();
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let waited = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
        signing_key.key_type(),
        0, // a mint pays its fee only
        deposit.operation,
        |contract| ensure_identity_may_mint_to_pool(contract, depositor),
        |nonce| async move {
            build_token_mint_to_pool_transition(
                depositor.token_id(),
                depositor.identity_id,
                depositor.data_contract_id,
                depositor.token_contract_position,
                &recipient,
                amount,
                [0u8; 36],
                Some(keys.outgoing_viewing_key.clone()),
                public_note,
                None, // no group action: the identity mints by itself
                signing_key,
                nonce,
                0, // user_fee_increase
                signer,
                prover,
                sdk.version(),
            )
            .await
            .map_err(map_shield_from_identity_build_error)
        },
    )
    .await?;
    deposited_into_pool(waited, depositor.token_id(), deposit)
}

#[cfg(test)]
#[path = "token_pool_identity_tests.rs"]
pub(super) mod tests;
