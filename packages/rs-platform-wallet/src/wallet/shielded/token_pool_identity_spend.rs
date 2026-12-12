//! Identity-signed spends of notes in a token's shielded pool.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::Sdk;
use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::TokenContractPosition;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::shielded::builder::{
    build_token_shielded_transfer_transition, OrchardProver, SpendableNote,
};
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::{
    TokenShieldedTransferTransition, TokenShieldedTransferTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, Proof};
use rusqlite::{params, Connection};
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::keys::OrchardKeySet;
use super::note_selection::{
    ensure_positive_amount, largest_action, max_fitting_notes, token_pool_spend_token_actions,
};
use super::operations::{
    broadcast_shielded_spend_classified, default_orchard_address, fetch_token_pool_anchor_set,
    fetch_token_pool_anchor_set_at, map_shield_from_identity_build_error,
    ShieldedTokenSpendOutcome, SpendResultWait,
};
use super::sql_helpers::to_sql_u64;
use super::store::SubwalletId;
use super::token_pool::{
    col, col_b32, col_opt_u64, col_u64, ensure_token_anchor_recorded, exec, prepare_token_spends,
    read_rows, reserve_token_notes, with_pool, ShieldedTokenPoolWatch, TokenNoteReservation,
    TokenPoolConnection, TokenPoolNote, WalletResult,
};
use super::token_pool_identity::{
    ensure_identity_holds_batch_credits, ensure_pool_watched, scan_covered_through,
    IdentityNonceSettlement, NonceSettlement,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

const TOKEN_TRANSFER_OPERATION: &str = "token shielded transfer from identity";
const LARGEST_BATCH_SIGNATURE_BYTES: usize = 96;
const MAX_REBROADCASTS: u64 = 3;

/// Shielded account spending notes in a token pool with an identity paying fees in credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenPoolIdentitySpender {
    pub wallet_id: WalletId,
    pub account: u32,
    pub identity_id: Identifier,
    pub data_contract_id: Identifier,
    pub token_contract_position: TokenContractPosition,
}

impl TokenPoolIdentitySpender {
    pub(crate) fn token_id(&self) -> Identifier {
        let cid = self.data_contract_id.to_buffer();
        Identifier::from(calculate_token_id(&cid, self.token_contract_position))
    }

    fn subwallet(&self) -> SubwalletId {
        SubwalletId::new(self.wallet_id, self.account)
    }

    fn watch(&self) -> ShieldedTokenPoolWatch {
        ShieldedTokenPoolWatch {
            token_id: self.token_id(),
            data_contract_id: self.data_contract_id,
            token_contract_position: self.token_contract_position,
        }
    }
}

/// Witnessed token notes and their common tree anchor passed to a spend builder.
pub(crate) struct TokenPoolSpendInputs {
    pub spends: Vec<SpendableNote>,
    pub anchor: Anchor,
}

fn transfer_batch_wire_size(actions: usize) -> Result<u64, ProtocolError> {
    let id = Identifier::from([0xFF; 32]);
    let base = TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: u64::MAX,
        token_contract_position: u16::MAX,
        data_contract_id: id,
        token_id: id,
        using_group_info: None,
    });
    let xfer = TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
        base,
        actions: vec![largest_action(); actions],
        anchor: [0xFF; 32],
        proof: vec![0u8; Proof::expected_proof_size(actions)],
        binding_signature: [0xFF; 64],
    });
    let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: id,
        transitions: vec![BatchedTransition::Token(TokenTransition::ShieldedTransfer(
            xfer,
        ))],
        user_fee_increase: u16::MAX,
        signature_public_key_id: u32::MAX,
        signature: vec![0xFF; LARGEST_BATCH_SIGNATURE_BYTES].into(),
    }));
    Ok(batch.serialize_to_bytes()?.len() as u64)
}

/// Maximum token notes one identity-paid transfer batch may spend at `pv`.
pub(crate) fn max_transfer_notes(pv: &PlatformVersion) -> WalletResult<usize> {
    max_fitting_notes(pv, |n| {
        transfer_batch_wire_size(token_pool_spend_token_actions(n))
    })
    .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))
}

fn spend_sizing_version(
    sdk_version: &'static PlatformVersion,
    verified: Option<u32>,
) -> &'static PlatformVersion {
    verified
        .and_then(|v| PlatformVersion::get(v).ok())
        .unwrap_or(sdk_version)
}

pub(crate) struct BuiltSpend {
    state_transition: StateTransition,
    nonce: IdentityNonce,
    anchor: [u8; 32],
    anchor_height: u64,
}

fn record_spend(
    c: &Connection,
    sp: &TokenPoolIdentitySpender,
    mk: [u8; 32],
    b: &BuiltSpend,
) -> WalletResult<()> {
    let tid = sp.token_id();
    let st = b
        .state_transition
        .serialize_to_bytes()
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    let (n, ah) = (
        to_sql_u64(b.nonce, "spend nonce")?,
        to_sql_u64(b.anchor_height, "anchor height")?,
    );
    let (w, t, i, d) = (
        sp.wallet_id.as_slice(),
        tid.as_slice(),
        sp.identity_id.as_slice(),
        sp.data_contract_id.as_slice(),
    );
    let sql = "INSERT OR REPLACE INTO shielded_token_pool_identity_spends \
               (wallet_id,account_index,token_id,marker,identity_id,data_contract_id,nonce,anchor,anchor_height,transition) \
               VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)";
    let p = params![
        w,
        sp.account,
        t,
        mk.as_slice(),
        i,
        d,
        n,
        b.anchor.as_slice(),
        ah,
        st
    ];
    exec(c, sql, p, "record spend")?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenSpend {
    id: SubwalletId,
    token_id: Identifier,
    marker: [u8; 32],
    identity_id: Identifier,
    data_contract_id: Identifier,
    nonce: IdentityNonce,
    anchor: [u8; 32],
    anchor_height: u64,
    transition: Vec<u8>,
    consumed_height: Option<u64>,
    anchor_gone_height: Option<u64>,
    rebroadcasts: u64,
    held_notes: u64,
    spent_notes: u64,
}

fn forget_spend(
    c: &Connection,
    id: SubwalletId,
    tid: Identifier,
    mk: [u8; 32],
) -> WalletResult<()> {
    let p = params![
        id.wallet_id.as_slice(),
        id.account_index,
        tid.as_slice(),
        mk.as_slice()
    ];
    let sql = "DELETE FROM shielded_token_pool_identity_spends WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3 AND marker=?4";
    exec(c, sql, p, "forget spend")?;
    Ok(())
}

fn open_spends(c: &Connection) -> WalletResult<Vec<OpenSpend>> {
    let sql = "SELECT r.wallet_id, r.account_index, r.token_id, r.marker, r.identity_id, \
               r.data_contract_id, r.nonce, r.anchor, r.consumed_height, r.anchor_height, \
               r.transition, r.anchor_gone_height, r.rebroadcasts, \
               (SELECT COUNT(*) FROM shielded_token_pool_notes n WHERE n.wallet_id=r.wallet_id \
                AND n.account_index=r.account_index AND n.token_id=r.token_id AND n.reserved_by=r.marker), \
               (SELECT COUNT(*) FROM shielded_token_pool_notes n WHERE n.wallet_id=r.wallet_id \
                AND n.account_index=r.account_index AND n.token_id=r.token_id AND n.reserved_by=r.marker AND n.spent=1) \
               FROM shielded_token_pool_identity_spends r";
    read_rows(c, sql, [], "read spends", |r| {
        Ok(OpenSpend {
            id: SubwalletId::new(col_b32(r, 0, "wallet id")?, col(r, 1, "account")?),
            token_id: Identifier::from(col_b32(r, 2, "token id")?),
            marker: col_b32(r, 3, "marker")?,
            identity_id: Identifier::from(col_b32(r, 4, "identity id")?),
            data_contract_id: Identifier::from(col_b32(r, 5, "contract id")?),
            nonce: col_u64(r, 6, "spend nonce")?,
            anchor: col_b32(r, 7, "anchor")?,
            consumed_height: col_opt_u64(r, 8, "spend height")?,
            anchor_height: col_u64(r, 9, "anchor height")?,
            transition: col(r, 10, "transition")?,
            anchor_gone_height: col_opt_u64(r, 11, "anchor height")?,
            rebroadcasts: col_u64(r, 12, "rebroadcasts")?,
            held_notes: col_u64(r, 13, "held notes")?,
            spent_notes: col_u64(r, 14, "spent notes")?,
        })
    })
}

/// Reservation markers backed by an open identity-spend record.
pub(super) fn open_spend_markers(c: &Connection) -> WalletResult<BTreeSet<[u8; 32]>> {
    let sql = "SELECT marker FROM shielded_token_pool_identity_spends";
    Ok(read_rows(c, sql, [], "read spend markers", |r| {
        col_b32(r, 0, "marker")
    })?
    .into_iter()
    .collect())
}

fn mark_spend_height(
    c: &Connection,
    s: &OpenSpend,
    col_name: &'static str,
    h: u64,
    w: &'static str,
) -> WalletResult<()> {
    let sql = format!(
        "UPDATE shielded_token_pool_identity_spends SET {col_name}=?5 \
         WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3 AND marker=?4 AND {col_name} IS NULL"
    );
    let hs = to_sql_u64(h, w)?;
    let p = params![
        s.id.wallet_id.as_slice(),
        s.id.account_index,
        s.token_id.as_slice(),
        s.marker.as_slice(),
        hs
    ];
    exec(c, &sql, p, "mark spend")?;
    Ok(())
}

fn count_rebroadcast(c: &Connection, s: &OpenSpend) -> WalletResult<()> {
    let p = params![
        s.id.wallet_id.as_slice(),
        s.id.account_index,
        s.token_id.as_slice(),
        s.marker.as_slice()
    ];
    let sql = "UPDATE shielded_token_pool_identity_spends SET rebroadcasts=rebroadcasts+1 WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3 AND marker=?4";
    exec(c, sql, p, "count rebroadcast")?;
    Ok(())
}

/// Accounts of `wallet_id` that currently have open identity-spend records.
pub(in crate::wallet) fn accounts_with_open_spends(
    c: &Connection,
    wid: WalletId,
) -> WalletResult<BTreeSet<u32>> {
    let sql =
        "SELECT DISTINCT account_index FROM shielded_token_pool_identity_spends WHERE wallet_id=?1";
    let rows = read_rows(
        c,
        sql,
        params![wid.as_slice()],
        "read spend accounts",
        |r| col(r, 0, "account"),
    )?;
    Ok(rows.into_iter().collect())
}

fn is_locally_settled(s: &OpenSpend, covered: Option<u64>) -> bool {
    let pruned = s
        .anchor_gone_height
        .is_some_and(|g| covered.is_some_and(|c| c >= g));
    s.held_notes == 0 || s.spent_notes > 0 || pruned
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorVerdict {
    Recorded,
    Unknown,
    AwaitingScan(u64),
    Pruned,
}

fn judge_anchor(s: &OpenSpend, cov: Option<u64>, rec: &HashSet<[u8; 32]>, h: u64) -> AnchorVerdict {
    let gone = match s.anchor_gone_height {
        Some(g) => g,
        None if rec.contains(&s.anchor) => return AnchorVerdict::Recorded,
        None if h < s.anchor_height => return AnchorVerdict::Unknown,
        None => h,
    };
    if cov.is_some_and(|c| c >= gone) {
        AnchorVerdict::Pruned
    } else {
        AnchorVerdict::AwaitingScan(gone)
    }
}

/// Settle persisted identity-signed token spends during shielded sync.
pub(super) async fn settle_identity_signed_token_spends<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
) {
    if let Err(e) = settle_spends(sdk, store).await {
        warn!(error = %e, "settling identity-paid token pool spends failed; their notes stay held");
    }
}

type ProvedNonce = (Option<IdentityNonce>, u64);
type ProvedAnchors = (HashSet<[u8; 32]>, u64);

async fn rebroadcast<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    s: &OpenSpend,
) -> WalletResult<()> {
    with_pool(store, |c| count_rebroadcast(c, s)).await?;
    let Ok(st) = StateTransition::deserialize_from_bytes_trusted(&s.transition)
        .map_err(|e| warn!(token = %s.token_id, error = %e, "the kept bytes of a token pool spend do not read"))
    else {
        return Ok(());
    };
    match st.broadcast(sdk, None).await {
        Ok(()) => info!(token = %s.token_id, nonce = s.nonce, "token pool spend sent again"),
        Err(e) => {
            info!(token = %s.token_id, nonce = s.nonce, error = %e, "sending a token pool spend again failed")
        }
    }
    Ok(())
}

async fn settle_spends<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
) -> WalletResult<()> {
    let (open, covered) = with_pool(store, |c| {
        let (mut open, mut covered) = (Vec::new(), BTreeMap::new());
        for s in open_spends(c)? {
            let cov = match covered.entry(s.token_id) {
                Entry::Vacant(e) => *e.insert(scan_covered_through(c, s.token_id)?),
                Entry::Occupied(e) => *e.get(),
            };
            if is_locally_settled(&s, cov) {
                forget_spend(c, s.id, s.token_id, s.marker)?;
            } else {
                open.push(s);
            }
        }
        Ok((open, covered))
    })
    .await?;
    if open.is_empty() {
        return Ok(());
    }
    let mut nonces: BTreeMap<(Identifier, Identifier), Option<ProvedNonce>> = BTreeMap::new();
    let mut anchors: BTreeMap<Identifier, Option<ProvedAnchors>> = BTreeMap::new();
    for s in &open {
        let key = (s.identity_id, s.data_contract_id);
        if let Entry::Vacant(entry) = nonces.entry(key) {
            let f = IdentityNonceSettlement::fetch_proven_nonce(sdk, key.0, key.1)
                .await
                .map_err(|e| warn!(identity = %key.0, error = %e, "reading the nonce of a token pool spend failed"))
                .ok();
            entry.insert(f);
        }
        let Some((pn, ph)) = nonces.get(&key).copied().flatten() else {
            continue;
        };
        let cov = covered.get(&s.token_id).copied().flatten();
        match IdentityNonceSettlement::judge(s.nonce, s.consumed_height, cov, pn, ph) {
            NonceSettlement::Settled => {
                info!(token = %s.token_id, nonce = s.nonce, "token pool spend never landed: its nonce was used without it");
                with_pool(store, |c| forget_spend(c, s.id, s.token_id, s.marker)).await?;
                continue;
            }
            NonceSettlement::AwaitingScan {
                consumed_height: h, ..
            } => {
                with_pool(store, |c| {
                    mark_spend_height(c, s, "consumed_height", h, "spend height")
                })
                .await?;
                continue;
            }
            NonceSettlement::Executable => {}
        }
        if let Entry::Vacant(entry) = anchors.entry(s.token_id) {
            let f = match fetch_token_pool_anchor_set_at(sdk, s.token_id).await {
                Ok((set, h)) if !set.is_empty() => Some((set, h)),
                Ok(_) => None,
                Err(e) => {
                    warn!(token = %s.token_id, error = %e, "reading the anchors of a token pool failed");
                    None
                }
            };
            entry.insert(f);
        }
        let Some((rec, ah)) = anchors.get(&s.token_id).and_then(Option::as_ref) else {
            continue;
        };
        match judge_anchor(s, cov, rec, *ah) {
            AnchorVerdict::Pruned => {
                info!(token = %s.token_id, nonce = s.nonce, "token pool spend never landed: its anchor is no longer recorded");
                with_pool(store, |c| forget_spend(c, s.id, s.token_id, s.marker)).await?;
            }
            AnchorVerdict::AwaitingScan(h) => {
                with_pool(store, |c| {
                    mark_spend_height(c, s, "anchor_gone_height", h, "anchor height")
                })
                .await?;
            }
            AnchorVerdict::Recorded if s.rebroadcasts < MAX_REBROADCASTS => {
                rebroadcast(sdk, store, s).await?
            }
            AnchorVerdict::Recorded | AnchorVerdict::Unknown => {}
        }
    }
    Ok(())
}

async fn reserve_spend<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    sp: &TokenPoolIdentitySpender,
    amount: TokenAmount,
    max_notes: fn(&PlatformVersion) -> WalletResult<usize>,
) -> WalletResult<(Vec<TokenPoolNote>, TokenNoteReservation, HashSet<[u8; 32]>)> {
    ensure_positive_amount(amount)?;
    ensure_pool_watched(sdk, store, sp.wallet_id, &sp.watch(), |_| Ok(())).await?;
    let tid = sp.token_id();
    let anchors = fetch_token_pool_anchor_set(sdk, tid).await?;
    let ver = spend_sizing_version(sdk.version(), sdk.protocol_version_info().verified_version);
    let (notes, res) = reserve_token_notes(
        &*store.read().await,
        sp.subwallet(),
        tid,
        amount,
        max_notes(ver)?,
    )?;
    Ok((notes, res, anchors))
}

async fn dispatch_recorded_spend<S: TokenPoolConnection>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    sp: &TokenPoolIdentitySpender,
    res: TokenNoteReservation,
    built: &BuiltSpend,
    op: &'static str,
) -> WalletResult<ShieldedTokenSpendOutcome> {
    let (mk, tid) = (res.marker(), sp.token_id());
    if let Err(e) = with_pool(store, |c| record_spend(c, sp, mk, built)).await {
        res.release(&*store.read().await);
        return Err(e.before_dispatch());
    }
    let st = &built.state_transition;
    let failure = match broadcast_shielded_spend_classified(
        sdk,
        st,
        op,
        SpendResultWait::AffectedState,
        || Ok(()),
    )
    .await
    {
        Ok((StateTransitionProofResult::VerifiedShieldedNullifiers(_), _)) => {
            return Ok(ShieldedTokenSpendOutcome::Submitted);
        }
        Ok((other, _)) => {
            return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: op,
                reason: format!(
                    "the nullifiers of the spent token notes were expected, received {other:?}"
                ),
            });
        }
        Err(f) => f,
    };
    if failure.never_delivered {
        let g = store.read().await;
        match g.with_token_pool_conn(|c| forget_spend(c, sp.subwallet(), tid, mk)) {
            Ok(()) => res.release(&*g),
            Err(e) => {
                warn!(operation = op, error = %e, "dropping the record of an undelivered spend failed")
            }
        }
    }
    Err(failure.error)
}

/// Reserve notes, verify identity credits and anchor, prove, re-verify anchor, record,
/// and broadcast an identity-signed token pool spend.
pub(crate) async fn submit_identity_signed_token_pool_spend<S, B, Fut>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    sp: &TokenPoolIdentitySpender,
    amount: TokenAmount,
    operation: &'static str,
    max_notes: fn(&PlatformVersion) -> WalletResult<usize>,
    build: B,
) -> WalletResult<ShieldedTokenSpendOutcome>
where
    S: TokenPoolConnection,
    B: FnOnce(TokenPoolSpendInputs, IdentityNonce) -> Fut,
    Fut: Future<Output = WalletResult<StateTransition>>,
{
    let (notes, res, anchors) = reserve_spend(sdk, store, sp, amount, max_notes)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    let tid = sp.token_id();
    let built = async {
        let sizing = spend_sizing_version(sdk.version(), sdk.protocol_version_info().verified_version);
        let actions = token_pool_spend_token_actions(notes.len());
        ensure_identity_holds_batch_credits(sdk, sp.identity_id, actions, 0, sizing).await?;
        let (spends, anchor) = prepare_token_spends(store, tid, &notes, &anchors).await?;
        let nonce = sdk.get_identity_contract_nonce(sp.identity_id, sp.data_contract_id, true, None).await?;
        info!(operation, identity = %sp.identity_id, token = %tid, token_notes = notes.len(), "token pool spend: notes reserved, building proof");
        let st = build(TokenPoolSpendInputs { spends, anchor }, nonce).await?;
        let (recorded_now, anchor_height) = fetch_token_pool_anchor_set_at(sdk, tid).await?;
        ensure_token_anchor_recorded(tid, &anchor, &recorded_now)?;
        Ok::<_, PlatformWalletError>(BuiltSpend { state_transition: st, nonce, anchor: anchor.to_bytes(), anchor_height })
    }
    .await;
    match built {
        Ok(b) => dispatch_recorded_spend(sdk, store, sp, res, &b, operation).await,
        Err(e) => {
            res.release(&*store.read().await);
            Err(e.before_dispatch())
        }
    }
}

/// Transfer `amount` of `spender`'s shielded token notes to `recipient` with fees paid by
/// `spender.identity_id`.
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_shielded_transfer_from_identity<
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    sdk: &Arc<Sdk>,
    store: &RwLock<S>,
    sp: &TokenPoolIdentitySpender,
    keys: &OrchardKeySet,
    signing_key: &IdentityPublicKey,
    recipient: &OrchardAddress,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let change = default_orchard_address(&keys.viewing_keys())
        .map_err(PlatformWalletError::before_dispatch)?;
    let (tid, iid, cid, pos) = (
        sp.token_id(),
        sp.identity_id,
        sp.data_contract_id,
        sp.token_contract_position,
    );
    let (fvk, ask, v) = (&keys.full_viewing_key, &keys.spend_auth_key, sdk.version());
    let build = |i: TokenPoolSpendInputs, n| async move {
        build_token_shielded_transfer_transition(
            tid,
            iid,
            cid,
            pos,
            i.spends,
            recipient,
            amount,
            &change,
            fvk,
            ask,
            i.anchor,
            [0; 36],
            signing_key,
            n,
            0,
            signer,
            prover,
            v,
        )
        .await
        .map_err(map_shield_from_identity_build_error)
    };
    submit_identity_signed_token_pool_spend(
        sdk,
        store,
        sp,
        amount,
        TOKEN_TRANSFER_OPERATION,
        max_transfer_notes,
        build,
    )
    .await
}

#[cfg(test)]
#[path = "token_pool_identity_spend_tests.rs"]
mod tests;
