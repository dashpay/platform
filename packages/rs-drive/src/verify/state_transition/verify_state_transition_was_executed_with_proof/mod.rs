//! Verifies the execution of a state transition using a provided proof.
//!
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::util::common::batch_proof::{is_v1_multi_item_batch, merged_batch};
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

// Its fixture is also the one the reader of the state before a batch is tested with
#[cfg(all(test, feature = "full"))]
pub(in crate::verify::state_transition) mod multi_item_tests;
mod v0;
pub(in crate::verify::state_transition) mod v2;

use v0::{written_document_as_stored, written_document_by_value};

impl Drive {
    /// Verifies a state transition against a provided proof, returning the
    /// verified result tagged with the guarantee the proof establishes.
    ///
    /// For most transition types the proof binds the execution of this
    /// specific transition and the outcome is
    /// [`StateTransitionProofOutcome::ExecutionProved`]. For the transition
    /// families whose proof format cannot establish request-specific
    /// completion (balance top-ups, credit transfers and withdrawals,
    /// address funds movements, shields, no-history token
    /// burn/mint/transfer, contract updates, contract creates carrying
    /// typed definitions, which a create of the same id carrying schemas
    /// before protocol version 16 leaves the same contract as, and from
    /// protocol version 16 document deletes, whose proof is the document's
    /// absence, whatever removed it and whether it ever existed), the proof
    /// only authenticates the affected keys'
    /// state at the committed block, and the outcome is
    /// [`StateTransitionProofOutcome::AffectedState`]: a height-pinned
    /// snapshot (keys derived from the transition, values as of the proof's
    /// block), **not** evidence that the transition executed.
    ///
    /// From protocol version 14 a document batch's proof also carries the
    /// credit balance of the batch's owner, read from the same state as the
    /// document; it is a snapshot at the proof's block whatever the outcome's
    /// guarantee, and `None` for a proof made at an earlier version.
    ///
    /// Expects the layout a producer at `platform_version` proves. To verify a proof
    /// made at another version, use
    /// [`Self::verify_state_transition_was_executed_with_proof_for_query_version`].
    ///
    /// # Parameters
    ///
    /// - `state_transition`: A reference to the `StateTransition` that needs to be verified.
    /// - `proof`: A byte slice representing the cryptographic proof to be verified.
    /// - `known_contracts_provider_fn`: A lookup returning known `DataContract`s by identifier.
    /// - `platform_version`: A reference to the `PlatformVersion` which dictates the verification method to be used.
    ///
    /// # Returns
    ///
    /// A `Result` containing either:
    /// - On success: a tuple of `RootHash` and `StateTransitionProofOutcome`, where `RootHash` is the root hash of the
    ///   proof and `StateTransitionProofOutcome` carries the verified result tagged with its guarantee.
    /// - On failure: an `Error` encapsulating the reason for failure, such as proof corruption or a database query error.
    ///
    /// # Errors
    ///
    /// This function can return an `Error` in several cases, including but not limited to:
    /// - The proof is invalid or corrupted.
    /// - The verification process for the given platform version is not implemented.
    /// - The database query required for the verification fails.
    ///
    pub fn verify_state_transition_was_executed_with_proof(
        state_transition: &StateTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        Self::verify_state_transition_was_executed_with_proof_for_query_version(
            state_transition,
            block_info,
            proof,
            known_contracts_provider_fn,
            platform_version,
            platform_version,
        )
    }

    /// Verifies the producer's execution-proof layout using the caller's verifier rules.
    ///
    /// The caller's `platform_version` selects the generation of this method and every
    /// rule inside it, so a producer's version cannot lower them. `query_platform_version`
    /// selects only the layout the producer proved. Its `prove_state_transition` generation
    /// decides whether an owned, fee-paying transition carries the owner's credit balance;
    /// `document_history_storage_layout` selects the document history layout. The caller
    /// must authenticate the producer version together with the resulting root.
    ///
    /// # Parameters
    ///
    /// - `state_transition`, `block_info`, `proof`, `known_contracts_provider_fn`: as for
    ///   [`Self::verify_state_transition_was_executed_with_proof`].
    /// - `query_platform_version`: the version the producer signed, which selects the
    ///   proof layout.
    /// - `platform_version`: the caller's version, which selects every other rule.
    ///
    /// # Returns
    ///
    /// The root hash of the proof and the verified outcome, as for
    /// [`Self::verify_state_transition_was_executed_with_proof`]. A generation this build
    /// does not know, of this method in the caller's version or of
    /// `prove_state_transition` or `document_history_storage_layout` in the producer's,
    /// is reported as [`DriveError::UnknownVersionMismatch`] naming that method.
    pub fn verify_state_transition_was_executed_with_proof_for_query_version(
        state_transition: &StateTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof
        {
            // Generations 0 and 1 run the same checks. The owner-balance layout comes from
            // the producer's `prove_state_transition` generation, so either one verifies a
            // proof from any producer whose prover generation this build knows; an
            // unknown prover generation is refused. Protocol versions 1 to 13 select
            // verifier and prover generation 0, and protocol versions from 14 select 1
            // for both, so a proof checked at the version that made it runs the same body
            // with the layout that version's verifier generation named. A producer that
            // writes in the document owner's name (protocol version 16) is read by the rules
            // of generation 2 below, so a caller's older generation cannot claim more of its
            // proof than that producer's own generation does. Both compare a create's or a
            // replace's document with the proved one by value, as they shipped. In
            // this shared body, which generation 2 runs too, a document older than the revision a
            // transfer gave it, or still listed at that revision, is refused on every document
            // type: the recipient may be the owner, so the owner alone does not show the transfer.
            // The merged proof of several items generation 2 reads is not checked so: it reports
            // the state each item leaves, not that the item executed.
            0 | 1 => Drive::verify_state_transition_was_executed_with_proof_v0(
                state_transition,
                block_info,
                proof,
                known_contracts_provider_fn,
                Self::proof_carries_owner_balance(query_platform_version)?,
                Self::proof_names_identity_keys(query_platform_version)?,
                Self::proof_of_owner_pot_claim_covers_fee_shares(query_platform_version)?,
                Self::proof_document_history_layout(query_platform_version)?,
                Self::producer_registers_contracts_from_definitions(query_platform_version)?,
                Self::producer_writes_in_the_owners_name(query_platform_version)?,
                written_document_by_value,
                platform_version,
            ),
            // The checks of generation 1, but on a document type with permissions, whose
            // documents another identity may replace or reprice in the owner's name, transfer or
            // delete (protocol version 16), the owner and the price of a replaced document are
            // taken from the proof, a document older than the revision a transfer, a price update
            // or a purchase gave it is refused, the document each write leaves at its revision,
            // its `$editorId` included, is checked, and every write but a create is proved as the
            // affected state only. A delete on any document type is proved as the affected state
            // only: its proof is the document's absence, which does not say what removed it. A V1
            // batch of several items, when the producer proves one, is verified as the final state
            // each item leaves. On every document type, the
            // document any other create or replace describes is compared with the proved one as
            // the type stores each property, so an integer a `number` property stores as the
            // same float matches it and a negative zero does not match zero
            2 => {
                let carries_owner_balance =
                    Self::proof_carries_owner_balance(query_platform_version)?;
                if let StateTransition::Batch(batch) = state_transition {
                    if let Some(batch) = merged_batch(batch, query_platform_version)? {
                        return Self::verify_batch_final_state_v2(
                            batch,
                            block_info,
                            proof,
                            known_contracts_provider_fn,
                            query_platform_version,
                            platform_version,
                        );
                    }
                }
                Drive::verify_state_transition_was_executed_with_proof_v0(
                    state_transition,
                    block_info,
                    proof,
                    known_contracts_provider_fn,
                    carries_owner_balance,
                    Self::proof_names_identity_keys(query_platform_version)?,
                    Self::proof_of_owner_pot_claim_covers_fee_shares(query_platform_version)?,
                    Self::proof_document_history_layout(query_platform_version)?,
                    Self::producer_registers_contracts_from_definitions(query_platform_version)?,
                    // Every generation knows how the producer writes a replace, though this one
                    // reads every proof by the rules of a producer writing in the owner's name
                    Self::producer_writes_in_the_owners_name(query_platform_version)
                        .map(|_| true)?,
                    written_document_as_stored,
                    platform_version,
                )
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_was_executed_with_proof".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// Whether `state_transition` has the wire shape that may produce Drive's
    /// merged multi-item batch proof layout on a protocol version that enables
    /// multi-item batches (a V1 batch carrying at least two items).
    ///
    /// Unlike [`Self::state_transition_expects_merged_proof`], this check needs
    /// no `PlatformVersion`: callers use it before a producer version is
    /// resolved (to refuse unknown producer versions or disallow
    /// `state_before_block`) or where no version is in hand (such as DAPI
    /// transport routing).
    pub fn state_transition_may_have_merged_proof(state_transition: &StateTransition) -> bool {
        matches!(
            state_transition,
            StateTransition::Batch(batch) if is_v1_multi_item_batch(batch)
        )
    }

    /// Whether `state_transition` uses Drive's merged multi-item batch proof
    /// layout under the producer's `query_platform_version` and the caller's
    /// `platform_version`.
    ///
    /// Dispatches on the caller's `verify_state_transition_was_executed_with_proof`
    /// generation (refusing unknown generations) and delegates batch eligibility to
    /// `merged_batch`, keeping layout selection under a single owner.
    pub fn state_transition_expects_merged_proof(
        state_transition: &StateTransition,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof
        {
            0 | 1 => Ok(false),
            2 => match state_transition {
                StateTransition::Batch(batch) => {
                    Ok(merged_batch(batch, query_platform_version)?.is_some())
                }
                _ => Ok(false),
            },
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_was_executed_with_proof".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// The preliminary root for a contract create, update or merged batch, and
    /// `None` for other transitions. For a merged batch this authenticates only
    /// the signer balance. The full verifier must still check the exact union
    /// with trusted contracts and the caller must authenticate its returned root.
    ///
    /// [`Self::verify_state_transition_was_executed_with_proof_for_query_version`] builds
    /// the contract such a proof carries before it returns, so before its caller can check
    /// the root hash against a signed one. A caller that checks the root itself calls this
    /// first, checks the root it gives, and verifies the proof after: the contract is then
    /// built from a proof the network signed. The proof of such a transition is read twice,
    /// the first time for its root alone.
    ///
    /// The versions are those of
    /// [`Self::verify_state_transition_was_executed_with_proof_for_query_version`], and the
    /// same generation of the method reads the proof, as the same layout.
    pub fn verify_state_transition_proof_root_before_contract_build(
        state_transition: &StateTransition,
        proof: &[u8],
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<RootHash>, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof
        {
            0 | 1 => Self::verify_state_transition_proof_root_before_contract_build_v0(
                state_transition,
                proof,
                Self::proof_carries_owner_balance(query_platform_version)?,
                platform_version,
            ),
            2 => Self::verify_state_transition_proof_root_before_contract_build_v2(
                state_transition,
                proof,
                query_platform_version,
                platform_version,
            ),
            // The generation read is that of the verification this is the first step of,
            // so an unknown one is reported under its name, as the verification reports it
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_was_executed_with_proof".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// Whether a producer at `query_platform_version` registers a contract from a create
    /// carrying typed definitions (contract format version 3, from protocol version 16). The
    /// contract such a producer proves may have been registered by a create carrying
    /// definitions or, before that version, by one of the same owner and nonce carrying
    /// schemas, and the proof does not say which. A producer whose transitions carry formats
    /// 0 or 1 registers from schemas alone. A format this build does not know is refused, as
    /// an unknown layout of the producer's is.
    fn producer_registers_contracts_from_definitions(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .dpp
            .contract_versions
            .contract_transition_serialization_version
        {
            0 | 1 => Ok(false),
            3 => Ok(true),
            received => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "contract_transition_serialization_version".to_string(),
                known_versions: vec![0, 1, 3],
                received,
            })),
        }
    }

    /// Whether a producer at `query_platform_version` writes a replace in the stored document's
    /// owner's name (`document_replace_transition` 1, from protocol version 16), which document
    /// permissions let an identity other than the owner sign. A generation this build does not
    /// know is refused, as an unknown layout of the producer's is.
    fn producer_writes_in_the_owners_name(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .document_replace_transition
        {
            0 => Ok(false),
            1 => Ok(true),
            received => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "document_replace_transition".to_string(),
                known_versions: vec![0, 1],
                received,
            })),
        }
    }

    /// The producer's document history storage layout, restricted to supported layouts.
    pub(in crate::verify::state_transition) fn proof_document_history_layout(
        query_platform_version: &PlatformVersion,
    ) -> Result<u16, Error> {
        match query_platform_version
            .drive
            .methods
            .document
            .document_history_storage_layout
        {
            layout @ (0 | 1) => Ok(layout),
            received => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "document_history_storage_layout".to_string(),
                known_versions: vec![0, 1],
                received,
            })),
        }
    }

    /// Whether a producer at `query_platform_version` proves an owned, fee-paying
    /// transition together with its owner's credit balance: generations 1 and 2 of
    /// `prove_state_transition` do, generation 0 does not.
    pub(in crate::verify::state_transition) fn proof_carries_owner_balance(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .prove
            .prove_state_transition
        {
            0 => Ok(false),
            1 | 2 => Ok(true),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_state_transition".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// Whether a producer at `query_platform_version` proves a transition that creates,
    /// updates or tops up an identity as the keys the transition names, with the identity's
    /// balance and revision where it changes them: generation 2 of `prove_state_transition`
    /// does, generations 0 and 1 prove every key the identity holds.
    pub(in crate::verify::state_transition) fn proof_names_identity_keys(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .prove
            .prove_state_transition
        {
            0 | 1 => Ok(false),
            2 => Ok(true),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_state_transition".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// Whether a producer at `query_platform_version` proves the claim of a contract's owner
    /// fee pot as one set of keys whatever the contract declares
    /// (`Drive::contract_owner_pot_claim_queries`): generation 2 of `prove_state_transition`
    /// does, the first one of a protocol version that can hold a contract with fee shares.
    /// Generations 0 and 1 prove the pot, its last claim and the balances of the recipients
    /// the contract names.
    pub(in crate::verify::state_transition) fn proof_of_owner_pot_claim_covers_fee_shares(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .prove
            .prove_state_transition
        {
            0 | 1 => Ok(false),
            2 => Ok(true),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_state_transition".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{SingleDocumentDriveQuery, SingleDocumentDriveQueryContestedStatus};
    use dpp::state_transition::state_transitions::identity::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::state_transitions::identity::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::version::PlatformVersion;
    use grovedb::PathQuery;

    #[test]
    fn should_reject_an_unknown_authenticated_document_history_layout() {
        let mut producer = PlatformVersion::latest().clone();
        producer
            .drive
            .methods
            .document
            .document_history_storage_layout = 2;
        assert!(matches!(Drive::proof_document_history_layout(&producer),
            Err(Error::Drive(DriveError::UnknownVersionMismatch { method, received: 2, .. }))
                if method == "document_history_storage_layout"));
    }

    #[test]
    fn should_say_which_producers_write_in_the_owners_name() {
        for protocol_version in 1..=PlatformVersion::latest().protocol_version {
            let producer = PlatformVersion::get(protocol_version).expect("expected the version");
            assert_eq!(
                Drive::producer_writes_in_the_owners_name(producer)
                    .expect("expected a known replace generation"),
                protocol_version >= 16,
                "protocol version {protocol_version}"
            );
        }
        let mut producer = PlatformVersion::latest().clone();
        producer
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .document_replace_transition = 2;
        assert!(matches!(
            Drive::producer_writes_in_the_owners_name(&producer),
            Err(Error::Drive(DriveError::UnknownVersionMismatch { method, received: 2, .. }))
                if method == "document_replace_transition"
        ));
    }

    #[test]
    fn should_say_which_producers_register_contracts_from_definitions() {
        for protocol_version in 1..=PlatformVersion::latest().protocol_version {
            let producer = PlatformVersion::get(protocol_version).expect("expected the version");
            assert_eq!(
                Drive::producer_registers_contracts_from_definitions(producer)
                    .expect("expected a known contract transition format"),
                protocol_version >= 16,
                "protocol version {protocol_version}"
            );
        }
        // A format this build does not know, the reserved 2 and one past the last, is refused
        for unknown in [2, 4] {
            let mut producer = PlatformVersion::latest().clone();
            producer
                .dpp
                .contract_versions
                .contract_transition_serialization_version = unknown;
            assert!(
                matches!(
                    Drive::producer_registers_contracts_from_definitions(&producer),
                    Err(Error::Drive(DriveError::UnknownVersionMismatch { method, received, .. }))
                        if method == "contract_transition_serialization_version"
                            && received == unknown
                ),
                "format {unknown}"
            );
        }
    }

    #[test]
    fn should_preserve_execution_queries_for_every_released_caller_and_producer() {
        for caller in 1..=15 {
            let caller_version = PlatformVersion::get(caller).expect("released caller");
            for producer in 1..=15 {
                let producer_version = PlatformVersion::get(producer).expect("released producer");
                for keeps_history in [false, true] {
                    for contested_status in [
                        SingleDocumentDriveQueryContestedStatus::NotContested,
                        SingleDocumentDriveQueryContestedStatus::Contested,
                    ] {
                        let query = SingleDocumentDriveQuery {
                            contract_id: [1; 32],
                            document_type_name: "note".to_string(),
                            document_type_keeps_history: keeps_history,
                            document_id: [2; 32],
                            block_time_ms: None,
                            contested_status,
                        };
                        let mut query_version = caller_version.clone();
                        query_version
                            .drive
                            .methods
                            .document
                            .document_history_storage_layout =
                            Drive::proof_document_history_layout(producer_version).unwrap();
                        let mut old_query = query.construct_path_query(&query_version).unwrap();
                        let mut producer_query =
                            query.construct_path_query(producer_version).unwrap();
                        assert_eq!(
                            old_query, producer_query,
                            "caller {caller}, producer {producer}"
                        );

                        if producer_version.drive.methods.prove.prove_state_transition == 1 {
                            old_query.query.limit = None;
                            producer_query.query.limit = None;
                            let balance_query = Drive::identity_balance_query(&[3; 32]);
                            let old_merged = PathQuery::merge(
                                vec![&old_query, &balance_query],
                                &caller_version.drive.grove_version,
                            )
                            .unwrap();
                            let producer_merged = PathQuery::merge(
                                vec![&producer_query, &balance_query],
                                &producer_version.drive.grove_version,
                            )
                            .unwrap();
                            assert_eq!(
                                old_merged, producer_merged,
                                "caller {caller}, producer {producer}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_verify_state_transition_was_executed_with_proof_unknown_version_mismatch() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof = 255;

        let st = StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
            IdentityCreditTransferTransitionV0::default(),
        ));
        let block_info = BlockInfo::default();
        let known_contracts_provider_fn: &ContractLookupFn = &|_id| Ok(None);

        let result = Drive::verify_state_transition_was_executed_with_proof(
            &st,
            &block_info,
            &[],
            known_contracts_provider_fn,
            &platform_version,
        );

        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch { .. }))
            ),
            "expected UnknownVersionMismatch, got {:?}",
            result,
        );
    }

    fn verify_empty_credit_transfer_proof(
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        let st = StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
            IdentityCreditTransferTransitionV0::default(),
        ));
        let known_contracts_provider_fn: &ContractLookupFn = &|_id| Ok(None);
        Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            &st,
            &BlockInfo::default(),
            &[],
            known_contracts_provider_fn,
            query_platform_version,
            platform_version,
        )
    }

    /// The caller's generation of this verifier selects the checks and the producer's
    /// prover generation the layout, so an unknown generation of either is refused,
    /// naming the method whose generation this build does not know.
    #[test]
    fn should_reject_unknown_verifier_or_producer_generation() {
        let mut unknown_verifier = PlatformVersion::latest().clone();
        unknown_verifier
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof = 255;
        let mut unknown_prover = PlatformVersion::latest().clone();
        unknown_prover.drive.methods.prove.prove_state_transition = 255;
        let mut unknown_replace_writer = PlatformVersion::latest().clone();
        unknown_replace_writer
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .document_replace_transition = 255;
        let known = PlatformVersion::latest();

        for (query_platform_version, platform_version, unknown_method) in [
            (
                known,
                &unknown_verifier,
                "verify_state_transition_was_executed_with_proof",
            ),
            (&unknown_prover, known, "prove_state_transition"),
            // Every verifier generation reads how the producer writes a replace, the latest
            // one included, so an unknown way is refused by each
            (
                &unknown_replace_writer,
                known,
                "document_replace_transition",
            ),
        ] {
            let result =
                verify_empty_credit_transfer_proof(query_platform_version, platform_version);

            assert!(
                matches!(
                    &result,
                    Err(Error::Drive(DriveError::UnknownVersionMismatch {
                        method,
                        received: 255,
                        ..
                    })) if method == unknown_method
                ),
                "expected UnknownVersionMismatch for {unknown_method}, got {:?}",
                result,
            );
        }
    }

    /// Which checks run is the verifier's decision: the generation of this verifier
    /// in the producer's table is never read, so a producer cannot select an older
    /// or weaker one.
    #[test]
    fn should_not_read_the_producers_verifier_generation() {
        let mut producer = PlatformVersion::latest().clone();
        producer
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof = 255;
        let verifier = PlatformVersion::latest();

        let result = verify_empty_credit_transfer_proof(&producer, verifier);
        assert!(
            !matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch { .. }))
            ),
            "the producer's verifier generation must not be read, got {:?}",
            result,
        );
        assert_eq!(
            format!("{:?}", result),
            format!(
                "{:?}",
                verify_empty_credit_transfer_proof(verifier, verifier)
            ),
        );
    }

    #[test]
    fn should_select_merged_batch_proof_layout_by_verifier_and_producer_versions() {
        use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
        use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
        use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
        use dpp::state_transition::batch_transition::{
            BatchTransition, BatchTransitionV0, BatchTransitionV1,
        };

        let multi_item = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![
                BatchedTransition::Document(DocumentTransition::Create(
                    DocumentCreateTransitionV0::default().into(),
                )),
                BatchedTransition::Document(DocumentTransition::Create(
                    DocumentCreateTransitionV0::default().into(),
                )),
            ],
            ..Default::default()
        }));
        let single_item = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
                DocumentCreateTransitionV0::default().into(),
            ))],
            ..Default::default()
        }));
        let v0_two_item = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            transitions: vec![
                DocumentTransition::Create(DocumentCreateTransitionV0::default().into()),
                DocumentTransition::Create(DocumentCreateTransitionV0::default().into()),
            ],
            ..Default::default()
        }));

        assert!(Drive::state_transition_may_have_merged_proof(&multi_item));
        assert!(!Drive::state_transition_may_have_merged_proof(&single_item));
        assert!(!Drive::state_transition_may_have_merged_proof(&v0_two_item));

        let latest = PlatformVersion::latest();
        let mut capped = latest.clone();
        capped.system_limits.max_transitions_in_documents_batch = 1;

        // Active producer + latest verifier (gen 2) selects merged proof
        assert!(
            Drive::state_transition_expects_merged_proof(&multi_item, latest, latest)
                .expect("known versions")
        );
        // Cap = 1 keeps singleton layout
        assert!(
            !Drive::state_transition_expects_merged_proof(&multi_item, &capped, latest)
                .expect("known versions")
        );
        // Older verifier generation (0 or 1) keeps singleton layout
        for old_gen in [0u16, 1] {
            let mut old_verifier = latest.clone();
            old_verifier
                .drive
                .methods
                .verify
                .state_transition
                .verify_state_transition_was_executed_with_proof = old_gen;
            assert!(!Drive::state_transition_expects_merged_proof(
                &multi_item,
                latest,
                &old_verifier,
            )
            .expect("old verifier generation"));
        }
        // Unknown verifier generation is rejected rather than treated like generation 2
        let mut unknown_verifier = latest.clone();
        unknown_verifier
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_was_executed_with_proof = 3;
        assert!(matches!(
            Drive::state_transition_expects_merged_proof(
                &multi_item,
                latest,
                &unknown_verifier,
            ),
            Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method,
                received: 3,
                ..
            })) if method == "verify_state_transition_was_executed_with_proof"
        ));
        // Unknown multi-item prover generation is rejected via merged_batch
        let mut unknown_prover = latest.clone();
        unknown_prover
            .drive
            .methods
            .prove
            .prove_batch_state_transition = Some(1);
        assert!(matches!(
            Drive::state_transition_expects_merged_proof(&multi_item, &unknown_prover, latest),
            Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method,
                received: 1,
                ..
            })) if method == "prove_batch_state_transition"
        ));
    }
}
