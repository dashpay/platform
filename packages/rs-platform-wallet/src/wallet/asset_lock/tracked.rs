//! Asset lock tracking.

use dashcore::{OutPoint, Transaction};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::changeset::{AssetLockEntry, PlatformAddressRecipients, ShieldedRecipientRaw};
use dpp::prelude::Identifier;

/// Asset lock status on Core chain.
///
/// The wallet tracks asset locks from build through consumption. The terminal
/// [`Consumed`](Self::Consumed) state is kept (rather than removed from storage) so historical UI
/// lookups — e.g. the "Transactions" list mapping a funding tx to its locked amount — still resolve
/// after the identity registration / top-up succeeded. The catch-up scanner and any "ready to fund"
/// UI filter on `< InstantSendLocked` so post-Consumed entries don't generate noise.
///
/// NOT `#[non_exhaustive]` by design: every cross-crate match site (FFI, accessors) uses exhaustive
/// arms intentionally so the compiler catches a new variant addition the way `Consumed` was caught
/// — at every status_to_u8 / status_from_u8 / serializer call. Marking the enum `#[non_exhaustive]`
/// would force wildcard arms and silently lose that signal.
///
/// # Schema coupling
///
/// The authoritative SQLite `lifecycle_blob` stores this enum; never reorder existing variants. The
/// `asset_locks.status` TEXT column is a query projection (see `migrations/V001__initial.rs`).
/// `DrainCompleted` and `Refunded` project to `consumed` while their distinct appended blob
/// discriminants retain the receipt. Changes MUST update `sqlite::schema::asset_locks::status_str` and its parity
/// test; a new SQL label also requires `ASSET_LOCK_STATUS_LABELS` and a migration. Verified by the
/// `asset_lock_status_labels_match_enum` unit test in that same module.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AssetLockStatus {
    Built,
    /// A broadcast attempt was not definitely rejected before dispatch. The
    /// status does not assert that a peer or the network accepted it.
    Broadcast,
    InstantSendLocked,
    ChainLocked,
    /// Successfully consumed by an identity registration / top-up.
    Consumed,
    /// Core finality is authenticated, but Platform-side consumption is
    /// unknown. Most entries reach this state after reconstruction from a
    /// **chain-locked** on-chain record rather than live tracking through the
    /// build → broadcast → proof pipeline. It is also the safe state after an
    /// explicit retry receives an unauthenticated "already consumed" report:
    /// the wallet first obtains a ChainLock proof, retains it, and records no
    /// claim that Platform actually consumed the output.
    ///
    /// The restore-scan path (`wallet::asset_lock::sync::reconstruction`) emits this for finalized
    /// asset-lock transactions whose credit outputs pay this wallet's funding accounts. Non-final
    /// detections (mempool / unconfirmed-block sightings) enter as [`Broadcast`](Self::Broadcast) /
    /// [`InstantSendLocked`](Self::InstantSendLocked) like any other pre-finality lock, and are
    /// upgraded to this status when a later record — or the chainlock promotion that buries their
    /// block — proves finality while nothing live is completing them (`enrich_from_record`).
    ///
    /// # Lifecycle vs live flows
    ///
    /// "Nothing live is completing them" is enforced structurally, not by a provenance flag:
    /// enrichment only touches proof-less entries, and a lock a live flow drives leaves the
    /// proof-less window as soon as its proof resolves (the build's and the resume's final write,
    /// `record_flow_proof`). In the one race where a chainlock promotion reaches a still-waiting
    /// live lock first, the live pipeline's own write lands moments later and wins — the transient
    /// recovery classification never sticks ([`after_proof_in_flow`](Self::after_proof_in_flow);
    /// regression: `live_flow_advance_overwrites_chain_lock_recovery_classification`). The only
    /// transition OUT of this status is therefore a live writer: an explicit resume completing the
    /// spend (`Consumed` via `consume_asset_lock`) or re-driving the proof pipeline, or a
    /// reconciliation with the state Platform proves for the outpoint
    /// ([`after_outpoint_state`](Self::after_outpoint_state)). A resume that proves nothing new
    /// keeps this status (`resume_asset_lock` preserves it rather than re-entering the pending
    /// window).
    ///
    /// Core-side finality is therefore guaranteed (a `ChainAssetLockProof` from the record's height
    /// is attached at creation), but **Platform-side consumption is unknown**: the lock may have
    /// long since funded an identity / address top-up, or it may be genuinely unspent stranded
    /// value. Neither `ChainLocked` (which UIs read as "in flight") nor `Consumed` (which claims
    /// success) would be truthful, so this is its own state, excluded from both the pending and the
    /// consumed predicates. An explicit `resume_asset_lock` may consume it — Platform is the
    /// arbiter and rejects an already-spent outpoint with a typed error.
    RecoveredFromChain,
    /// A wallet drain whose lock Platform proved used up in full. Written only by
    /// `complete_wallet_drain`; terminal and never regressed. Unlike generic `Consumed`, this is a
    /// durable drain-completion receipt.
    ///
    /// The proof does not say which transition used the lock, so this is not a proof that the
    /// drain's recipient was paid. Only the holder of the seed can use the lock, and this wallet
    /// uses it for that recipient alone; another installation of the same seed, which rebuilt the
    /// row from the chain without its recipient, can have paid another address.
    DrainCompleted,
    /// An external Platform-address funding whose recorded recipients were **not** paid: the
    /// network could no longer credit them, and Platform credited the whole lock back to this
    /// wallet. Written only by a refund a verified receipt shows executed; terminal and never
    /// regressed. Unlike generic `Consumed`, it says that the recipients the row records got
    /// nothing.
    Refunded,
}

impl AssetLockStatus {
    /// Terminal for generic asset-lock lifecycle and coin-selection purposes.
    /// Drain success requires `DrainCompleted`, not generic `Consumed`.
    pub fn is_consumed(&self) -> bool {
        matches!(self, Self::Consumed | Self::DrainCompleted | Self::Refunded)
    }

    /// Whether the status shows that the funding transaction reached the network and is final
    /// there. A `Built` or `Broadcast` lock may never have been accepted.
    pub fn is_accepted_by_core(&self) -> bool {
        match self {
            Self::Built | Self::Broadcast => false,
            Self::InstantSendLocked
            | Self::ChainLocked
            | Self::Consumed
            | Self::RecoveredFromChain
            | Self::DrainCompleted
            | Self::Refunded => true,
        }
    }

    /// Whether this terminal status also says how the lock was used. No later snapshot replaces
    /// it, a generic `Consumed` included.
    pub fn is_completion_receipt(&self) -> bool {
        matches!(self, Self::DrainCompleted | Self::Refunded)
    }

    /// Whether a resume can still take the lock on: it has no evidence of a
    /// Platform spend.
    pub fn is_resumable(&self) -> bool {
        matches!(
            self,
            Self::Built | Self::Broadcast | Self::InstantSendLocked | Self::ChainLocked
        )
    }

    /// The status a row at `self` takes when `proof` is attached to it, or `None` when the row
    /// stays as it is. Evaluated on the row's current status, under the write that applies it.
    ///
    /// - A row without a ChainLock proof takes the status of the proof.
    /// - A [`ChainLocked`](Self::ChainLocked) row keeps its proof against a late InstantSend one:
    ///   only a rejected proof height takes a row off its ChainLock proof, and that has its own
    ///   write.
    /// - A [`RecoveredFromChain`](Self::RecoveredFromChain) row keeps its status: a proof says
    ///   nothing about Platform's use of the lock. A ChainLock proof replaces the one it holds,
    ///   as on a `ChainLocked` row; heights are not compared.
    /// - A consumed row is never touched.
    pub(crate) fn after_proof(&self, proof: &AssetLockProof) -> Option<Self> {
        let chain = matches!(proof, AssetLockProof::Chain(_));
        match self {
            Self::Built | Self::Broadcast | Self::InstantSendLocked => Some(if chain {
                Self::ChainLocked
            } else {
                Self::InstantSendLocked
            }),
            Self::ChainLocked | Self::RecoveredFromChain => chain.then(|| self.clone()),
            Self::Consumed | Self::DrainCompleted | Self::Refunded => None,
        }
    }

    /// [`after_proof`](Self::after_proof) for a flow that has driven the lock since it read the
    /// row at `seen`.
    ///
    /// One case differs. The chain adapter classifies a proof-less `Broadcast` or
    /// `InstantSendLocked` row as [`RecoveredFromChain`](Self::RecoveredFromChain) when a
    /// ChainLock buries its transaction, even while a flow is still waiting for that lock's proof.
    /// A flow that read the row before it held a proof (`Built` or `Broadcast`) therefore
    /// replaces that classification with the status of its own proof, so a lock that is still
    /// being completed stays resumable.
    ///
    /// A flow that read a row already holding a proof cannot have met the adapter, which leaves
    /// such rows alone: a `RecoveredFromChain` it finds is a consumption-unknown mark and stays.
    pub(crate) fn after_proof_in_flow(&self, seen: &Self, proof: &AssetLockProof) -> Option<Self> {
        match (self, seen) {
            (Self::RecoveredFromChain, Self::Built | Self::Broadcast) => Some(match proof {
                AssetLockProof::Instant(_) => Self::InstantSendLocked,
                AssetLockProof::Chain(_) => Self::ChainLocked,
            }),
            _ => self.after_proof(proof),
        }
    }

    /// The status a row at `self` takes once Platform proved `state` for its outpoint, or `None`
    /// when the row stays as it is. `holds_chain_proof` is whether the row holds a ChainLock
    /// proof. Evaluated on the current row, under the write that applies it.
    ///
    /// - An outpoint proved used up makes the row [`Consumed`](Self::Consumed).
    /// - An outpoint proved to hold value (never used, or used in part) takes a
    ///   [`RecoveredFromChain`](Self::RecoveredFromChain) row back to
    ///   [`ChainLocked`](Self::ChainLocked): its use is no longer unknown. Only a row that holds
    ///   its ChainLock proof moves, since a resume of a `ChainLocked` row needs one.
    /// - Any other row keeps its status, and a consumed row is never touched.
    pub(crate) fn after_outpoint_state(
        &self,
        holds_chain_proof: bool,
        state: &StoredAssetLockInfo,
    ) -> Option<Self> {
        if self.is_consumed() {
            return None;
        }
        match state {
            StoredAssetLockInfo::FullyConsumed => Some(Self::Consumed),
            StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_) => {
                (*self == Self::RecoveredFromChain && holds_chain_proof)
                    .then_some(Self::ChainLocked)
            }
        }
    }
}

/// A tracked asset lock. Private keys are NOT stored here — they're
/// re-derived from funding_type + identity_index via key-wallet's Wallet.
#[derive(Debug, Clone)]
pub struct TrackedAssetLock {
    /// Stable host operation identifier, retained through consumption and restart.
    pub operation_id: Option<[u8; 16]>,
    /// The outpoint identifying this credit output (txid + vout).
    pub out_point: OutPoint,
    pub transaction: Transaction,
    /// Index the funding sources were resolved at — the standard
    /// (BIP44/BIP32) family index handed to the build.
    pub account_index: u32,
    pub funding_type: AssetLockFundingType,
    /// The identity slot of a registration or a bound top-up, 0 for every other lock.
    /// [`UNKNOWN_REGISTRATION_SLOT`](super::UNKNOWN_REGISTRATION_SLOT) for a registration lock
    /// rebuilt from the chain, until a resume takes a slot for it.
    pub identity_index: u32,
    pub amount: u64,
    pub status: AssetLockStatus,
    /// The proof, available once IS-locked or ChainLocked.
    pub proof: Option<AssetLockProof>,
    /// The Orchard recipient a shielded funding (Type 18) was built to pay, recorded with the row
    /// before the lock is dispatched and immutable afterwards, so a resume pays the recipient the
    /// user confirmed rather than whatever the resuming call passes. `None` for every other funding
    /// type and for shielded locks tracked before the recipient was recorded (those keep accepting
    /// the resuming caller's recipient).
    pub shielded_recipient: Option<ShieldedRecipientRaw>,
    /// The identity an unbound identity top-up (`IdentityTopUpNotBound`) was
    /// built to pay, recorded with the row before the lock is dispatched, or
    /// assigned later by the user to a lock that had none; immutable once
    /// set. A resume pays this identity and refuses any other. `None` for
    /// every other funding type, and for an unbound lock nothing recorded a
    /// recipient for (one rebuilt from the chain after a restore, or recovered
    /// from a host's record): such a lock is resumable only once a recipient
    /// is assigned, since its credit output names no identity and it may have
    /// been meant for someone else, and the assignment needs the caller's
    /// acknowledgement that Platform may already have used it.
    pub identity_recipient: Option<Identifier>,
    /// Minimum payout confirmed when building a wallet drain. Absent for legacy and other locks.
    pub minimum_recipient_credits: Option<u64>,
    /// The Platform addresses an external Platform-address funding
    /// (`fund_from_asset_lock_external`) was built to pay, recorded with the
    /// row before the lock is dispatched and immutable afterwards, so a
    /// resume can tell a lock built to pay a third party from an owned one.
    /// `None` for every other
    /// funding, for an owned Platform-address funding, and for a
    /// Platform-address lock tracked before recipients were recorded or
    /// rebuilt from the chain (the wallet cannot tell those
    /// from an owned funding, so the caller names the payees).
    pub platform_address_recipients: Option<PlatformAddressRecipients>,
}

impl TrackedAssetLock {
    /// An unbound identity top-up with no recorded recipient and a live
    /// status: its funds may be recoverable (the wallet holds the credit
    /// output's key), but the identity it was meant to pay is unknown, so no
    /// resume pays it until the user assigns one. It was not built with a
    /// recipient, so the assignment needs the caller's acknowledgement that
    /// Platform may already have used it
    /// ([`PlatformWalletError::AssetLockConsumptionUnknown`](crate::error::PlatformWalletError::AssetLockConsumptionUnknown)
    /// otherwise).
    ///
    /// A [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) lock is
    /// excluded: Platform has most likely consumed it long ago (every past
    /// top-up rebuilt from the chain after a restore from the seed lands
    /// there), and nothing has proved yet that it did not, so listing it would
    /// mostly offer spent locks. It may still be assigned with the
    /// acknowledgement.
    pub fn is_unassigned_identity_top_up(&self) -> bool {
        self.funding_type == AssetLockFundingType::IdentityTopUpNotBound
            && self.identity_recipient.is_none()
            && !self.status.is_consumed()
            && self.status != AssetLockStatus::RecoveredFromChain
    }
}

impl From<&TrackedAssetLock> for AssetLockEntry {
    fn from(lock: &TrackedAssetLock) -> Self {
        Self {
            operation_id: lock.operation_id,
            out_point: lock.out_point,
            transaction: lock.transaction.clone(),
            account_index: lock.account_index,
            funding_type: lock.funding_type,
            identity_index: lock.identity_index,
            amount_duffs: lock.amount,
            status: lock.status.clone(),
            proof: lock.proof.clone(),
            shielded_recipient: lock.shielded_recipient,
            identity_recipient: lock.identity_recipient,
            minimum_recipient_credits: lock.minimum_recipient_credits,
            platform_address_recipients: lock.platform_address_recipients.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::Txid;
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::version::PlatformVersion;

    use AssetLockStatus::{
        Broadcast, Built, ChainLocked, Consumed, DrainCompleted, InstantSendLocked,
        RecoveredFromChain, Refunded,
    };

    fn chain() -> AssetLockProof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::new(Txid::from_byte_array([0x24; 32]), 0),
        })
    }

    fn instant() -> AssetLockProof {
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: Vec::new(),
            output: Vec::new(),
            special_transaction_payload: None,
        };
        AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            transaction,
            0,
        ))
    }

    fn unspent_states() -> [StoredAssetLockInfo; 2] {
        [
            StoredAssetLockInfo::NotPresent,
            StoredAssetLockInfo::PartiallyConsumed(
                AssetLockValue::new(100, Vec::new(), 40, Vec::new(), PlatformVersion::latest())
                    .unwrap(),
            ),
        ]
    }

    #[test]
    fn should_consume_any_unconsumed_row_whose_outpoint_is_proved_used_up() {
        for current in [
            Built,
            Broadcast,
            InstantSendLocked,
            ChainLocked,
            RecoveredFromChain,
        ] {
            for holds_chain_proof in [true, false] {
                assert_eq!(
                    current.after_outpoint_state(
                        holds_chain_proof,
                        &StoredAssetLockInfo::FullyConsumed
                    ),
                    Some(Consumed),
                    "{current:?}"
                );
            }
        }
    }

    #[test]
    fn should_repair_only_a_recovered_row_holding_a_chain_proof_when_the_outpoint_holds_value() {
        for state in unspent_states() {
            assert_eq!(
                RecoveredFromChain.after_outpoint_state(true, &state),
                Some(ChainLocked)
            );
            assert_eq!(RecoveredFromChain.after_outpoint_state(false, &state), None);
            for current in [Built, Broadcast, InstantSendLocked, ChainLocked] {
                assert_eq!(
                    current.after_outpoint_state(true, &state),
                    None,
                    "{current:?}"
                );
            }
        }
    }

    #[test]
    fn should_leave_a_consumed_row_as_it_is_whatever_the_outpoint_state() {
        for current in [Consumed, DrainCompleted, Refunded] {
            for state in unspent_states()
                .into_iter()
                .chain([StoredAssetLockInfo::FullyConsumed])
            {
                assert_eq!(
                    current.after_outpoint_state(true, &state),
                    None,
                    "{current:?}"
                );
            }
        }
    }

    #[test]
    fn should_take_the_status_of_the_proof_on_a_row_without_a_chain_proof() {
        for current in [Built, Broadcast, InstantSendLocked] {
            assert_eq!(
                current.after_proof(&instant()),
                Some(InstantSendLocked),
                "{current:?}"
            );
            assert_eq!(
                current.after_proof(&chain()),
                Some(ChainLocked),
                "{current:?}"
            );
        }
    }

    #[test]
    fn should_keep_a_chain_locked_row_against_a_late_instant_proof() {
        assert_eq!(ChainLocked.after_proof(&instant()), None);
        assert_eq!(ChainLocked.after_proof(&chain()), Some(ChainLocked));
    }

    #[test]
    fn should_keep_a_recovered_row_recovered_and_take_only_a_chain_proof() {
        assert_eq!(RecoveredFromChain.after_proof(&instant()), None);
        assert_eq!(
            RecoveredFromChain.after_proof(&chain()),
            Some(RecoveredFromChain)
        );
    }

    #[test]
    fn should_never_touch_a_consumed_row() {
        for current in [Consumed, DrainCompleted, Refunded] {
            for seen in [Built, Broadcast, ChainLocked, RecoveredFromChain] {
                for proof in [instant(), chain()] {
                    assert_eq!(current.after_proof(&proof), None, "{current:?}");
                    assert_eq!(
                        current.after_proof_in_flow(&seen, &proof),
                        None,
                        "{current:?} seen at {seen:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn should_let_a_flow_that_read_an_unproved_row_replace_a_recovered_classification() {
        for seen in [Built, Broadcast] {
            assert_eq!(
                RecoveredFromChain.after_proof_in_flow(&seen, &instant()),
                Some(InstantSendLocked),
                "{seen:?}"
            );
            assert_eq!(
                RecoveredFromChain.after_proof_in_flow(&seen, &chain()),
                Some(ChainLocked),
                "{seen:?}"
            );
        }
    }

    #[test]
    fn should_keep_a_recovered_mark_for_a_flow_that_read_a_row_with_a_proof() {
        for seen in [InstantSendLocked, ChainLocked, RecoveredFromChain] {
            assert_eq!(
                RecoveredFromChain.after_proof_in_flow(&seen, &instant()),
                None,
                "{seen:?}"
            );
            assert_eq!(
                RecoveredFromChain.after_proof_in_flow(&seen, &chain()),
                Some(RecoveredFromChain),
                "{seen:?}"
            );
        }
    }
}
