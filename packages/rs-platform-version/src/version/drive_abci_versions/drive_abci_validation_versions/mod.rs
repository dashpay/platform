pub mod v1;
pub mod v10;
pub mod v11;
pub mod v12;
pub mod v13;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;
pub mod v8;
pub mod v9;

use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

#[derive(Clone, Debug, Default)]
pub struct DriveAbciValidationVersions {
    pub state_transitions: DriveAbciStateTransitionValidationVersions,
    pub has_nonce_validation: FeatureVersion,
    pub has_address_witness_validation: FeatureVersion,
    pub validate_address_witnesses: FeatureVersion,
    pub validate_shielded_proof: FeatureVersion,
    pub validate_minimum_shielded_fee: FeatureVersion,
    pub process_state_transition: FeatureVersion,
    pub state_transition_to_execution_event_for_check_tx: FeatureVersion,
    /// Refuses, unpaid, a state transition a paused or switched-off emergency switch gates.
    /// `None` (not active) before protocol version 16.
    pub validate_emergency_switches: OptionalFeatureVersion,
    /// Refuses, unpaid, a withdrawal that reserves more than the Core-anchored limit's floor
    /// while Platform holds fewer total credits than
    /// `SystemLimits::large_withdrawal_min_total_credits`. `None` (not active) before protocol
    /// version 16.
    pub validate_large_withdrawal_total_credits: OptionalFeatureVersion,
    /// How many SHA-256 blocks a hash of a number of bytes is charged for
    /// (`sha256_block_count` in drive-abci): 0 narrows the length to 16 bits before dividing
    /// it by the block size, which counts every length up to 65,535 bytes right and wraps
    /// past it; 1, from protocol version 16, divides first and holds the count at `u16::MAX`.
    /// The transition size keeps signable bytes within 16 bits at every version, but a stored
    /// document a moderator's deletion or restore hashes is not held to it.
    pub sha256_block_count: FeatureVersion,
    pub penalties: PenaltyAmounts,
    pub event_constants: DriveAbciValidationConstants,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciValidationConstants {
    pub maximum_vote_polls_to_process: u16,
    pub maximum_contenders_to_consider: u16,
    /// Minimum number of encrypted notes in the shielded pool before outgoing
    /// transitions (Unshield, ShieldedWithdrawal) are allowed. This ensures a
    /// sufficient anonymity set before funds can leave the pool.
    pub minimum_pool_notes_for_outgoing: u64,
    /// Number of blocks of anchors to retain. Anchors older than this are
    /// pruned at the end of each block. Clients must use an anchor no older
    /// than this many blocks when building shielded transactions.
    pub shielded_anchor_retention_blocks: u64,
    /// Anchor pruning is only performed every N blocks to avoid unnecessary
    /// GroveDB work on every block. Must evenly divide
    /// `shielded_anchor_retention_blocks`. `0` where a pool prunes whenever it changes.
    pub shielded_anchor_pruning_interval: u64,
    /// The length of the stretches of time whose first blocks Drive marks, in ms. The anchor that
    /// one of them began with stays as long as its mark. `0` before protocol version 18, which
    /// marks none.
    pub block_mark_interval_ms: u64,
    /// How long a mark stays, in ms.
    pub block_mark_retention_ms: u64,
    /// Per-bundle fee (in credits) for Halo 2 ZK proof verification.
    /// Benchmarked at ~30x per-action signature verification cost.
    pub shielded_proof_verification_fee: u64,
    /// Per-action fee (in credits) for processing: RedPallas spend auth signature
    /// verification, nullifier duplicate check, and tree insertion.
    pub shielded_per_action_processing_fee: u64,
    /// Per-action long-term storage allowance, in bytes, priced at the full
    /// storage rate (disk + processing credits per byte) by
    /// `compute_minimum_shielded_fee` — the flat storage component every
    /// pool-paid shielded transition carries per action.
    ///
    /// The physical payload is 344 bytes: 312 in the BulkAppendTree — 32
    /// (`cmx`) + 32 (`rho`) + 32 (`cv_net`, stored unencrypted for OVK
    /// recovery) + 216 (the `DashMemo` Orchard `TransmittedNoteCiphertext`:
    /// `epk(32) || enc_ciphertext(104) || out_ciphertext(80)`) — plus 32 in
    /// the nullifier tree. The allowance may exceed that to cover what the
    /// metering actually charges per append under the GroveVersion in force
    /// (Merk node framing, dense path records, the amortized chunk-blob
    /// framing).
    pub shielded_storage_bytes_per_action: u64,
    /// Effective bytes per action added by `compute_shielded_identity_balance_write_fee_v0`
    /// to cover the estimated processing of identity-paid note and nullifier writes.
    /// This is an admission allowance, not a physical payload size or a charged fee.
    pub shielded_identity_action_write_storage_bytes: u64,
    /// Flat effective-byte allowance read by `compute_shielded_identity_balance_write_fee_v0`
    /// for estimated identity nonce/balance writes and the complete validation context.
    pub shielded_identity_balance_write_storage_bytes: u64,
    /// Flat effective-byte allowance `compute_shielded_unshield_fee_v0` adds for the single
    /// `AddBalanceToAddress` write an `Unshield` performs, priced at the full storage rate
    /// (disk + processing credits per byte). It is sized to the storage a balance written to
    /// a new address takes, the worst case: 6,075,000 credits for an address with a 21 byte
    /// key, 222 effective bytes, and from protocol version 16, where a `P2pqkh` address has a
    /// 33 byte key, 6,723,000 credits, 246 effective bytes. The pool pays this flat fee and
    /// the storage actually written is booked from it first, so an allowance below the
    /// storage would take the difference from what the proposer is paid for processing.
    pub shielded_unshield_address_storage_bytes: u64,
    /// Maximum surplus (in credits) that a `ShieldFromAssetLock` may implicitly
    /// donate to the fee pools when no `surplus_output` address is set. Above this
    /// cap the transition is rejected so a client cannot accidentally forfeit a
    /// large asset-lock remainder. 20,000,000,000 credits = 0.2 Dash.
    pub shielded_implicit_fee_cap: u64,
    /// Allowed exit denominations (in credits) for `IdentityCreateFromShieldedPool`.
    /// 0.1, 0.3, 0.5, 1.0 DASH = {10, 30, 50, 100} × 10^9 credits. The exit amount is
    /// restricted to this small fixed set so every identity-creation exit of a given size
    /// is indistinguishable on-chain, maximizing the anonymity set (mirroring the exact-fee
    /// uniformity already enforced for `ShieldedTransfer`). Empty pre-v12 so the transition
    /// is gated off until the shielded family activates.
    pub shielded_identity_create_denominations: &'static [u64],
}

impl DriveAbciValidationConstants {
    /// The most marks of blocks that there can be.
    pub fn max_block_marks(&self) -> u64 {
        match self.block_mark_interval_ms {
            0 => 0,
            // The first and the last of them can lie in stretches that are not over.
            interval => self.block_mark_retention_ms / interval + 2,
        }
    }

    /// Maximum number of shielded anchors the retention policy can keep on disk
    /// at once.
    ///
    /// This is a corollary of the anchor recording and pruning algorithm, and
    /// must stay in sync with it:
    ///
    /// * at most one anchor is recorded per block (`Drive::record_anchor_if_changed`
    ///   only writes when the pool root changes), and
    /// * pruning removes every anchor older than `shielded_anchor_retention_blocks`
    ///   on each `shielded_anchor_pruning_interval` boundary
    ///   (`Platform::prune_shielded_pool_anchors_v0`).
    ///
    /// Between two prune boundaries the retained set therefore spans at most
    /// `shielded_anchor_retention_blocks + shielded_anchor_pruning_interval`
    /// distinct heights, so that sum is the worst-case count. From protocol version 18 on there is
    /// one more for every mark (`Drive::prune_shielded_pool_anchors`).
    ///
    /// Callers that must bound work against the retained set (e.g. the
    /// unpaginated V0 shielded-anchors query) should derive their limits from
    /// this value rather than re-deriving the bound from the raw constants, so
    /// they stay coupled to the pruning algorithm. Returns `None` only if the
    /// configured policy overflows `u64`.
    pub fn max_retained_shielded_anchors(&self) -> Option<u64> {
        self.shielded_anchor_retention_blocks
            .checked_add(self.shielded_anchor_pruning_interval)?
            .checked_add(self.max_block_marks())
    }
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciStateTransitionValidationVersion {
    pub basic_structure: OptionalFeatureVersion,
    pub advanced_structure: OptionalFeatureVersion,
    /// The check of the proofs of possession of the keys a transition registers: that each new
    /// key signed the transition. It is read for three transitions:
    /// - identity create, by `advanced_structure` 0, 1 and 2;
    /// - identity create from addresses, by `advanced_structure` 0 and 1;
    /// - identity update, by `advanced_structure` 1 and, at every protocol version, by check tx.
    ///
    /// The later `advanced_structure` generations of the three verify the proofs through the
    /// transition's authorization instead, and `advanced_structure` 0 of identity update has the
    /// check in its own body. Check tx still reads the slot for an identity update then, so it
    /// stays `Some` there.
    ///
    /// Nothing reads it for any other transition. `DRIVE_ABCI_VALIDATION_VERSIONS_V10` also sets
    /// `Some(0)` for identity key limits update, contract user moderation, contract fee claim and
    /// shield from identity. These register no key, so there is no such check to select: the
    /// signature of the identity that sends them is verified by
    /// `validate_state_transition_identity_signed`, as for the other transitions an identity
    /// signs, which have `None` here. Identity create from the shielded pool registers keys and
    /// has `None`: its proofs of possession are verified with its shielded proof.
    pub identity_signatures: OptionalFeatureVersion,
    pub nonce: OptionalFeatureVersion,
    pub state: FeatureVersion,
    pub transform_into_action: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciStateTransitionValidationVersions {
    pub common_validation_methods: DriveAbciStateTransitionCommonValidationVersions,
    pub max_asset_lock_usage_attempts: u16,
    pub identity_create_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_update_state_transition: DriveAbciStateTransitionValidationVersion,
    /// `IdentityKeyLimitsUpdate` (protocol version 14): every gate is `None` before V10.
    pub identity_key_limits_update_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_top_up_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_credit_withdrawal_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_credit_withdrawal_state_transition_purpose_matches_requirements: FeatureVersion,
    pub identity_credit_transfer_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_credit_transfer_to_addresses_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion,
    pub masternode_vote_state_transition_balance_pre_check: FeatureVersion,
    pub contract_create_state_transition: DriveAbciStateTransitionValidationVersion,
    pub contract_update_state_transition: DriveAbciStateTransitionValidationVersion,
    /// `ContractUserModeration` (protocol version 14).
    pub contract_user_moderation_state_transition: DriveAbciStateTransitionValidationVersion,
    pub contract_fee_claim_state_transition: DriveAbciStateTransitionValidationVersion,
    /// Validation of the `refersTo` reference declarations a contract's
    /// document types carry, run at contract create and update. Only
    /// reachable from contract create/update state validation 1 and above.
    /// From 1, contract create and update also check the leaves of the
    /// contract's shared roles.
    pub data_contract_reference_validation: FeatureVersion,
    pub batch_state_transition: DriveAbciDocumentsStateTransitionValidationVersions,
    pub identity_create_from_addresses_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_top_up_from_addresses_state_transition: DriveAbciStateTransitionValidationVersion,

    pub address_credit_withdrawal: DriveAbciStateTransitionValidationVersion,
    pub address_funds_from_asset_lock: DriveAbciStateTransitionValidationVersion,
    pub address_funds_transfer: DriveAbciStateTransitionValidationVersion,

    pub shield_state_transition: DriveAbciStateTransitionValidationVersion,
    pub shielded_transfer_state_transition: DriveAbciStateTransitionValidationVersion,
    pub unshield_state_transition: DriveAbciStateTransitionValidationVersion,
    pub shield_from_asset_lock_state_transition: DriveAbciStateTransitionValidationVersion,
    pub shielded_withdrawal_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_create_from_shielded_pool_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub shield_from_identity_state_transition: DriveAbciStateTransitionValidationVersion,
    pub identity_top_up_from_shielded_pool_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub token_shielded_transfer_with_shielded_fee_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub token_unshield_with_shielded_fee_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub token_purchase_from_shielded_pool_state_transition:
        DriveAbciStateTransitionValidationVersion,
    pub private_document_create_from_shielded_pool_state_transition:
        DriveAbciStateTransitionValidationVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciStateTransitionCommonValidationVersions {
    pub asset_locks: DriveAbciAssetLockValidationVersions,
    pub validate_identity_public_key_contract_bounds: FeatureVersion,
    /// Rejects a public key in creation whose expiry is not after the block time. Public keys
    /// cannot carry an expiry before protocol version 14, so earlier tables keep it `None`.
    pub validate_identity_public_keys_limits: OptionalFeatureVersion,
    pub validate_identity_public_key_ids_dont_exist_in_state: FeatureVersion,
    pub validate_identity_public_key_ids_exist_in_state: FeatureVersion,
    pub validate_state_transition_identity_signed: FeatureVersion,
    pub validate_unique_identity_public_key_hashes_in_state: FeatureVersion,
    pub validate_master_key_uniqueness: FeatureVersion,
    pub validate_non_masternode_identity_exists: FeatureVersion,
    pub validate_identity_exists: FeatureVersion,
}

/// All of these penalty amounts are in credits
#[derive(Clone, Debug, Default)]
pub struct PenaltyAmounts {
    pub identity_id_not_correct: u64,
    pub unique_key_already_present: u64,
    pub validation_of_added_keys_structure_failure: u64,
    pub validation_of_added_keys_proof_of_possession_failure: u64,
    /// Penalty for address funding with insufficient funds for outputs
    pub address_funds_insufficient_balance: u64,
    /// Penalty for submitting a shield transition with an invalid ZK proof
    pub shielded_proof_verification_failure: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DriveAbciAssetLockValidationVersions {
    pub fetch_asset_lock_transaction_output_sync: FeatureVersion,
    pub verify_asset_lock_is_not_spent_and_has_enough_balance: FeatureVersion,
    /// Validation of an instant asset lock proof: the asset lock has enough left to spend, and a
    /// recent quorum signed its instant lock. The generation says when the signature is not checked:
    /// 0 skips it for a partly spent asset lock and on a mempool recheck.
    pub validate_instant_asset_lock_proof: FeatureVersion,
    /// Validation of a chain asset lock proof: Platform has reached the core height the proof
    /// names, and the asset lock has enough left to spend. The generation says when the height is
    /// not checked: 0 skips it on a mempool recheck.
    pub validate_chain_asset_lock_proof: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciDocumentsStateTransitionValidationVersions {
    pub basic_structure: FeatureVersion,
    pub advanced_structure: FeatureVersion,
    pub revision: FeatureVersion,
    pub state: FeatureVersion,
    pub transform_into_action: FeatureVersion,
    /// Versions the action emitted when a per-transition validation fails
    /// inside [`transform_document_transition`].
    ///
    /// - `0` (PROTOCOL_VERSION_11 and below): errors-only, no action data.
    ///   The empty action flowed through the legacy
    ///   `flatten` / `merge_many` aggregators as `Some(empty_vec)` and was
    ///   accounted as `PaidConsensusError`, but no `BumpIdentityDataContractNonce`
    ///   drive op was created — so the user only paid the bare-bump fee
    ///   and the contract nonce never advanced.
    /// - `1` (PROTOCOL_VERSION_12+): emit a `BumpIdentityDataContractNonce`
    ///   action so the user pays for the validation work that already ran
    ///   (fetch + ownership/revision check) and the contract nonce advances.
    ///
    /// [`transform_document_transition`]: crate
    pub failed_per_transition_action: FeatureVersion,
    /// Versions the contract moderation gate the batch transformer runs for the document
    /// transitions of one contract: the signer's status read, the refusal of a banned or
    /// suspended signer, and the collection of a lapsed suspension for the batch to sweep
    /// (`contract_moderation_gate`).
    ///
    /// - `None` (protocol version 13 and below): no gate. Contract moderation does not exist,
    ///   and the shared transformer does exactly what it did before it.
    /// - `Some(0)` (protocol version 14+): the gate runs for a contract whose config declares
    ///   moderation.
    /// - `Some(1)` (protocol version 16+): generation 0, a barred signer's deletion on a document
    ///   type with permissions carrying the bar on, for delete state validation to judge.
    pub contract_moderation_gate: OptionalFeatureVersion,
    /// Versions the
    /// `fetch_documents_for_transitions_knowing_contract_and_document_type`
    /// helper. v0 (PROTOCOL_VERSION_11 and below) passes `epoch=None`
    /// to `query_documents` and doesn't bill the cost. v1
    /// (PROTOCOL_VERSION_12+) passes `Some(epoch)` and bills via
    /// `execution_context.add_operation`.
    pub fetch_documents_for_transitions_knowing_contract_and_document_type: FeatureVersion,
    /// Versions the `fetch_document_with_id` helper. Same v0 vs v1
    /// semantics as
    /// `fetch_documents_for_transitions_knowing_contract_and_document_type`.
    pub fetch_document_with_id: FeatureVersion,
    pub data_triggers: DriveAbciValidationDataTriggerAndBindingVersions,
    /// Version of the signer's minimum balance pre-check of a batch, which runs before its data
    /// contracts are loaded. v0 requires the principal plus a fee minimum per transition from
    /// the signer; v1 requires only the principal from a batch that asks the contract owner to
    /// pay its gas, and leaves the gas to fee validation.
    pub identity_minimum_balance_pre_check: FeatureVersion,
    pub document_create_transition_structure_validation: FeatureVersion,
    pub document_delete_transition_structure_validation: FeatureVersion,
    /// The indexOnly delete-by-values kind (PV14+); 0 in every earlier
    /// version table, where the kind cannot appear.
    pub document_index_only_delete_transition_structure_validation: FeatureVersion,
    /// The erase kind, active from protocol version 15.
    pub document_erase_transition_structure_validation: OptionalFeatureVersion,
    pub document_replace_transition_structure_validation: FeatureVersion,
    pub document_transfer_transition_structure_validation: FeatureVersion,
    pub document_purchase_transition_structure_validation: FeatureVersion,
    pub document_update_price_transition_structure_validation: FeatureVersion,
    pub document_base_transition_state_validation: FeatureVersion,
    pub document_create_transition_state_validation: FeatureVersion,
    pub document_delete_transition_state_validation: FeatureVersion,
    /// The indexOnly delete-by-values kind (PV14+); 0 in every earlier
    /// version table, where the kind cannot appear.
    pub document_index_only_delete_transition_state_validation: FeatureVersion,
    /// The erase kind, active from protocol version 15.
    pub document_erase_transition_state_validation: OptionalFeatureVersion,
    /// Versions what check tx reserves, for each erase of a batch whose state it does not
    /// validate, for the work the erase's refunds cause for other identities, which erase state
    /// validation bills in the block (`erase_refund_recipient_reservation`).
    ///
    /// It reserves what `document_erase_transition_state_validation` bills, so a state validation
    /// generation that bills an erase otherwise comes with a reservation generation that
    /// reserves it.
    ///
    /// - `None` (protocol version 14 and below): no erase passes check tx's basic structure
    ///   validation, so none reaches the reservation.
    /// - `Some(0)` (protocol version 15+): one `erase_refund_recipient_cost` per erase.
    pub document_erase_transition_refund_recipient_reservation: OptionalFeatureVersion,
    pub document_replace_transition_state_validation: FeatureVersion,
    pub document_transfer_transition_state_validation: FeatureVersion,
    pub document_purchase_transition_state_validation: FeatureVersion,
    pub document_update_price_transition_state_validation: FeatureVersion,
    pub document_reference_validation: FeatureVersion,
    /// Versions what check tx reserves, for each create of a batch whose state it does not
    /// validate, for the `chooseFirst` check document reference validation runs in a block
    /// (`choose_first_reservation`): the `findBy` and `validWhen` hashes and the competitor
    /// scan's budget.
    ///
    /// - `0` (protocol version 14 and below): every create of a type declaring `chooseFirst`, one
    ///   its contest decides included, is reserved both hashes and the scan's budget.
    /// - `1` (protocol version 15): also the `validWhen` hash of each competitor the scan may
    ///   read, which `document_reference_validation` 1 bills in full, past the scan's budget.
    ///
    /// A generation that reserves less for a create than what the block bills it, the work
    /// `document_reference_validation` does for it included, would admit a signer the block
    /// then refuses unpaid.
    pub choose_first_reservation: FeatureVersion,
    /// Versions what check tx reserves for the document references (`refersTo`) of creates
    /// and replaces in a batch whose state it skips (`reference_lookup_reservation`).
    ///
    /// - `0` (every protocol version) reserves allowances for document queries by id and
    ///   by `findBy` and estimates the corresponding foreign contract fetches. It also
    ///   reserves identity and key reads, a fetch estimate per contract reference and
    ///   a query allowance per token reference checked.
    ///   For creates it also reserves computed keys' hashes (except those covered by
    ///   `choose_first_reservation`) and the estimated deletes of consumed documents.
    ///
    /// Mempool admission only. Blocks run document reference validation and bill the reads.
    pub reference_lookup_reservation: FeatureVersion,
    /// Versions what check tx reserves, for each document action of a batch whose state it does
    /// not validate, for the permission decision a block makes on it (`permission_reservation`):
    /// the role leaves the decision reads for the actor and the totals its rules' conditions
    /// read.
    ///
    /// - `None` (protocol version 15 and below): no document type declares permissions, so no
    ///   decision is made.
    /// - `Some(0)` (protocol version 16+): an allowance (`lookup_query_credits_reserved`) for
    ///   each leaf of each role a rule that may decide the action names and each total those
    ///   rules' conditions read, once for each pass of the decision that reads it (a replace's
    ///   rules after it, its listing's rules before it), and for each other contract those leaves
    ///   read the fetch of a stored contract of the most it can take, as Drive estimates it without
    ///   state (`estimated_contract_fetch_cost`).
    ///
    /// Mempool admission only: a block makes the decision and bills what it reads.
    pub permission_reservation: OptionalFeatureVersion,
    /// Versions the pure-data rules of a transfer of fee shares, a `share` item of a batch
    /// (`ShareTransferTransition::validate_structure`): at least one share, at most
    /// `SystemLimits::max_contract_fee_shares`, and not to the signer.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+). The rules still answer "not active" wherever the
    ///   contract tables' `validate_fee_shares` is `None`, which no protocol version from 16
    ///   is.
    pub share_transfer_transition_structure_validation: OptionalFeatureVersion,
    /// Versions the state rules of a transfer of fee shares, which run while its action is
    /// built, and the reads they make: the signer's holding, the credits of the owner pot,
    /// what the shareholders were paid out, the recipient's holding and whether the recipient
    /// is an identity, and the signer's offer of shares for sale, which the transfer lowers to
    /// the shares it leaves the signer with. Check tx makes none of them and reserves what a
    /// block bills for them (`share_transition_reservation`), which follows this generation.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+), reached only where fee shares are selected.
    pub share_transfer_transition_state_validation: OptionalFeatureVersion,
    /// Versions the pure-data rules of an offer of fee shares for sale, a `share` item of a
    /// batch (`ShareSetPriceTransition::validate_structure`): 1 to
    /// `SystemLimits::max_contract_fee_shares` shares, at 1 credit or more each, costing as a
    /// whole no more credits than there are. A withdrawal has none.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+). The rules still answer "not active" wherever the
    ///   contract tables' `validate_fee_shares` is `None`, which no protocol version from 16
    ///   is.
    pub share_set_price_transition_structure_validation: OptionalFeatureVersion,
    /// Versions the state rules of an offer of fee shares for sale, which run while its
    /// action is built, and the reads they make: the signer's holding for an offer, the
    /// signer's offer for a withdrawal. Check tx makes neither and reserves what a block
    /// bills for them (`share_transition_reservation`), which follows this generation.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+), reached only where fee shares are selected.
    pub share_set_price_transition_state_validation: OptionalFeatureVersion,
    /// Versions the pure-data rules of a purchase of fee shares, a `share` item of a batch
    /// (`SharePurchaseTransition::validate_structure`): 1 to
    /// `SystemLimits::max_contract_fee_shares` shares, not from the signer, for an agreed
    /// total between 1 credit a share and the most credits there are.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+). The rules still answer "not active" wherever the
    ///   contract tables' `validate_fee_shares` is `None`, which no protocol version from 16
    ///   is.
    pub share_purchase_transition_structure_validation: OptionalFeatureVersion,
    /// Versions the state rules of a purchase of fee shares, which run while its action is
    /// built, and the reads they make: the seller's offer and holding, the credits of the
    /// owner pot, what the shareholders were paid out and the buyer's holding. Check tx makes
    /// none of them and reserves what a block bills for them
    /// (`share_transition_reservation`), which follows this generation.
    ///
    /// - `None` (protocol version 15 and below): the kind does not exist.
    /// - `Some(0)` (protocol version 16+), reached only where fee shares are selected.
    pub share_purchase_transition_state_validation: OptionalFeatureVersion,
    pub token_mint_transition_structure_validation: FeatureVersion,
    pub token_burn_transition_structure_validation: FeatureVersion,
    pub token_transfer_transition_structure_validation: FeatureVersion,
    pub token_mint_transition_state_validation: FeatureVersion,
    pub token_burn_transition_state_validation: FeatureVersion,
    pub token_transfer_transition_state_validation: FeatureVersion,
    pub token_base_transition_structure_validation: FeatureVersion,
    pub token_base_transition_state_validation: FeatureVersion,
    pub token_freeze_transition_structure_validation: FeatureVersion,
    pub token_unfreeze_transition_structure_validation: FeatureVersion,
    pub token_freeze_transition_state_validation: FeatureVersion,
    pub token_unfreeze_transition_state_validation: FeatureVersion,
    pub token_destroy_frozen_funds_transition_structure_validation: FeatureVersion,
    pub token_destroy_frozen_funds_transition_state_validation: FeatureVersion,
    pub token_emergency_action_transition_structure_validation: FeatureVersion,
    pub token_emergency_action_transition_state_validation: FeatureVersion,
    pub token_config_update_transition_structure_validation: FeatureVersion,
    pub token_config_update_transition_state_validation: FeatureVersion,
    pub token_base_transition_group_action_validation: FeatureVersion,
    pub token_claim_transition_structure_validation: FeatureVersion,
    pub token_claim_transition_state_validation: FeatureVersion,
    pub token_direct_purchase_transition_structure_validation: FeatureVersion,
    pub token_direct_purchase_transition_state_validation: FeatureVersion,
    pub token_set_price_for_direct_purchase_transition_structure_validation: FeatureVersion,
    pub token_set_price_for_direct_purchase_transition_state_validation: FeatureVersion,
    pub token_shield_transition_structure_validation: FeatureVersion,
    pub token_shield_transition_state_validation: FeatureVersion,
    pub token_mint_to_pool_transition_structure_validation: FeatureVersion,
    pub token_mint_to_pool_transition_state_validation: FeatureVersion,
    pub token_burn_from_pool_transition_structure_validation: FeatureVersion,
    pub token_burn_from_pool_transition_state_validation: FeatureVersion,
    pub token_claim_to_pool_transition_structure_validation: FeatureVersion,
    pub token_claim_to_pool_transition_state_validation: FeatureVersion,
    pub token_direct_purchase_to_pool_transition_structure_validation: FeatureVersion,
    pub token_direct_purchase_to_pool_transition_state_validation: FeatureVersion,
    pub token_unshield_transition_structure_validation: FeatureVersion,
    pub token_unshield_transition_state_validation: FeatureVersion,
    pub token_shielded_transfer_transition_structure_validation: FeatureVersion,
    pub token_shielded_transfer_transition_state_validation: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciValidationDataTriggerAndBindingVersions {
    pub bindings: FeatureVersion,
    pub triggers: DriveAbciValidationDataTriggerVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciValidationDataTriggerVersions {
    pub create_contact_request_data_trigger: FeatureVersion,
    pub validate_profile_payment_addresses_data_trigger: FeatureVersion,
    pub create_domain_data_trigger: FeatureVersion,
    /// The DPNS `domain` delete trigger, which data trigger bindings 3 bind: `None` before
    /// protocol version 15, where no binding reaches it.
    pub delete_domain_data_trigger: OptionalFeatureVersion,
    pub create_identity_data_trigger: FeatureVersion,
    pub create_feature_flag_data_trigger: FeatureVersion,
    pub create_masternode_reward_shares_data_trigger: FeatureVersion,
    pub delete_withdrawal_data_trigger: FeatureVersion,
    pub reject_data_trigger: FeatureVersion,
}
