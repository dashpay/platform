//! Spends of an account's notes in a token's shielded pool that an identity signs and pays for
//! in credits.
//!
//! A token transition of a batch can carry an Orchard bundle that spends notes of the token's
//! pool: a transfer to another address of the pool, an unshield into an identity's token
//! balance, a burn. The account's seed authorizes the spend of the notes; the identity signs
//! the batch and pays its fee in credits, so no note of the credit pool is involved. The
//! steps the kinds share live once in [`submit_identity_signed_token_pool_spend`] and each
//! kind supplies its build: [`token_shielded_transfer_from_identity`] is the transfer,
//! [`token_unshield_from_identity`] the unshield and [`token_burn_from_pool_from_identity`]
//! the burn.
//!
//! # The notes a spend holds
//!
//! The notes are reserved before anything is proved ([`reserve_token_notes`]). A spend paid
//! from the credit pool keeps them reserved through its saved recovery record; this one has
//! none, and the sweep of a shielded sync would hand notes held without a record back while
//! the spend may still execute. So every spend is written to
//! `shielded_token_pool_identity_spends` before it is broadcast, with its signed bytes, under
//! the marker its notes are held by, and the sweep leaves a hold alone while its record is
//! there.
//!
//! A broadcast that delivered nothing takes its record back and releases the notes, unless a
//! sync took the record to send its bytes again meanwhile. Every
//! other ending, an accepted spend included, leaves both: the proof a spend comes back with
//! shows its nullifiers spent, which does not bind this transition, and a result wait that
//! fails proves nothing. A shielded sync then settles the record
//! ([`settle_identity_signed_token_spends`]):
//!
//! - a held note the pool's scan has seen spent: the spend landed;
//! - a nonce a proof shows used, with the scan holding the whole pool at that height and none
//!   of the held notes spent: whatever took the nonce ran without spending them, and Platform
//!   executes one transition per nonce, so the spend never can;
//! - an anchor the pool no longer records, in a set proved no lower than the one that held
//!   it, with the scan holding the whole pool at that height and none of the held notes
//!   spent: Platform refuses the bundle from there on, and it did not run before.
//!
//! The record goes, and the sweep that follows releases what its notes still hold. Until
//! then the notes stay reserved, which is the point: a second spend of the same notes built
//! while the first may land would be refused by Platform after the identity paid for it.
//!
//! A spend none of these settles may have reached no node at all (the app left between the
//! record and the broadcast, a connection dropped before delivery). Its notes would stay
//! reserved for as long as nothing else writes to its pool, so a sync sends the same signed
//! bytes again, [`MAX_REBROADCASTS`] times at first: it then executes, or is refused in a way
//! one of the rules above reads. A sending that proved nothing left the wallet is not one of
//! those times. The sync claims the record before it sends, and the spend that wrote the
//! record takes it back only unclaimed, so a spend reported as not sent is never sent after.
//!
//! A node can also refuse the bytes for a reason that passes and that none of the rules
//! reads: the identity holds the credits the wallet asks for before a spend
//! ([`ensure_identity_holds_floor`]) but not the whole fee a node estimates, which only the
//! node can work out. The nonce stays unused, and in a pool nobody else writes to the anchor
//! stays recorded, so the first sendings alone would leave the notes held for good once the
//! identity is topped up. A sync therefore goes on sending the same bytes, once per
//! [`REBROADCAST_REFILL_BLOCKS`] blocks ([`rebroadcasts_allowed`]). They carry one nonce, so
//! however often they are sent they execute once at most.
//!
//! No shielded activity entry is written for these spends, as for the deposits an identity
//! signs ([`super::token_pool_identity`]).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::sync::Arc;

use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityContractNonceFetcher};
use dpp::address_funds::OrchardAddress;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::shielded::builder::{
    build_token_burn_from_pool_transition, build_token_shielded_transfer_transition,
    build_token_unshield_transition, OrchardProver, SpendableNote,
};
use dpp::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::{
    TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::{
    TokenShieldedTransferTransition, TokenShieldedTransferTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::{
    TokenUnshieldTransition, TokenUnshieldTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, Proof};
use rusqlite::{params, Connection};
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::keys::OrchardKeySet;
use super::note_selection::{
    ensure_positive_amount, ensure_token_burn_from_pool_amount, ensure_token_unshield_amount,
    largest_action, max_bundle_actions, token_pool_spend_token_actions,
};
use super::operations::{
    broadcast_shielded_spend_classified, default_orchard_address, deserialize_note,
    fetch_shielded_pool_token_contract, fetch_token_pool_anchor_set,
    fetch_token_pool_anchor_set_at, identity_nonce_proves_unused,
    map_shield_from_identity_build_error, ShieldedTokenSpendOutcome, SpendResultWait,
};
use super::store::SubwalletId;
use super::token_pool::{
    from_sql_u64, insert_watch, reserve_token_notes, spend_paths, storage, to_sql_u64,
    ShieldedTokenPoolWatch, TokenNoteReservation, TokenPoolConnection, TokenPoolNote,
};
use super::token_pool_identity::{
    scan_covered_through, token_pool_batch_credit_floor, token_pool_batch_requirement,
};
use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// The name a token shielded transfer an identity pays for goes by in logs and in an
/// unconfirmed outcome.
const TOKEN_TRANSFER_OPERATION: &str = "token shielded transfer from identity";

/// The name a token unshield an identity pays for goes by in logs and in an unconfirmed
/// outcome.
const TOKEN_UNSHIELD_OPERATION: &str = "token unshield from identity";

/// The name a token burn from its pool goes by in logs and in an unconfirmed outcome.
const TOKEN_BURN_OPERATION: &str = "token burn from pool";

/// The longest signature an identity key signs a batch with (BLS12-381), for the size of the
/// largest batch a spend can be.
const LARGEST_BATCH_SIGNATURE_BYTES: usize = 96;

/// How many times a sync sends the signed bytes of a spend again while nothing settles it,
/// before it slows down to one sending per [`REBROADCAST_REFILL_BLOCKS`] blocks.
const MAX_REBROADCASTS: u64 = 3;

/// The blocks that pass between two sendings of a spend whose first [`MAX_REBROADCASTS`]
/// are used up, counted from the height its anchor was proved at before its broadcast.
const REBROADCAST_REFILL_BLOCKS: u64 = 100;

/// How many sendings of `spend` a sync may have claimed by `proven_height`: the first
/// [`MAX_REBROADCASTS`], and one more for every [`REBROADCAST_REFILL_BLOCKS`] blocks the
/// chain has moved on since the spend's anchor was proved.
fn rebroadcasts_allowed(spend: &OpenSpend, proven_height: u64) -> u64 {
    MAX_REBROADCASTS.saturating_add(
        proven_height.saturating_sub(spend.anchor_height) / REBROADCAST_REFILL_BLOCKS,
    )
}

/// One account of a wallet spending its notes in one token's shielded pool, with the identity
/// that signs the spend and pays its fee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenPoolIdentitySpender {
    /// The wallet the account and the identity belong to.
    pub wallet_id: WalletId,
    /// The shielded account whose notes are spent.
    pub account: u32,
    /// The identity that signs the batch and pays its fee.
    pub identity_id: Identifier,
    /// The contract that defines the token.
    pub data_contract_id: Identifier,
    /// The token's position in its contract.
    pub token_contract_position: TokenContractPosition,
}

impl TokenPoolIdentitySpender {
    /// The token's id.
    pub(crate) fn token_id(&self) -> Identifier {
        Identifier::from(calculate_token_id(
            &self.data_contract_id.to_buffer(),
            self.token_contract_position,
        ))
    }

    /// The account whose notes are spent.
    fn subwallet(&self) -> SubwalletId {
        SubwalletId::new(self.wallet_id, self.account)
    }
}

/// What the result proof of an accepted spend shows. Platform answers each kind of spend with
/// the state it writes, and none of these binds the transition that wrote it: an accepted
/// spend is [`ShieldedTokenSpendOutcome::Submitted`] whichever it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpendEvidence {
    /// The nullifiers of the spent notes, shown spent: a transfer inside the pool, or a burn
    /// no group takes part in.
    SpentNullifiers,
    /// The token balance of the identity the spend pays: an unshield to that identity.
    TokenBalanceOf(Identifier),
}

impl SpendEvidence {
    /// Whether `result` is the answer an accepted spend of this kind comes back with.
    fn shown_by(&self, result: &StateTransitionProofResult) -> bool {
        match (self, result) {
            (Self::SpentNullifiers, StateTransitionProofResult::VerifiedShieldedNullifiers(_)) => {
                true
            }
            (
                Self::TokenBalanceOf(recipient),
                StateTransitionProofResult::VerifiedTokenBalance(identity, _),
            ) => identity == recipient,
            _ => false,
        }
    }

    /// What was expected, for the reason of an unconfirmed outcome.
    fn expected(&self) -> String {
        match self {
            Self::SpentNullifiers => "the nullifiers of the spent token notes".to_string(),
            Self::TokenBalanceOf(recipient) => format!("the token balance of {recipient}"),
        }
    }
}

/// What tells one kind of spend from another in the steps they share.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IdentitySpendKind {
    /// The name the kind goes by in logs and in an unconfirmed outcome.
    pub operation: &'static str,
    /// The most token notes one batch of the kind may spend at a protocol version.
    pub max_notes: fn(&PlatformVersion) -> Result<usize, PlatformWalletError>,
    /// What the result proof of an accepted spend of the kind shows.
    pub evidence: SpendEvidence,
    /// What the token's verified contract has to say before a note is held, for a kind the
    /// token's configuration can refuse to this identity. `None` for a kind any holder of
    /// notes may make.
    pub admit: Option<SpendAdmission>,
}

/// A refusal of a spend read from the token's verified contract, before a note is held.
pub(crate) type SpendAdmission =
    fn(&DataContract, &TokenPoolIdentitySpender) -> Result<(), PlatformWalletError>;

/// What a kind of spend builds its bundle from: the notes with their Merkle paths and the
/// anchor the paths lead to.
pub(crate) struct TokenPoolSpendInputs {
    /// The notes the bundle spends.
    pub spends: Vec<SpendableNote>,
    /// The root of the token pool's tree the paths were taken against.
    pub anchor: Anchor,
}

/// A token base transition with every field at its largest, for sizing a batch.
fn largest_base() -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: u64::MAX,
        token_contract_position: u16::MAX,
        data_contract_id: Identifier::from([0xFF; 32]),
        token_id: Identifier::from([0xFF; 32]),
        using_group_info: None,
    })
}

/// The serialized size of a batch carrying `transition` alone, with the batch's own variable
/// fields at their largest and the longest signature an identity key makes.
fn batch_wire_size(transition: TokenTransition) -> Result<u64, ProtocolError> {
    let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([0xFF; 32]),
        transitions: vec![BatchedTransition::Token(transition)],
        user_fee_increase: u16::MAX,
        signature_public_key_id: u32::MAX,
        signature: vec![0xFF; LARGEST_BATCH_SIGNATURE_BYTES].into(),
    }));
    Ok(batch.serialize_to_bytes()?.len() as u64)
}

/// The serialized size of a batch carrying one token shielded transfer of `actions` actions,
/// every variable field at its largest: the actions, the proof at the canonical length
/// Orchard gives a proof over them and the longest signature an identity key makes.
fn transfer_batch_wire_size(actions: usize) -> Result<u64, ProtocolError> {
    batch_wire_size(TokenTransition::ShieldedTransfer(
        TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
            base: largest_base(),
            actions: vec![largest_action(); actions],
            anchor: [0xFF; 32],
            proof: vec![0u8; Proof::expected_proof_size(actions)],
            binding_signature: [0xFF; 64],
        }),
    ))
}

/// [`transfer_batch_wire_size`] for one token unshield, which also carries its amount and
/// the identity it pays.
fn unshield_batch_wire_size(actions: usize) -> Result<u64, ProtocolError> {
    batch_wire_size(TokenTransition::Unshield(TokenUnshieldTransition::V0(
        TokenUnshieldTransitionV0 {
            base: largest_base(),
            amount: u64::MAX,
            recipient_id: Identifier::from([0xFF; 32]),
            actions: vec![largest_action(); actions],
            anchor: [0xFF; 32],
            proof: vec![0u8; Proof::expected_proof_size(actions)],
            binding_signature: [0xFF; 64],
        },
    )))
}

/// [`transfer_batch_wire_size`] for one token burn from its pool, which also carries its
/// amount. This wallet takes no public note for a burn, so the estimate leaves it out.
fn burn_batch_wire_size(actions: usize) -> Result<u64, ProtocolError> {
    batch_wire_size(TokenTransition::BurnFromPool(
        TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
            base: largest_base(),
            amount: u64::MAX,
            actions: vec![largest_action(); actions],
            anchor: [0xFF; 32],
            proof: vec![0u8; Proof::expected_proof_size(actions)],
            binding_signature: [0xFF; 64],
            public_note: None,
        }),
    ))
}

/// The most token notes a batch may spend at `platform_version` when `wire_size` is its
/// size for a bundle of that many actions: the bundle has at most
/// `max_shielded_transition_actions` actions, and the batch must fit
/// `max_state_transition_size`, which every node and DAPI enforce.
fn max_notes_fitting(
    wire_size: fn(usize) -> Result<u64, ProtocolError>,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    let mut fitting = 0;
    for notes in 1..=max_bundle_actions(platform_version) {
        let size = wire_size(token_pool_spend_token_actions(notes))
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
        if validate_state_transition_size(size, platform_version).is_err() {
            break;
        }
        fitting = notes;
    }
    Ok(fitting)
}

/// The most token notes one identity-paid transfer may spend at `platform_version`
/// ([`max_notes_fitting`]). A spend needing more is refused before anything is reserved.
pub(crate) fn max_transfer_notes(
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    max_notes_fitting(transfer_batch_wire_size, platform_version)
}

/// The most token notes one identity-paid unshield may spend at `platform_version`
/// ([`max_notes_fitting`]). A spend needing more is refused before anything is reserved.
pub(crate) fn max_unshield_notes(
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    max_notes_fitting(unshield_batch_wire_size, platform_version)
}

/// The most token notes one burn from a pool may spend at `platform_version`
/// ([`max_notes_fitting`]). A spend needing more is refused before anything is reserved.
pub(crate) fn max_burn_notes(
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    max_notes_fitting(burn_batch_wire_size, platform_version)
}

/// The protocol version a spend is sized and priced at: the network's, which a verified
/// answer shows (`verified_network_version`), when this build knows it, and the SDK's own
/// otherwise. The largest transition grew at protocol version 16, so a batch sized at a pin
/// newer than the network would pass every check here and fit no block there. The batch
/// itself reads the same at every version that serves it.
fn spend_sizing_version(
    sdk_version: &'static PlatformVersion,
    verified_network_version: Option<u32>,
) -> &'static PlatformVersion {
    verified_network_version
        .and_then(|network| PlatformVersion::get(network).ok())
        .unwrap_or(sdk_version)
}

/// The most token notes one spend may take: what fits the network
/// ([`spend_sizing_version`]) and what fits the SDK's own version, whichever is fewer. The
/// SDK refuses to send a transition above the size limit of its own version, so a batch
/// sized for a network ahead of a pinned SDK would be proved, written down and never sent.
fn max_sendable_notes(
    max_notes: fn(&PlatformVersion) -> Result<usize, PlatformWalletError>,
    sdk_version: &'static PlatformVersion,
    verified_network_version: Option<u32>,
) -> Result<usize, PlatformWalletError> {
    let network = max_notes(spend_sizing_version(sdk_version, verified_network_version))?;
    Ok(network.min(max_notes(sdk_version)?))
}

/// A spend built and signed, with what its record keeps of it.
pub(crate) struct BuiltSpend {
    /// The signed batch.
    state_transition: StateTransition,
    /// The identity contract nonce it was built on.
    nonce: IdentityNonce,
    /// The anchor its bundle was proved against.
    anchor: [u8; 32],
    /// The height of the proof that last showed the pool recording the anchor.
    anchor_height: u64,
}

/// Write a built spend down, under the marker its notes are held by, before it is broadcast.
fn record_spend(
    conn: &Connection,
    spender: &TokenPoolIdentitySpender,
    marker: [u8; 32],
    built: &BuiltSpend,
) -> Result<(), PlatformWalletError> {
    let transition = built
        .state_transition
        .serialize_to_bytes()
        .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    conn.execute(
        "INSERT OR REPLACE INTO shielded_token_pool_identity_spends \
         (wallet_id, account_index, token_id, marker, identity_id, data_contract_id, nonce, \
          anchor, anchor_height, transition) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            spender.wallet_id.as_slice(),
            spender.account,
            spender.token_id().as_slice(),
            marker.as_slice(),
            spender.identity_id.as_slice(),
            spender.data_contract_id.as_slice(),
            to_sql_u64(built.nonce, "spend nonce")?,
            built.anchor.as_slice(),
            to_sql_u64(built.anchor_height, "anchor height")?,
            transition
        ],
    )
    .map_err(storage("record spend"))?;
    Ok(())
}

/// One record of `shielded_token_pool_identity_spends`, with what the store shows of the
/// notes it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenSpend {
    /// The account whose notes the spend holds.
    id: SubwalletId,
    /// The token whose pool the notes are in.
    token_id: Identifier,
    /// The marker the notes are held under.
    marker: [u8; 32],
    /// The identity that signed the spend.
    identity_id: Identifier,
    /// The contract the identity's nonce is counted against.
    data_contract_id: Identifier,
    /// The identity contract nonce the spend was built on.
    nonce: IdentityNonce,
    /// The anchor its bundle was proved against.
    anchor: [u8; 32],
    /// The height of the proof that showed the pool recording the anchor before the broadcast.
    anchor_height: u64,
    /// The signed batch as it was broadcast.
    transition: Vec<u8>,
    /// The height a proof first showed the nonce used at, if one did.
    consumed_height: Option<u64>,
    /// The height a proof first showed the pool no longer recording the anchor at, if one did.
    anchor_gone_height: Option<u64>,
    /// How many times a sync sent the batch again.
    rebroadcasts: u64,
    /// How many notes are still held under the marker.
    held_notes: u64,
    /// How many of those the scan has seen spent.
    spent_notes: u64,
}

impl OpenSpend {
    fn delete(&self, conn: &Connection) -> Result<(), PlatformWalletError> {
        forget_spend(conn, self.id, self.token_id, self.marker)
    }
}

/// Drop the record of the spend holding notes under `marker`.
fn forget_spend(
    conn: &Connection,
    id: SubwalletId,
    token_id: Identifier,
    marker: [u8; 32],
) -> Result<(), PlatformWalletError> {
    conn.execute(
        "DELETE FROM shielded_token_pool_identity_spends \
         WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4",
        params![
            id.wallet_id.as_slice(),
            id.account_index,
            token_id.as_slice(),
            marker.as_slice()
        ],
    )
    .map_err(storage("forget spend"))?;
    Ok(())
}

/// Drop the record of the spend holding notes under `marker` when no sync has taken it to
/// send its bytes again ([`claim_rebroadcast`]). `false`: the record stays, claimed or gone.
fn forget_unclaimed_spend(
    conn: &Connection,
    id: SubwalletId,
    token_id: Identifier,
    marker: [u8; 32],
) -> Result<bool, PlatformWalletError> {
    let dropped = conn
        .execute(
            "DELETE FROM shielded_token_pool_identity_spends \
             WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4 \
             AND rebroadcasts = 0",
            params![
                id.wallet_id.as_slice(),
                id.account_index,
                token_id.as_slice(),
                marker.as_slice()
            ],
        )
        .map_err(storage("forget unclaimed spend"))?;
    Ok(dropped > 0)
}

/// Read a 32-byte column.
fn bytes32(bytes: Vec<u8>, what: &str) -> Result<[u8; 32], PlatformWalletError> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        PlatformWalletError::ShieldedStoreError(format!(
            "a spend record's {what} is {} bytes long",
            bytes.len()
        ))
    })
}

/// A record as its row reads.
type OpenSpendRow = (
    (Vec<u8>, u32, Vec<u8>, Vec<u8>),
    (Vec<u8>, Vec<u8>, i64, Vec<u8>, Option<i64>),
    (i64, Vec<u8>, Option<i64>, i64),
    (i64, i64),
);

/// Every record, with the notes each still holds.
fn open_spends(conn: &Connection) -> Result<Vec<OpenSpend>, PlatformWalletError> {
    let mut statement = conn
        .prepare(
            "SELECT r.wallet_id, r.account_index, r.token_id, r.marker, r.identity_id, \
                 r.data_contract_id, r.nonce, r.anchor, r.consumed_height, \
                 r.anchor_height, r.transition, r.anchor_gone_height, r.rebroadcasts, \
                 (SELECT COUNT(*) FROM shielded_token_pool_notes n \
                  WHERE n.wallet_id = r.wallet_id AND n.account_index = r.account_index \
                    AND n.token_id = r.token_id AND n.reserved_by = r.marker), \
                 (SELECT COUNT(*) FROM shielded_token_pool_notes n \
                  WHERE n.wallet_id = r.wallet_id AND n.account_index = r.account_index \
                    AND n.token_id = r.token_id AND n.reserved_by = r.marker AND n.spent = 1) \
             FROM shielded_token_pool_identity_spends r",
        )
        .map_err(storage("read spends"))?;
    let rows: Vec<OpenSpendRow> = statement
        .query_map([], |row| {
            Ok((
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?),
                (
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ),
                (row.get(9)?, row.get(10)?, row.get(11)?, row.get(12)?),
                (row.get(13)?, row.get(14)?),
            ))
        })
        .map_err(storage("read spends"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(storage("read spends"))?;
    rows.into_iter()
        .map(
            |(
                (wallet_id, account_index, token_id, marker),
                (identity_id, data_contract_id, nonce, anchor, consumed_height),
                (anchor_height, transition, anchor_gone_height, rebroadcasts),
                (held_notes, spent_notes),
            )| {
                Ok(OpenSpend {
                    id: SubwalletId::new(bytes32(wallet_id, "wallet id")?, account_index),
                    token_id: Identifier::from(bytes32(token_id, "token id")?),
                    marker: bytes32(marker, "marker")?,
                    identity_id: Identifier::from(bytes32(identity_id, "identity id")?),
                    data_contract_id: Identifier::from(bytes32(data_contract_id, "contract id")?),
                    nonce: from_sql_u64(nonce, "spend nonce")?,
                    anchor: bytes32(anchor, "anchor")?,
                    anchor_height: from_sql_u64(anchor_height, "anchor height")?,
                    transition,
                    consumed_height: consumed_height
                        .map(|height| from_sql_u64(height, "spend height"))
                        .transpose()?,
                    anchor_gone_height: anchor_gone_height
                        .map(|height| from_sql_u64(height, "anchor height"))
                        .transpose()?,
                    rebroadcasts: from_sql_u64(rebroadcasts, "rebroadcasts")?,
                    held_notes: from_sql_u64(held_notes, "held notes")?,
                    spent_notes: from_sql_u64(spent_notes, "spent notes")?,
                })
            },
        )
        .collect()
}

/// The markers of the spends whose records are still there: the holds the sweep leaves alone
/// (`release_orphaned_token_reservations`).
pub(super) fn open_spend_markers(
    conn: &Connection,
) -> Result<BTreeSet<[u8; 32]>, PlatformWalletError> {
    let mut statement = conn
        .prepare("SELECT marker FROM shielded_token_pool_identity_spends")
        .map_err(storage("read spend markers"))?;
    let markers: Vec<Vec<u8>> = statement
        .query_map([], |row| row.get(0))
        .map_err(storage("read spend markers"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(storage("read spend markers"))?;
    markers
        .into_iter()
        .map(|marker| bytes32(marker, "marker"))
        .collect()
}

/// Keep the first height a proof showed the nonce of `spend` used at.
fn mark_consumed(
    conn: &Connection,
    spend: &OpenSpend,
    height: u64,
) -> Result<(), PlatformWalletError> {
    conn.execute(
        "UPDATE shielded_token_pool_identity_spends SET consumed_height = ?5 \
         WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4 \
           AND consumed_height IS NULL",
        params![
            spend.id.wallet_id.as_slice(),
            spend.id.account_index,
            spend.token_id.as_slice(),
            spend.marker.as_slice(),
            to_sql_u64(height, "spend height")?
        ],
    )
    .map_err(storage("mark spend"))?;
    Ok(())
}

/// Keep the first height a proof showed the pool no longer recording the anchor of `spend` at.
fn mark_anchor_gone(
    conn: &Connection,
    spend: &OpenSpend,
    height: u64,
) -> Result<(), PlatformWalletError> {
    conn.execute(
        "UPDATE shielded_token_pool_identity_spends SET anchor_gone_height = ?5 \
         WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4 \
           AND anchor_gone_height IS NULL",
        params![
            spend.id.wallet_id.as_slice(),
            spend.id.account_index,
            spend.token_id.as_slice(),
            spend.marker.as_slice(),
            to_sql_u64(height, "anchor height")?
        ],
    )
    .map_err(storage("mark spend"))?;
    Ok(())
}

/// Claim one more sending of the batch of `spend`: counted when its record is there and has
/// sendings left out of `allowed` ([`rebroadcasts_allowed`]). `false` means nothing may be
/// sent: the record is gone (the spend that wrote it took it back as never delivered) or its
/// sendings are used up.
///
/// The first [`MAX_REBROADCASTS`] are counted one by one. A later one takes all of
/// `allowed`, so that a wallet that was away for many blocks sends once and not once for
/// every stretch of blocks it missed.
fn claim_rebroadcast(
    conn: &Connection,
    spend: &OpenSpend,
    allowed: u64,
) -> Result<bool, PlatformWalletError> {
    let claimed = conn
        .execute(
            "UPDATE shielded_token_pool_identity_spends \
             SET rebroadcasts = CASE WHEN rebroadcasts < ?6 THEN rebroadcasts + 1 ELSE ?5 END \
             WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4 \
             AND rebroadcasts < ?5",
            params![
                spend.id.wallet_id.as_slice(),
                spend.id.account_index,
                spend.token_id.as_slice(),
                spend.marker.as_slice(),
                to_sql_u64(allowed, "rebroadcast bound")?,
                to_sql_u64(MAX_REBROADCASTS, "rebroadcast bound")?
            ],
        )
        .map_err(storage("claim rebroadcast"))?;
    Ok(claimed > 0)
}

/// Give back a claimed sending of `spend` that proved nothing left the wallet.
fn return_rebroadcast(conn: &Connection, spend: &OpenSpend) -> Result<(), PlatformWalletError> {
    conn.execute(
        "UPDATE shielded_token_pool_identity_spends SET rebroadcasts = rebroadcasts - 1 \
         WHERE wallet_id = ?1 AND account_index = ?2 AND token_id = ?3 AND marker = ?4 \
         AND rebroadcasts > 0",
        params![
            spend.id.wallet_id.as_slice(),
            spend.id.account_index,
            spend.token_id.as_slice(),
            spend.marker.as_slice()
        ],
    )
    .map_err(storage("return rebroadcast"))?;
    Ok(())
}

/// The accounts of `wallet_id` with a spend still written down: dropping or re-keying one
/// would drop the record with the notes it holds, while the spend may still execute.
pub(in crate::wallet) fn accounts_with_open_spends(
    conn: &Connection,
    wallet_id: WalletId,
) -> Result<BTreeSet<u32>, PlatformWalletError> {
    let mut statement = conn
        .prepare(
            "SELECT DISTINCT account_index FROM shielded_token_pool_identity_spends \
             WHERE wallet_id = ?1",
        )
        .map_err(storage("read spend accounts"))?;
    let accounts = statement
        .query_map(params![wallet_id.as_slice()], |row| row.get(0))
        .map_err(storage("read spend accounts"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(storage("read spend accounts"))?;
    Ok(accounts)
}

/// What the store alone tells of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalVerdict {
    /// The record holds nothing any more, the scan saw a note it holds spent, or the scan
    /// now holds the pool at the height its anchor was shown pruned at: it goes.
    Settled,
    /// Its notes are held and unspent: only the network can tell more.
    Open,
}

/// Judge `spend` by its notes and by the scan of its pool, which holds the whole pool up to
/// `covered_through`, both read at one moment.
fn judge_locally(spend: &OpenSpend, covered_through: Option<u64>) -> LocalVerdict {
    let pruned_unspent = spend
        .anchor_gone_height
        .is_some_and(|gone| covered_through.is_some_and(|covered| covered >= gone));
    if spend.held_notes == 0 || spend.spent_notes > 0 || pruned_unspent {
        LocalVerdict::Settled
    } else {
        LocalVerdict::Open
    }
}

/// What a proved set of the anchors a pool records tells of a spend whose notes are held and
/// unspent, the scan holding the whole pool up to `covered_through`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorVerdict {
    /// The pool records the anchor: the spend may yet execute.
    Recorded,
    /// The set is older than the one that held the anchor: it tells nothing.
    Unknown,
    /// The anchor is pruned, first shown at this height, and the scan has not reached it:
    /// the spend may have landed unseen below it.
    AwaitingScan(u64),
    /// The anchor is pruned and the scan, which holds the pool at that height, shows the
    /// notes unspent: the spend never landed and no longer can.
    Pruned,
}

/// Judge `spend` against the non-empty anchor set `recorded`, proved at `proven_height`. A
/// pruned root never comes back, so a height already kept wins over a set from a node behind
/// that still holds the anchor. A set lacking the anchor proves it pruned only when it is no
/// older than the set that held it: below that height the anchor may not have been recorded
/// yet.
fn judge_anchor(
    spend: &OpenSpend,
    covered_through: Option<u64>,
    recorded: &HashSet<[u8; 32]>,
    proven_height: u64,
) -> AnchorVerdict {
    let gone_height = match spend.anchor_gone_height {
        Some(gone) => gone,
        None if recorded.contains(&spend.anchor) => return AnchorVerdict::Recorded,
        None if proven_height < spend.anchor_height => return AnchorVerdict::Unknown,
        None => proven_height,
    };
    if covered_through.is_some_and(|covered| covered >= gone_height) {
        AnchorVerdict::Pruned
    } else {
        AnchorVerdict::AwaitingScan(gone_height)
    }
}

/// What a proof of the identity contract nonce tells of a spend whose notes are held and
/// unspent, the scan holding the whole pool up to `covered_through`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NonceVerdict {
    /// The nonce is still unused: the spend may yet execute.
    Executable,
    /// The nonce is used, first shown at this height, and the scan has not reached it: the
    /// spend may have landed unseen.
    AwaitingScan(u64),
    /// The nonce is used and the scan, which holds the pool at that height, shows the notes
    /// unspent: the spend never landed and no longer can.
    Dead,
}

/// Judge `spend` against the nonce word proved at `proven_height`. A nonce once proved used
/// stays used, so a height already kept wins over a proof from a node a block behind that
/// still shows the nonce free.
fn judge_nonce(
    spend: &OpenSpend,
    covered_through: Option<u64>,
    proven_nonce: Option<IdentityNonce>,
    proven_height: u64,
) -> NonceVerdict {
    if spend.consumed_height.is_none()
        && proven_nonce.is_none_or(|stored| identity_nonce_proves_unused(stored, spend.nonce))
    {
        return NonceVerdict::Executable;
    }
    let consumed_height = spend.consumed_height.unwrap_or(proven_height);
    if covered_through.is_some_and(|covered| covered >= consumed_height) {
        NonceVerdict::Dead
    } else {
        NonceVerdict::AwaitingScan(consumed_height)
    }
}

/// Settle the spends written down in `store` (see the module docs), so that the sweep that
/// follows releases the notes of those that are over. Reads the network only for a spend
/// whose notes are still held and unspent, and keeps a record it could not judge.
pub(super) async fn settle_identity_signed_token_spends<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
) {
    if let Err(e) = settle_spends(sdk, store).await {
        warn!(error = %e, "settling identity-paid token pool spends failed; their notes stay held");
    }
}

/// The nonce a proof showed for an identity and a contract (`None`: no nonce yet), and the
/// height it was proved at.
type ProvedNonce = (Option<IdentityNonce>, u64);

/// The anchors a proof showed a pool recording, and the height it was proved at.
type ProvedAnchors = (HashSet<[u8; 32]>, u64);

/// Send the signed bytes of `spend` again, claimed first out of `allowed`
/// ([`claim_rebroadcast`]) so that the
/// count bounds the sendings whatever becomes of this one, and so that nothing is sent for a
/// record its spend took back meanwhile. A sending that proved nothing left the wallet gives
/// its claim back: it used up none of the tries. Any other failure tells nothing: the spend
/// stays as it was.
async fn rebroadcast<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spend: &OpenSpend,
    allowed: u64,
) -> Result<(), PlatformWalletError> {
    let claimed = store
        .read()
        .await
        .with_token_pool_conn(|conn| claim_rebroadcast(conn, spend, allowed))?;
    if !claimed {
        return Ok(());
    }
    let state_transition = match StateTransition::deserialize_from_bytes_trusted(&spend.transition)
    {
        Ok(state_transition) => state_transition,
        Err(e) => {
            warn!(token = %spend.token_id, error = %e, "the kept bytes of a token pool spend do not read");
            return Ok(());
        }
    };
    match broadcast_tracking_delivery(sdk, &state_transition, None).await {
        BroadcastDelivery::Admitted => {
            info!(token = %spend.token_id, nonce = spend.nonce, "token pool spend sent again")
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            info!(token = %spend.token_id, nonce = spend.nonce, error = %e, "sending a token pool spend again failed")
        }
        BroadcastDelivery::NeverDelivered(e) => {
            info!(token = %spend.token_id, nonce = spend.nonce, error = %e, "a token pool spend could not be sent again; a later sync tries");
            store
                .read()
                .await
                .with_token_pool_conn(|conn| return_rebroadcast(conn, spend))?;
        }
    }
    Ok(())
}

async fn settle_spends<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
) -> Result<(), PlatformWalletError> {
    // One read: the notes each record holds and how far each pool's scan reaches are of the
    // same moment, so "unspent" below is unspent at the height the scan covers.
    let (open, covered) = store.read().await.with_token_pool_conn(|conn| {
        let mut open = Vec::new();
        let mut covered = BTreeMap::new();
        for spend in open_spends(conn)? {
            let covered_through = match covered.entry(spend.token_id) {
                Entry::Vacant(pool) => *pool.insert(scan_covered_through(conn, spend.token_id)?),
                Entry::Occupied(pool) => *pool.get(),
            };
            match judge_locally(&spend, covered_through) {
                LocalVerdict::Settled => spend.delete(conn)?,
                LocalVerdict::Open => open.push(spend),
            }
        }
        Ok((open, covered))
    })?;
    if open.is_empty() {
        return Ok(());
    }

    let mut nonces: BTreeMap<(Identifier, Identifier), Option<ProvedNonce>> = BTreeMap::new();
    let mut anchors: BTreeMap<Identifier, Option<ProvedAnchors>> = BTreeMap::new();
    for spend in &open {
        let key = (spend.identity_id, spend.data_contract_id);
        let proved = match nonces.get(&key) {
            Some(proved) => *proved,
            None => {
                let proved = match IdentityContractNonceFetcher::fetch_with_metadata(sdk, key, None)
                    .await
                {
                    Ok((nonce, metadata)) => {
                        Some((nonce.map(|fetched| fetched.0), metadata.height))
                    }
                    Err(e) => {
                        warn!(identity = %spend.identity_id, error = %e, "reading the nonce of a token pool spend failed");
                        None
                    }
                };
                nonces.insert(key, proved);
                proved
            }
        };
        let Some((proven_nonce, proven_height)) = proved else {
            continue;
        };
        let covered_through = covered.get(&spend.token_id).copied().flatten();
        match judge_nonce(spend, covered_through, proven_nonce, proven_height) {
            NonceVerdict::Dead => {
                info!(token = %spend.token_id, nonce = spend.nonce, "token pool spend never landed: its nonce was used without it");
                store
                    .read()
                    .await
                    .with_token_pool_conn(|conn| spend.delete(conn))?;
                continue;
            }
            NonceVerdict::AwaitingScan(height) => {
                store
                    .read()
                    .await
                    .with_token_pool_conn(|conn| mark_consumed(conn, spend, height))?;
                continue;
            }
            NonceVerdict::Executable => {}
        }
        let fetched;
        let recorded = match anchors.get(&spend.token_id) {
            Some(recorded) => recorded,
            None => {
                fetched = match fetch_token_pool_anchor_set_at(sdk, spend.token_id).await {
                    // A pool always keeps its newest anchor: an empty answer tells nothing.
                    Ok((recorded, height)) if !recorded.is_empty() => Some((recorded, height)),
                    Ok(_) => None,
                    Err(e) => {
                        warn!(token = %spend.token_id, error = %e, "reading the anchors of a token pool failed");
                        None
                    }
                };
                anchors.entry(spend.token_id).or_insert(fetched)
            }
        };
        let Some((recorded, proven_height)) = recorded else {
            continue;
        };
        match judge_anchor(spend, covered_through, recorded, *proven_height) {
            AnchorVerdict::Pruned => {
                info!(token = %spend.token_id, nonce = spend.nonce, "token pool spend never landed: its anchor is no longer recorded");
                store
                    .read()
                    .await
                    .with_token_pool_conn(|conn| spend.delete(conn))?;
            }
            AnchorVerdict::AwaitingScan(height) => {
                store
                    .read()
                    .await
                    .with_token_pool_conn(|conn| mark_anchor_gone(conn, spend, height))?;
            }
            AnchorVerdict::Recorded => {
                let allowed = rebroadcasts_allowed(spend, *proven_height);
                rebroadcast(sdk, store, spend, allowed).await?
            }
            AnchorVerdict::Unknown => {}
        }
    }
    Ok(())
}

/// Everything a spend reads before any note is held: that the network serves it, that the
/// token has a pool (which the wallet then watches, so its scan sees the spend land), that
/// the token's configuration lets this identity make a spend of the kind (`kind.admit`), the
/// anchors the pool records and how many notes one spend may take. Then reserves the notes
/// covering `amount`. An `Err` holds nothing.
async fn reserve_spend<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    amount: TokenAmount,
    kind: &IdentitySpendKind,
) -> Result<(Vec<TokenPoolNote>, TokenNoteReservation, HashSet<[u8; 32]>), PlatformWalletError> {
    ensure_positive_amount(amount)?;
    sdk.ensure_protocol_requirement(token_pool_batch_requirement())
        .await?;
    let contract = fetch_shielded_pool_token_contract(
        sdk,
        spender.data_contract_id,
        spender.token_contract_position,
    )
    .await?;
    if let Some(admit) = kind.admit {
        admit(&contract, spender)?;
    }
    let token_id = spender.token_id();
    let watch = ShieldedTokenPoolWatch {
        token_id,
        data_contract_id: spender.data_contract_id,
        token_contract_position: spender.token_contract_position,
    };
    store
        .read()
        .await
        .with_token_pool_conn(|conn| insert_watch(conn, spender.wallet_id, &watch))?;
    let token_anchors = fetch_token_pool_anchor_set(sdk, token_id).await?;
    let max_notes = max_sendable_notes(
        kind.max_notes,
        sdk.version(),
        sdk.protocol_version_info().verified_version,
    )?;
    let (notes, reservation) = reserve_token_notes(
        &*store.read().await,
        spender.subwallet(),
        token_id,
        amount,
        max_notes,
    )?;
    Ok((notes, reservation, token_anchors))
}

/// Refuse a spend whose identity does not hold the credits consensus asks for before it
/// runs a batch with a bundle of `actions` actions.
async fn ensure_identity_holds_floor(
    sdk: &Arc<dash_sdk::Sdk>,
    spender: &TokenPoolIdentitySpender,
    actions: usize,
) -> Result<(), PlatformWalletError> {
    let required: Credits = token_pool_batch_credit_floor(
        actions,
        spend_sizing_version(sdk.version(), sdk.protocol_version_info().verified_version),
    )?;
    // A failed read keeps its typed SDK cause; no balance at all is its own refusal.
    let available = IdentityBalance::fetch(sdk, spender.identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            spender.identity_id,
        ))?;
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id: spender.identity_id,
            required,
            available,
        });
    }
    Ok(())
}

/// The reserved `notes` with their Merkle paths, and the anchor the paths lead to, which has
/// to be one `token_anchors` holds: the pool's root as the wallet's last scan left it.
async fn spend_inputs<S: TokenPoolConnection>(
    store: &RwLock<S>,
    token_id: Identifier,
    notes: &[TokenPoolNote],
    token_anchors: &HashSet<[u8; 32]>,
) -> Result<TokenPoolSpendInputs, PlatformWalletError> {
    let (paths, anchor) = store
        .read()
        .await
        .with_token_pool_conn(|conn| spend_paths(conn, token_id, notes))?;
    ensure_anchor_recorded(token_id, &anchor, token_anchors)?;
    let spends = notes
        .iter()
        .zip(paths)
        .map(|(note, (_, merkle_path))| {
            deserialize_note(&note.note_data)
                .map(|note| SpendableNote { note, merkle_path })
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "the token note at position {} does not deserialize",
                        note.position
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TokenPoolSpendInputs { spends, anchor })
}

fn ensure_anchor_recorded(
    token_id: Identifier,
    anchor: &Anchor,
    token_anchors: &HashSet<[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    if token_anchors.contains(&anchor.to_bytes()) {
        return Ok(());
    }
    Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
        "the shielded pool of token {token_id} does not record the root of the notes this \
         wallet scanned; sync the shielded pools and retry"
    )))
}

/// Write `built` down as the spend holding `reservation`'s notes, broadcast it and wait for
/// the state it affects.
///
/// A broadcast that delivered nothing takes the record back and releases the notes, and
/// only then is the spend reported as not sent: a sync that took the record to send its
/// bytes again ([`claim_rebroadcast`]), or a record that could not be dropped, leaves the
/// spend unconfirmed with its notes held. Any
/// other ending leaves both for a shielded sync to settle
/// ([`settle_identity_signed_token_spends`]): an accepted spend is
/// [`ShieldedTokenSpendOutcome::Submitted`], whose proof shows what its kind writes
/// ([`SpendEvidence`]) without binding this transition, and everything else is
/// [`PlatformWalletError::ShieldedSpendUnconfirmed`].
async fn dispatch_recorded_spend<S: TokenPoolConnection>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    reservation: TokenNoteReservation,
    built: &BuiltSpend,
    kind: &IdentitySpendKind,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError> {
    let operation = kind.operation;
    let marker = reservation.marker();
    let token_id = spender.token_id();
    // Not sent unless it is written down: the sweep would hand an unrecorded spend's notes
    // back while it may still execute.
    if let Err(e) = store
        .read()
        .await
        .with_token_pool_conn(|conn| record_spend(conn, spender, marker, built))
    {
        reservation.release(&*store.read().await);
        return Err(e.before_dispatch());
    }

    let failure = match broadcast_shielded_spend_classified(
        sdk,
        &built.state_transition,
        operation,
        SpendResultWait::AffectedState,
        || Ok(()),
    )
    .await
    {
        Ok((result, _)) if kind.evidence.shown_by(&result) => {
            return Ok(ShieldedTokenSpendOutcome::Submitted);
        }
        Ok((other, _)) => {
            return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation,
                reason: format!(
                    "{} was expected, received {other:?}",
                    kind.evidence.expected()
                ),
            });
        }
        Err(failure) => failure,
    };
    if !failure.never_delivered {
        return Err(failure.error);
    }
    // This broadcast sent nothing, but the bytes are written down: the spend is over only
    // once the record is gone with no sync having taken it. Otherwise the record keeps the
    // notes held and a sync settles it.
    let store = store.read().await;
    let reason = match store.with_token_pool_conn(|conn| {
        forget_unclaimed_spend(conn, spender.subwallet(), token_id, marker)
    }) {
        Ok(true) => {
            reservation.release(&*store);
            return Err(failure.error);
        }
        Ok(false) => format!(
            "its broadcast sent nothing ({}), but a shielded sync took its saved bytes to \
             send them again",
            failure.error
        ),
        Err(e) => {
            warn!(operation, error = %e, "dropping the record of an undelivered spend failed");
            format!(
                "its broadcast sent nothing ({}), but its saved bytes could not be dropped \
                 ({e}) and a shielded sync may send them",
                failure.error
            )
        }
    };
    Err(PlatformWalletError::ShieldedSpendUnconfirmed { operation, reason })
}

/// Spend `spender`'s notes covering `amount` in its token's shielded pool with a batch its
/// identity signs and pays for: every step the kinds of spend share, `build` supplying the
/// transition from the notes and the nonce it is given.
///
/// In order: the protocol version, the token's pool and the wallet's watch of it, the pool's
/// anchors, what the token's configuration says of the kind (`kind.admit`), the reservation
/// of the notes (at most `kind.max_notes` of them), the identity's
/// credits for a bundle of that many actions, the notes' Merkle paths and their anchor, the
/// nonce, the build, the anchor once more (proving takes long enough for the pool to forget
/// it, and Platform charges for a bundle on an anchor it no longer records), then the
/// record, the broadcast and the wait ([`dispatch_recorded_spend`]). Everything before the
/// broadcast is refused as not sent and holds no note.
///
/// The caller holds the wallet's shielded configuration through the call, so no bind drops
/// the account's notes meanwhile.
pub(crate) async fn submit_identity_signed_token_pool_spend<S, B, Fut>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    amount: TokenAmount,
    kind: IdentitySpendKind,
    build: B,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: TokenPoolConnection,
    B: FnOnce(TokenPoolSpendInputs, IdentityNonce) -> Fut,
    Fut: Future<Output = Result<StateTransition, PlatformWalletError>>,
{
    let operation = kind.operation;
    let (notes, reservation, token_anchors) = reserve_spend(sdk, store, spender, amount, &kind)
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
    let token_id = spender.token_id();
    let built = async {
        ensure_identity_holds_floor(sdk, spender, token_pool_spend_token_actions(notes.len()))
            .await?;
        let inputs = spend_inputs(store, token_id, &notes, &token_anchors).await?;
        let anchor = inputs.anchor;
        let nonce = sdk
            .get_identity_contract_nonce(spender.identity_id, spender.data_contract_id, true, None)
            .await?;
        info!(
            operation,
            identity = %spender.identity_id,
            token = %token_id,
            token_notes = notes.len(),
            "token pool spend: notes reserved, building proof"
        );
        let state_transition = build(inputs, nonce).await?;
        let (recorded_now, anchor_height) = fetch_token_pool_anchor_set_at(sdk, token_id).await?;
        ensure_anchor_recorded(token_id, &anchor, &recorded_now)?;
        Ok::<_, PlatformWalletError>(BuiltSpend {
            state_transition,
            nonce,
            anchor: anchor.to_bytes(),
            anchor_height,
        })
    }
    .await;
    let built = match built {
        Ok(built) => built,
        Err(e) => {
            reservation.release(&*store.read().await);
            return Err(e.before_dispatch());
        }
    };
    dispatch_recorded_spend(sdk, store, spender, reservation, &built, &kind).await
}

/// Send `amount` of `spender`'s token from its account's notes in the token's shielded pool
/// to `recipient`, an Orchard address in the same pool (`TokenTransition::ShieldedTransfer`).
/// `keys` authorize the spend of the notes and take the change at the account's default
/// address; the identity signs the batch with `signing_key` through `signer` and pays the fee
/// in credits. No note of the credit pool is spent.
///
/// An accepted transfer is [`ShieldedTokenSpendOutcome::Submitted`]: its notes stay reserved
/// until a shielded sync sees them spent (see the module docs).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_shielded_transfer_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    keys: &OrchardKeySet,
    signing_key: &IdentityPublicKey,
    recipient: &OrchardAddress,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    let change_address = default_orchard_address(&keys.viewing_keys())
        .map_err(PlatformWalletError::before_dispatch)?;
    submit_identity_signed_token_pool_spend(
        sdk,
        store,
        spender,
        amount,
        IdentitySpendKind {
            operation: TOKEN_TRANSFER_OPERATION,
            max_notes: max_transfer_notes,
            evidence: SpendEvidence::SpentNullifiers,
            admit: None,
        },
        |inputs, nonce| async move {
            build_token_shielded_transfer_transition(
                spender.token_id(),
                spender.identity_id,
                spender.data_contract_id,
                spender.token_contract_position,
                inputs.spends,
                recipient,
                amount,
                &change_address,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                inputs.anchor,
                [0u8; 36],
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
    .await
}

/// Move `amount` of `spender`'s token from its account's notes in the token's shielded pool
/// into `recipient_id`'s token balance (`TokenTransition::Unshield`). `keys` authorize the
/// spend of the notes and take the change at the account's default address; the identity
/// signs the batch with `signing_key` through `signer` and pays the fee in credits. No note
/// of the credit pool is spent. The identity that pays need not be the one that receives.
///
/// An amount above the most one transition moves out of a token pool is refused before
/// anything is reserved ([`ensure_token_unshield_amount`]). Whether `recipient_id` exists is
/// Platform's to say: an unshield to an identity that does not is refused there, after the
/// paying identity was charged.
///
/// An accepted unshield is [`ShieldedTokenSpendOutcome::Submitted`]: the recipient's balance
/// its proof shows does not bind this transition, and its notes stay reserved until a
/// shielded sync sees them spent (see the module docs).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_unshield_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    keys: &OrchardKeySet,
    signing_key: &IdentityPublicKey,
    recipient_id: Identifier,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
    ensure_token_unshield_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
    let change_address = default_orchard_address(&keys.viewing_keys())
        .map_err(PlatformWalletError::before_dispatch)?;
    submit_identity_signed_token_pool_spend(
        sdk,
        store,
        spender,
        amount,
        IdentitySpendKind {
            operation: TOKEN_UNSHIELD_OPERATION,
            max_notes: max_unshield_notes,
            evidence: SpendEvidence::TokenBalanceOf(recipient_id),
            admit: None,
        },
        |inputs, nonce| async move {
            build_token_unshield_transition(
                spender.token_id(),
                spender.identity_id,
                spender.data_contract_id,
                spender.token_contract_position,
                inputs.spends,
                recipient_id,
                amount,
                &change_address,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                inputs.anchor,
                [0u8; 36],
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
    .await
}

/// Refuse a burn from the pool that `spender`'s identity may not make by itself, from the
/// token's configuration in its verified contract. Platform charges the identity for a burn
/// it refuses in a block, so what the configuration alone settles is answered here, before
/// any note is held, by the protocol's own reading: the token's manual burning rule, the one
/// a burn of an ordinary balance answers to (`ChangeControlRules::can_make_change`, with the
/// arguments Platform passes for a burn that names no group). A rule that needs a group is
/// refused with the rest: this wallet proposes no group burn from a pool.
///
/// A paused token and the fewest notes its pool must hold for a spend are left to Platform:
/// both are state the configuration does not hold.
fn ensure_identity_may_burn_from_pool(
    contract: &DataContract,
    spender: &TokenPoolIdentitySpender,
) -> Result<(), PlatformWalletError> {
    let token_id = spender.token_id();
    let configuration = contract
        .tokens()
        .get(&spender.token_contract_position)
        .ok_or_else(|| PlatformWalletError::TokenConfigurationUnavailable {
            token_id,
            reason: format!(
                "contract {} has no token at position {}",
                spender.data_contract_id, spender.token_contract_position
            ),
        })?;
    if !configuration.manual_burning_rules().can_make_change(
        &contract.owner_id(),
        configuration.main_control_group(),
        contract.groups(),
        &ActionTaker::SingleIdentity(spender.identity_id),
        ActionGoal::ActionCompletion,
    ) {
        return Err(PlatformWalletError::TokenBurnFromPoolNotPermitted {
            token_id,
            identity_id: spender.identity_id,
            reason: "its manual burning rule does not authorize this identity alone",
        });
    }
    Ok(())
}

/// Destroy `amount` of `spender`'s token from its account's notes in the token's shielded
/// pool (`TokenTransition::BurnFromPool`): the pool and the token's total supply both fall by
/// it, and no balance of any identity changes. `keys` authorize the spend of the notes and
/// take the change at the account's default address; the identity signs the batch with
/// `signing_key` through `signer` and pays the fee in credits. No note of the credit pool is
/// spent, and no group takes part.
///
/// The identity has to be one the token's manual burning rule lets burn by itself
/// ([`ensure_identity_may_burn_from_pool`]), and an amount above the most one transition
/// takes out of a token pool is refused before anything is reserved
/// ([`ensure_token_burn_from_pool_amount`]).
///
/// An accepted burn is [`ShieldedTokenSpendOutcome::Submitted`]: the spent nullifiers its
/// proof shows do not bind this transition, and its notes stay reserved until a shielded
/// sync sees them spent (see the module docs).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn token_burn_from_pool_from_identity<S, Sig, P>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<S>,
    spender: &TokenPoolIdentitySpender,
    keys: &OrchardKeySet,
    signing_key: &IdentityPublicKey,
    amount: TokenAmount,
    signer: &Sig,
    prover: &P,
) -> Result<ShieldedTokenSpendOutcome, PlatformWalletError>
where
    S: TokenPoolConnection,
    Sig: Signer<IdentityPublicKey>,
    P: OrchardProver,
{
    ensure_positive_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
    ensure_token_burn_from_pool_amount(amount).map_err(PlatformWalletError::before_dispatch)?;
    let change_address = default_orchard_address(&keys.viewing_keys())
        .map_err(PlatformWalletError::before_dispatch)?;
    submit_identity_signed_token_pool_spend(
        sdk,
        store,
        spender,
        amount,
        IdentitySpendKind {
            operation: TOKEN_BURN_OPERATION,
            max_notes: max_burn_notes,
            evidence: SpendEvidence::SpentNullifiers,
            admit: Some(ensure_identity_may_burn_from_pool),
        },
        |inputs, nonce| async move {
            build_token_burn_from_pool_transition(
                spender.token_id(),
                spender.identity_id,
                spender.data_contract_id,
                spender.token_contract_position,
                inputs.spends,
                amount,
                &change_address,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                inputs.anchor,
                [0u8; 36],
                None, // public_note: this wallet takes none for a burn
                None, // using_group_info: the identity burns by itself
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
    .await
}

#[cfg(test)]
#[path = "token_pool_identity_spend_tests.rs"]
mod tests;
