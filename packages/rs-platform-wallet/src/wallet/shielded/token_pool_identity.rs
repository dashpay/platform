//! Deposits into a token's shielded pool that an identity signs and pays for in credits.
//!
//! A token transition of a batch can carry an Orchard bundle with outputs only, minting a
//! note in the token's shielded pool: a shield of the identity's own token balance, and the
//! mint, direct purchase and claim that pay into a pool. They share everything but the
//! transition itself, so the steps live once in
//! [`submit_identity_signed_token_pool_deposit`] and each kind supplies its build.
//! [`token_shield_from_identity`] is the shield,
//! [`token_direct_purchase_to_pool_from_identity`] the direct purchase and
//! [`token_mint_to_pool_from_identity`] the mint.
//!
//! # A deposit whose outcome is unknown
//!
//! The proof a deposit comes back with shows the affected balance, not that this transition
//! executed, and a result wait that fails proves nothing either. A second deposit sent on a
//! new identity contract nonce while the first may still execute could take the amount twice.
//! So every deposit is written to `shielded_token_pool_deposits` (its nonce and one of its
//! note commitments) before it is broadcast, and the next deposit of the same identity into
//! the same pool first settles what is written there:
//!
//! - a commitment the pool's scan holds: the deposit landed, its rows go;
//! - a nonce a proof shows still unused: the deposit may yet execute, so the new one is
//!   built on that same nonce. Platform executes one transition per nonce, so at most one
//!   of the two lands;
//! - a nonce a proof shows used: whatever took it ran at or before the proof's height.
//!   Once the scan holds every commitment of the pool at that height and none is the
//!   deposit's, it never landed and its rows go. Until then the new deposit is refused
//!   ([`PlatformWalletError::ShieldedIdentityDebitPending`]) and the caller waits for a
//!   shielded sync.
//!
//! This covers a deposit only while its outcome is unknown. Once the scan holds its
//! commitment the wallet knows it landed, and the next call is a new deposit that moves its
//! amount again: nothing here tells a repeat of the first request from a second one. A caller
//! answered [`PlatformWalletError::ShieldedSpendUnconfirmed`] therefore reads the balances
//! after a sync before it offers the deposit again, as after any payment that may have been
//! sent ([`PaymentDelivery::MaybeSent`](crate::PaymentDelivery::MaybeSent)).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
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
use super::token_pool::{
    from_sql_u64, insert_watch, storage, to_sql_u64, ShieldedTokenPoolWatch, TokenPoolConnection,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// The name a token shield goes by in logs and in an unconfirmed outcome.
const TOKEN_SHIELD_OPERATION: &str = "token shield from identity";

/// The name a direct purchase into a token's pool goes by in logs and in an unconfirmed
/// outcome.
const TOKEN_PURCHASE_TO_POOL_OPERATION: &str = "token purchase to pool from identity";

/// The name a mint into a token's pool goes by in logs and in an unconfirmed outcome.
const TOKEN_MINT_TO_POOL_OPERATION: &str = "token mint to pool from identity";

/// The Orchard actions of a bundle with one output and no spend: Orchard pads it to two.
const DEPOSIT_NUM_ACTIONS: usize = 2;

/// What a batch carrying a token transition against a shielded pool needs: nodes refuse it
/// before protocol version 14. The SDK's broadcast gate does not know these batches, so the
/// wallet states the requirement itself before it proves anything.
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
    /// The token's id.
    pub(crate) fn token_id(&self) -> Identifier {
        Identifier::from(calculate_token_id(
            &self.data_contract_id.to_buffer(),
            self.token_contract_position,
        ))
    }
}

/// The credits consensus asks an identity to hold before it runs a batch of one token
/// transition carrying a bundle of `num_actions` actions
/// (`BatchTransition::validate_estimated_fee_with_shielded_compute`): the flat minimum of one
/// sub-transition plus the compute fee of the bundle. The executed fee is metered and comes
/// out higher, so this refuses only what Platform would refuse.
pub(super) fn token_pool_batch_credit_floor(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    let compute_fee =
        compute_shielded_verification_fee(num_actions, platform_version).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("compute token pool batch fee: {e}"))
        })?;
    Ok(platform_version
        .fee_version
        .state_transition_min_fees
        .document_batch_sub_transition
        .saturating_add(compute_fee))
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
    /// By nonce, the height a proof first showed the nonce used at, if one did.
    consumed_heights: BTreeMap<IdentityNonce, Option<u64>>,
    /// The nonces a commitment of which the pool's scan holds.
    landed: BTreeSet<IdentityNonce>,
    /// The height up to which the scan holds every commitment of the pool; `None` while it
    /// has not reached the highest note count a page proved.
    covered_through: Option<u64>,
}

/// What a proof of the identity contract nonce settles of the deposits that have not landed.
#[derive(Debug, Default, PartialEq, Eq)]
struct DepositVerdict {
    /// Nonces whose deposits can no longer land.
    settled: Vec<IdentityNonce>,
    /// Nonces this proof is the first to show used.
    newly_consumed: Vec<IdentityNonce>,
    /// The nonce to build on, `None` while an earlier deposit may have landed unseen.
    nonce: Option<DepositNonce>,
}

/// Judge the deposits that have not landed (`open`: by nonce, the height it was first proved
/// used at) against the nonce word proved at `proven_height` and the scan's reach.
///
/// A nonce still unused keeps its deposit executable. A used one was taken at or before the
/// height that showed it: by the deposit, whose commitment the scan then holds once it
/// covers that height, or by something else, and the deposit is dead. A nonce once proved
/// used stays used, so a height already kept wins over a proof from a node a block behind
/// that still shows the nonce free. More than one nonce
/// still open cannot come from this module, which opens a second only once the first is
/// settled, so it is refused rather than guessed at.
fn judge_open_deposits(
    open: &BTreeMap<IdentityNonce, Option<u64>>,
    covered_through: Option<u64>,
    proven_nonce: Option<IdentityNonce>,
    proven_height: u64,
) -> DepositVerdict {
    let mut verdict = DepositVerdict::default();
    let mut executable = Vec::new();
    let mut awaiting_scan = false;
    for (&nonce, &known_height) in open {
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

/// Read the depositor's unsettled deposits and the reach of its pool's scan.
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
                 WHERE l.token_id = d.token_id AND l.cmx = d.cmx) \
             FROM shielded_token_pool_deposits d \
             WHERE d.wallet_id = ?1 AND d.token_id = ?2 AND d.identity_id = ?3",
        )
        .map_err(storage("read deposits"))?;
    let rows = statement
        .query_map(
            params![
                depositor.wallet_id.as_slice(),
                token_id.as_slice(),
                depositor.identity_id.as_slice()
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .map_err(storage("read deposits"))?;
    for row in rows {
        let (nonce, consumed_height, landed) = row.map_err(storage("read deposits"))?;
        let nonce = from_sql_u64(nonce, "deposit nonce")?;
        let consumed_height = consumed_height
            .map(|height| from_sql_u64(height, "deposit height"))
            .transpose()?;
        // Rows of one nonce are stamped together, so any of them carries its height.
        let known = pending.consumed_heights.entry(nonce).or_default();
        *known = known.or(consumed_height);
        if landed {
            pending.landed.insert(nonce);
        }
    }
    pending.covered_through = scan_covered_through(conn, token_id)?;
    Ok(pending)
}

/// The height up to which the scan of `token_id`'s pool holds every note of the pool, each
/// with the nullifier its action revealed; `None` while it has not reached the highest note
/// count a page proved.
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
    // Both figures only rise, and a page proves its count at its height: with every leaf up
    // to the highest count kept, the leaves hold the pool as it stood at the highest height.
    match scan {
        Some((Some(height), Some(count), leaves)) if leaves >= count => {
            Ok(Some(from_sql_u64(height, "scan height")?))
        }
        _ => Ok(None),
    }
}

/// Write a built deposit down before it is broadcast.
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

/// Drop the one deposit whose commitment is `cmx`: its broadcast delivered nothing.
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

/// Drop every deposit built on one of `nonces`: one of them landed, or none can any more.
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

/// Keep the first height a proof showed each of `nonces` used at.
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

/// The identity contract nonce word Platform holds for the depositor (`None` before its
/// first transition against the contract) and the height it was proved at.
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

/// Settle the depositor's earlier deposits (see the module docs) and choose the nonce the
/// next one is built on. Reads the network only when a deposit has not landed.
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
    let verdict = judge_open_deposits(&open, pending.covered_through, proven_nonce, proven_height);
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

/// A note commitment of the bundle a built deposit carries: it enters the pool's tree if and
/// only if the deposit executes.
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
            BatchedTransitionRef::Document(_) => None,
        })
}

/// The admission of a kind of deposit that asks nothing of the token's contract beyond its
/// pool: the shield and the direct purchase.
fn any_pool_token(_contract: &DataContract) -> Result<(), PlatformWalletError> {
    Ok(())
}

/// Everything a deposit reads before it is built: that the network serves it, that the token
/// has a pool (which the wallet then watches, so its scan finds the note and settles the
/// deposit), that no earlier deposit may have landed unseen, and that the identity holds the
/// credits consensus asks for. Returns the nonce to build on.
///
/// `admit` is what the kind of deposit asks of the token's verified contract besides a pool;
/// a token it refuses is not watched.
///
/// `principal` is what the deposit pays in credits besides its fee: the price a purchase
/// agreed to, nothing for the kinds that only pay a fee. The identity has to hold it on top
/// of the fee floor.
async fn prepare_deposit<S, A>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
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

    let required = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, sdk.version())?
        .saturating_add(principal);
    // A failed read keeps its typed SDK cause; no balance at all is its own refusal.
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

/// Write `state_transition` down as a deposit on `nonce`, broadcast it and wait for the
/// state it affects. A broadcast that delivered nothing takes its row back; any other
/// failure leaves it for the next deposit to settle.
async fn dispatch_recorded_deposit<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    nonce: IdentityNonce,
    state_transition: &StateTransition,
    operation: &'static str,
) -> Result<(StateTransitionProofResult, ResponseMetadata), PlatformWalletError> {
    let cmx = deposit_commitment(state_transition).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "the built {operation} carries no shielded pool bundle"
        ))
        .before_dispatch()
    })?;
    // Not sent unless it is written down: an unrecorded deposit could be sent twice.
    store
        .read()
        .await
        .with_token_pool_conn(|conn| record_deposit(conn, depositor, nonce, cmx))
        .map_err(PlatformWalletError::before_dispatch)?;

    let failure = match broadcast_shielded_spend_classified(
        sdk,
        state_transition,
        operation,
        SpendResultWait::AffectedState,
        || Ok(()),
    )
    .await
    {
        Ok(proved) => return Ok(proved),
        Err(failure) => failure,
    };
    if failure.never_delivered {
        if let Err(e) = store
            .read()
            .await
            .with_token_pool_conn(|conn| forget_deposit(conn, depositor, cmx))
        {
            // The row stays: the next deposit is built on its nonce, which is still unused.
            warn!(operation, error = %e, "dropping the record of an undelivered deposit failed");
        }
        return Err(failure.error);
    }
    // Best effort: a nonce already used is stamped now, so the scan that follows can settle
    // the deposit without another refusal. A failed read leaves it to the next deposit.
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

/// Deposit into a token's shielded pool with a batch `depositor`'s identity signs and pays
/// for: every step the kinds of deposit share, `build` supplying the transition on the nonce
/// it is given.
///
/// In order: the protocol version, the token's pool, what the kind asks of the token's
/// contract (`admit`) and the wallet's watch of the pool, the earlier deposits and the
/// identity's credits ([`prepare_deposit`], `principal` being the credits the deposit pays
/// besides its fee); the build; the record, the broadcast and the
/// wait ([`dispatch_recorded_deposit`]). Everything before the broadcast is refused as not
/// sent. The proof returned shows the state the transition affects at the proof's block, not
/// that it executed: the caller reads its own variant out of it, and the deposit is settled
/// by the scan.
///
/// The caller holds the wallet's single-flight guard, so no second deposit of the wallet
/// reads the same nonce meanwhile.
pub(crate) async fn submit_identity_signed_token_pool_deposit<S, A, B, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    depositor: &TokenPoolDepositor,
    principal: Credits,
    operation: &'static str,
    admit: A,
    build: B,
) -> Result<(StateTransitionProofResult, ResponseMetadata), PlatformWalletError>
where
    S: TokenPoolConnection,
    A: FnOnce(&DataContract) -> Result<(), PlatformWalletError>,
    B: FnOnce(IdentityNonce) -> Fut,
    Fut: Future<Output = Result<StateTransition, PlatformWalletError>>,
{
    let nonce = prepare_deposit(sdk, store, depositor, principal, admit)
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

/// Move `amount` of `depositor`'s token balance into the token's shielded pool
/// (`TokenTransition::Shield`), as one note to the default Orchard address of `keys`. The
/// identity signs with `signing_key` through `signer` and pays the fee in credits.
///
/// Returns the identity's token balance the result proof shows. A proof of anything else,
/// or of another identity's balance, leaves the shield unconfirmed
/// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]); the next shield of the same token
/// settles it ([`submit_identity_signed_token_pool_deposit`]) and, once a scan has found the
/// note, is a new shield (see the module docs).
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
) -> Result<TokenAmount, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let identity_id = depositor.identity_id;
    let proved = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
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
    match proved {
        (StateTransitionProofResult::VerifiedTokenBalance(owner, balance), _)
            if owner == identity_id =>
        {
            Ok(balance)
        }
        (other, _) => Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_SHIELD_OPERATION,
            reason: format!(
                "the token balance of identity {identity_id} was expected, received {other:?}"
            ),
        }),
    }
}

/// Read the result proof of a deposit that mints straight into `token_id`'s shielded pool (a
/// direct purchase, a mint, a claim). Platform proves such a transition with the pool's total
/// balance, which every deposit and spend of the pool moves, so the proof shows neither that
/// this transition executed nor what it added: only that it is the answer for this token's
/// pool. A proof of anything else, or of another token's pool, leaves the deposit
/// unconfirmed ([`PlatformWalletError::ShieldedSpendUnconfirmed`]).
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
        }),
    }
}

/// Buy `token_count` of `depositor`'s token at its direct purchase price straight into the
/// token's shielded pool (`TokenTransition::DirectPurchaseToPool`), as one note to the default
/// Orchard address of `keys`. The identity signs with `signing_key` through `signer` and pays
/// the price and the fee in credits; its token balance does not change.
///
/// `total_agreed_price` is the most the buyer agrees to pay for the whole count. It is sent as
/// given: Platform alone resolves the price from the token's current schedule, charges that
/// price when it is no more than the agreed one, and refuses the purchase when it is more.
/// Like every refusal that follows the broadcast, that one reads as unconfirmed here. The
/// identity has to hold the agreed price on top of the fee floor before anything is proved
/// ([`prepare_deposit`]).
///
/// Returns once the result proof shows the token's pool
/// ([`expect_pool_balance_proof`]). The note appears when a shielded sync finds it. A
/// purchase left unconfirmed ([`PlatformWalletError::ShieldedSpendUnconfirmed`]) is settled
/// by the next deposit of the same identity into the same pool
/// ([`submit_identity_signed_token_pool_deposit`]) and, once a scan has found the note, a
/// further call is a new purchase (see the module docs).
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
) -> Result<(), PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let (proved, _) = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
        total_agreed_price,
        TOKEN_PURCHASE_TO_POOL_OPERATION,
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
    expect_pool_balance_proof(
        &proved,
        depositor.token_id(),
        TOKEN_PURCHASE_TO_POOL_OPERATION,
    )
}

/// Refuse a mint into the pool that `depositor`'s identity may not make by itself, from the
/// token's configuration in its verified contract. Platform charges the identity for a mint
/// it refuses in a block, so the two things it would refuse on that the configuration alone
/// settles are answered here, before anything is proved, by the protocol's own readings:
///
/// - the token mints to a fixed destination only (a mint into the pool chooses its
///   recipient, so Platform allows it only where a transparent mint may choose one);
/// - the token's manual minting rule does not let this identity complete a mint alone
///   (`ChangeControlRules::can_make_change`, with the arguments Platform passes for a mint
///   that names no group). A rule that needs a group is refused with the rest: this wallet
///   proposes no group mint into a pool.
///
/// The maximum supply and a paused token are left to Platform: both are state the
/// configuration does not hold.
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

/// Mint `amount` of `depositor`'s token straight into the token's shielded pool
/// (`TokenTransition::MintToPool`), as one note to the default Orchard address of `keys`. The
/// tokens are new supply: no balance of the identity changes. The identity signs with
/// `signing_key` through `signer` and pays the fee in credits.
///
/// The identity mints by itself, with no group action: a token whose configuration does not
/// let it is refused before anything is proved ([`ensure_identity_may_mint_to_pool`]).
/// `public_note` is sent as given. Whether the mint fits the token's maximum supply, and
/// whether the token is paused, is Platform's call; like every refusal that follows the
/// broadcast, those read as unconfirmed here.
///
/// Returns once the result proof shows the token's pool ([`expect_pool_balance_proof`]). The
/// note appears when a shielded sync finds it. A mint left unconfirmed
/// ([`PlatformWalletError::ShieldedSpendUnconfirmed`]) is settled by the next deposit of the
/// same identity into the same pool ([`submit_identity_signed_token_pool_deposit`]) and, once
/// a scan has found the note, a further call is a new mint (see the module docs).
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
) -> Result<(), PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let recipient = default_orchard_address(keys).map_err(PlatformWalletError::before_dispatch)?;
    let (proved, _) = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        depositor,
        0, // a mint pays its fee only
        TOKEN_MINT_TO_POOL_OPERATION,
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
    expect_pool_balance_proof(&proved, depositor.token_id(), TOKEN_MINT_TO_POOL_OPERATION)
}

#[cfg(test)]
#[path = "token_pool_identity_tests.rs"]
pub(super) mod tests;
