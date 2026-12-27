use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::util::common::batch_proof::is_v1_multi_item_batch;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::identity::PartialIdentity;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_topup_transition::accessors::IdentityTopUpTransitionAccessorsV0;
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

mod batch;
#[cfg(all(test, feature = "full"))]
mod batch_tests;
mod entries;

impl Drive {
    /// Credit transfers, top-ups and credit withdrawals of an identity, a batch of document
    /// and token items, and the kinds read as entries
    /// ([`Self::state_transition_prior_state_is_read_as_entries_v0`]).
    ///
    /// A batch is read in the two forms a node proves: one item, or several items in the
    /// newer wire form, the only form that carries several. The answer is of the form, not
    /// of the producer: whether a producer proves a batch of several items follows from its
    /// version, and the reader answers `None` for one that does not.
    ///
    /// The prover asks this too, to say which kinds it proves of a fixed set of keys: the kinds
    /// read are the kinds whose keys can be listed, so the two answers are one. For a batch of
    /// several items the prover adds what this cannot know, whether its own version proves
    /// one (`Drive::state_transition_proof_has_fixed_keys`).
    pub(crate) fn state_transition_prior_state_is_readable_v0(
        state_transition: &StateTransition,
    ) -> bool {
        matches!(
            state_transition,
            StateTransition::IdentityCreditTransfer(_)
                | StateTransition::IdentityTopUp(_)
                | StateTransition::IdentityCreditWithdrawal(_)
        ) || matches!(
            state_transition,
            StateTransition::Batch(batch)
                if batch.transitions_len() == 1 || is_v1_multi_item_batch(batch)
        ) || Self::state_transition_prior_state_is_read_as_entries_v0(state_transition)
    }

    pub(super) fn verify_state_transition_prior_state_with_proof_v0(
        state_transition: &StateTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        if !Self::state_transition_prior_state_is_readable_v0(state_transition) {
            return Ok(None);
        }
        // A node proves the state before a block for the kinds its own version reads, so a
        // proof said to come from one that reads none is not read
        if !Self::producer_proves_the_state_before_a_block(query_platform_version)? {
            return Ok(None);
        }
        if Self::state_transition_prior_state_is_read_as_entries_v0(state_transition) {
            return Self::verify_entries_prior_state_with_proof_v0(
                state_transition,
                proof,
                known_contracts_provider_fn,
                query_platform_version,
                platform_version,
            );
        }
        let StateTransition::Batch(batch) = state_transition else {
            // The balances these kinds move are the state itself, so no owner's balance is
            // reported beside it
            return Ok(Self::verify_credit_move_prior_state_with_proof_v0(
                state_transition,
                proof,
                platform_version,
            )?
            .map(|(root_hash, state)| {
                (
                    root_hash,
                    StateTransitionProofOutcome::affected_state(state),
                )
            }));
        };
        Self::verify_batch_prior_state_with_proof_v0(
            batch,
            block_info,
            proof,
            known_contracts_provider_fn,
            query_platform_version,
            platform_version,
        )
    }

    /// Whether a producer at `query_platform_version` proves the state before a block: a node
    /// proves it only at a version whose tables select this reader. A generation this build
    /// does not know is refused, as an unknown layout of the producer's is.
    fn producer_proves_the_state_before_a_block(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_prior_state_with_proof
        {
            None => Ok(false),
            Some(0) => Ok(true),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_prior_state_with_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    /// The state before a credit transfer, a top-up or a credit withdrawal, read from the
    /// transition and the proof alone: these keys are where every protocol version keeps them.
    fn verify_credit_move_prior_state_with_proof_v0(
        state_transition: &StateTransition,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofResult)>, Error> {
        // A quorum signature on the root does not make a V0 envelope's item values trustworthy
        require_supported_grovedb_proof_envelope(proof, "prior state proof")?;

        let partial_identity = |id, balance, revision| PartialIdentity {
            id,
            loaded_public_keys: Default::default(),
            balance,
            revision,
            not_found_public_keys: Default::default(),
        };

        match state_transition {
            StateTransition::IdentityCreditTransfer(transfer) => {
                // The same two subsets the proof of the state after the transfer holds
                let (root_hash_sender, sender_balance) =
                    Drive::verify_identity_balance_for_identity_id(
                        proof,
                        transfer.identity_id().into_buffer(),
                        true,
                        platform_version,
                    )?;
                let (root_hash_recipient, recipient_balance) =
                    Drive::verify_identity_balance_for_identity_id(
                        proof,
                        transfer.recipient_id().into_buffer(),
                        true,
                        platform_version,
                    )?;
                if root_hash_sender != root_hash_recipient {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "proof is expected to have same root hash for all subsets (identity transfer)"
                            .to_string(),
                    )));
                }
                Ok(Some((
                    root_hash_sender,
                    StateTransitionProofResult::VerifiedBalanceTransfer(
                        partial_identity(transfer.identity_id(), sender_balance, None),
                        partial_identity(transfer.recipient_id(), recipient_balance, None),
                    ),
                )))
            }
            StateTransition::IdentityTopUp(top_up) => {
                let (root_hash, balance_and_revision) =
                    Drive::verify_identity_balance_and_revision_for_identity_id(
                        proof,
                        top_up.identity_id().into_buffer(),
                        false,
                        platform_version,
                    )?;
                Ok(Some((
                    root_hash,
                    StateTransitionProofResult::VerifiedPartialIdentity(partial_identity(
                        *top_up.identity_id(),
                        balance_and_revision.map(|(balance, _)| balance),
                        balance_and_revision.map(|(_, revision)| revision),
                    )),
                )))
            }
            StateTransition::IdentityCreditWithdrawal(withdrawal) => {
                let (root_hash, balance) = Drive::verify_identity_balance_for_identity_id(
                    proof,
                    withdrawal.identity_id().into_buffer(),
                    false,
                    platform_version,
                )?;
                Ok(Some((
                    root_hash,
                    StateTransitionProofResult::VerifiedPartialIdentity(partial_identity(
                        withdrawal.identity_id(),
                        balance,
                        None,
                    )),
                )))
            }
            // Every other kind is checked against what it leaves, which the state before it
            // does not hold, or proves keys whose number has no bound
            _ => Ok(None),
        }
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::Identity;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

    fn identity_update() -> StateTransition {
        IdentityUpdateTransition::V0(IdentityUpdateTransitionV0::default()).into()
    }

    #[test]
    fn should_read_the_prior_state_of_identity_credit_moves_and_not_a_proof_of_every_identity_key()
    {
        let readable: [StateTransition; 3] = [
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default())
                .into(),
            IdentityTopUpTransition::V0(IdentityTopUpTransitionV0::default()).into(),
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1::default())
                .into(),
        ];
        for state_transition in &readable {
            assert!(Drive::state_transition_prior_state_is_readable_v0(
                state_transition
            ));
        }

        // A producer that proves every key of an identity proves a range, whose keys cannot
        // be listed: its proof of an identity update or of an identity create is not read
        let proves_every_key = producer_that_proves_every_identity_key();
        let not_read: [StateTransition; 2] = [
            identity_update(),
            IdentityCreateTransition::V0(IdentityCreateTransitionV0::default()).into(),
        ];
        for state_transition in &not_read {
            // Answered without reading the proof
            assert!(Drive::verify_state_transition_prior_state_with_proof_v0(
                state_transition,
                &BlockInfo::default(),
                &[],
                &|_| panic!("a kind that is not read looks no contract up"),
                &proves_every_key,
                PlatformVersion::latest(),
            )
            .expect("expected no error")
            .is_none());
        }
    }

    /// The newest version, with the prover that proves every key an identity holds.
    fn producer_that_proves_every_identity_key() -> PlatformVersion {
        let mut version = PlatformVersion::latest().clone();
        version.drive.methods.prove.prove_state_transition = 1;
        version
    }

    #[test]
    fn should_read_no_state_before_a_block_before_the_version_that_introduces_it() {
        let latest = PlatformVersion::latest();
        let before = PlatformVersion::get(15).expect("expected protocol version 15");
        let transfer: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default())
                .into();

        // A caller at protocol version 15 reads none, and a node there proves none
        assert!(Drive::state_transition_prior_state_is_readable(&transfer, latest).unwrap());
        assert!(!Drive::state_transition_prior_state_is_readable(&transfer, before).unwrap());
        assert!(Drive::verify_state_transition_prior_state_with_proof(
            &transfer,
            &BlockInfo::default(),
            &[],
            &|_| panic!("no contract is looked up"),
            latest,
            before,
        )
        .expect("expected no error")
        .is_none());

        // A proof said to come from a node at protocol version 15 is not read either: such a
        // node makes none
        assert!(Drive::verify_state_transition_prior_state_with_proof(
            &transfer,
            &BlockInfo::default(),
            &[],
            &|_| panic!("no contract is looked up"),
            before,
            latest,
        )
        .expect("expected no error")
        .is_none());
    }

    #[test]
    fn should_read_a_balance_that_does_not_exist_yet_as_absent() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));

        // The recipient is created in the same block as the transfer to it, so the block
        // before holds only the sender
        let sender = Identity::random_identity(3, Some(1), platform_version).unwrap();
        let recipient = Identity::random_identity(3, Some(2), platform_version).unwrap();
        drive
            .add_new_identity(
                sender.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .unwrap();

        let transfer: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                identity_id: sender.id(),
                recipient_id: recipient.id(),
                amount: 500_000,
                nonce: 1,
                ..Default::default()
            })
            .into();
        let proof = drive
            .prove_state_transition(&transfer, None, platform_version)
            .unwrap()
            .into_data()
            .unwrap();

        let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof_v0(
            &transfer,
            &BlockInfo::default(),
            &proof,
            &|_| panic!("these kinds are read without a contract"),
            platform_version,
            platform_version,
        )
        .expect("expected the proof to verify")
        .expect("expected a transfer to be read");

        assert_eq!(
            root_hash,
            drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap()
        );
        let StateTransitionProofResult::VerifiedBalanceTransfer(sender_state, recipient_state) =
            outcome.into_result()
        else {
            panic!("expected the balances of a transfer");
        };
        assert_eq!(sender_state.balance, Some(sender.balance()));
        assert_eq!(recipient_state.balance, None);
    }

    fn drive_with(identities: &[&Identity]) -> Drive {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        for identity in identities {
            drive
                .add_new_identity(
                    (*identity).clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .unwrap();
        }
        drive
    }

    /// Proves `state_transition` in `drive` and reads the proof through the public reader.
    fn read_prior_state(
        drive: &Drive,
        state_transition: &StateTransition,
    ) -> (RootHash, StateTransitionProofResult) {
        let platform_version = PlatformVersion::latest();
        let proof = drive
            .prove_state_transition(state_transition, None, platform_version)
            .unwrap()
            .into_data()
            .unwrap();
        let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
            state_transition,
            &BlockInfo::default(),
            &proof,
            &|_| panic!("these kinds are read without a contract"),
            platform_version,
            platform_version,
        )
        .expect("expected the proof to verify")
        .expect("expected the kind to be read");
        assert_eq!(
            root_hash,
            drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap()
        );
        // The state before a transition is no evidence that it executed
        assert!(!outcome.is_execution_proved());
        (root_hash, outcome.into_result())
    }

    fn top_up_of(identity: &Identity) -> StateTransition {
        IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            identity_id: identity.id(),
            ..Default::default()
        })
        .into()
    }

    #[test]
    fn should_read_the_balance_and_revision_before_a_top_up() {
        let identity = Identity::random_identity(3, Some(3), PlatformVersion::latest()).unwrap();
        let drive = drive_with(&[&identity]);

        let (_, state) = read_prior_state(&drive, &top_up_of(&identity));

        let StateTransitionProofResult::VerifiedPartialIdentity(read) = state else {
            panic!("expected the identity's balance and revision");
        };
        assert_eq!(read.id, identity.id());
        assert_eq!(read.balance, Some(identity.balance()));
        assert_eq!(read.revision, Some(identity.revision()));
    }

    #[test]
    fn should_read_a_top_up_of_an_identity_that_does_not_exist_yet_as_absent() {
        let identity = Identity::random_identity(3, Some(4), PlatformVersion::latest()).unwrap();
        // Another identity exists, so the identities tree is not empty
        let other = Identity::random_identity(3, Some(5), PlatformVersion::latest()).unwrap();
        let drive = drive_with(&[&other]);

        let (_, state) = read_prior_state(&drive, &top_up_of(&identity));

        let StateTransitionProofResult::VerifiedPartialIdentity(read) = state else {
            panic!("expected the identity's balance and revision");
        };
        assert_eq!(read.id, identity.id());
        assert_eq!(read.balance, None);
        assert_eq!(read.revision, None);
    }

    #[test]
    fn should_read_the_balance_before_a_credit_withdrawal() {
        let identity = Identity::random_identity(3, Some(6), PlatformVersion::latest()).unwrap();
        let drive = drive_with(&[&identity]);
        let withdrawal: StateTransition =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id: identity.id(),
                ..Default::default()
            })
            .into();

        let (_, state) = read_prior_state(&drive, &withdrawal);

        let StateTransitionProofResult::VerifiedPartialIdentity(read) = state else {
            panic!("expected the identity's balance");
        };
        assert_eq!(read.id, identity.id());
        assert_eq!(read.balance, Some(identity.balance()));
        assert_eq!(read.revision, None);
    }

    #[test]
    fn should_refuse_a_v0_proof_envelope_for_a_kind_it_reads_and_ignore_it_for_others() {
        let platform_version = PlatformVersion::latest();
        let v0_envelope = bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).unwrap();
        let transfer: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default())
                .into();

        let error = Drive::verify_state_transition_prior_state_with_proof(
            &transfer,
            &BlockInfo::default(),
            &v0_envelope,
            &|_| panic!("these kinds are read without a contract"),
            platform_version,
            platform_version,
        )
        .expect_err("a V0 envelope must be refused");
        assert!(
            matches!(
                error,
                Error::Proof(ProofError::UnsupportedGroveDBProofEnvelopeVersion { version: 0, .. })
            ),
            "{error}"
        );

        // A proof that is not read is answered without decoding it at all
        assert!(Drive::verify_state_transition_prior_state_with_proof(
            &identity_update(),
            &BlockInfo::default(),
            &v0_envelope,
            &|_| panic!("a kind that is not read looks no contract up"),
            &producer_that_proves_every_identity_key(),
            platform_version,
        )
        .expect("expected no error")
        .is_none());
    }
}
