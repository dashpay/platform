//! Verification of the state a state transition's keys held at the block before the one the
//! node reports executed it.
//!
//! A node that was asked for a state transition's proof before the transition's block was
//! finalized can answer a wait with two proofs of the same keys: the response's own proof, of
//! the state one block left, and `state_before_block`, of the state the block before it left.
//! Both are signed by the same chain's quorums, and the blocks follow one another, so together
//! they show what that one block changed.
//!
//! What these two proofs show is that pair of adjacent snapshots. Neither covers the
//! transition's hash or its result, so that the transition is in the later block is shown by
//! the answer's transaction receipt: the block's signed header with the Merkle paths of the
//! transaction and of its result. The receipt's block must be the one between the two
//! snapshots, by block id and not by height alone
//! ([`check_block_of_state_proofs`](crate::block_proof::check_block_of_state_proofs)). A
//! version 1 answer carries a receipt whenever the node can build one, and a version 0
//! answer when the wait asked for the state before the block.
//! [`verify_state_transition_result_around_block`] refuses a pair that comes without one, as
//! [`verify_wait_inclusion`](super::wait_receipt::verify_wait_inclusion) does, so it is given
//! the answer as it arrived.
//!
//! The pair shows the change of the block, not of one transition: another transition of the
//! same block that touched the same keys is part of it.

use super::wait_receipt::VerifiedTransactionReceipt;
use super::{
    extract_wait_response_proof, proof_block_info, proof_query_platform_version,
    verify_state_transition_proof_outcome, verify_wait_transaction_receipt, with_contract_lookup,
};
use crate::block_proof::BlockProofError;
use crate::error::MapGroveDbError;
use crate::verify::{
    supported_grovedb_proof_bytes, verify_tenderdash_proof, MapClientRefusalError,
};
use crate::{ContextProvider, Error};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::Version;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::fee::Credits;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::version::{PlatformVersion, LATEST_VERSION};
use drive::drive::Drive;

/// The verified state of a state transition's keys at the block before the one the node reports
/// executed the transition.
#[derive(Debug, PartialEq)]
pub struct StateBeforeBlock {
    /// The state of the keys in that block: `VerifiedBalanceTransfer` for a credit transfer,
    /// `VerifiedPartialIdentity` for a top-up or a credit withdrawal, where a balance that did
    /// not exist yet is `None`, `VerifiedBatchFinalState` for a batch of document and token
    /// items, and `VerifiedStateEntries` for the other kinds that are read. In the last two
    /// each key is a value or absent.
    ///
    /// A batch has one result per item, in the order the batch was signed in, whether it
    /// holds one item or several: the shape the response's own proof of a batch of several
    /// items is read in. Every item is given what its keys held in that block, so two items
    /// that name the same key are given the same proved value or absence, not what the first
    /// left for the second. For a row that stores a commitment, the commitment is the same
    /// for both, and whether it matches is answered for each item on its own.
    pub state: StateTransitionProofResult,
    /// The credit balance of the transition's owner in that block, for the kinds whose proof
    /// carries it beside their own keys: a batch, a contract create or update, an identity
    /// update, a key limits update and a contract moderation. `None` when the owner had no
    /// balance yet. For every other kind it is always `None`, and says nothing of a balance:
    /// the balances a credit transfer, a top-up and a credit withdrawal move are in `state`.
    pub owner_balance: Option<Credits>,
    /// The block the state is of: the one right before the block the response's own proof is
    /// of, on the same chain. The quorum signature covers its height, time, protocol version,
    /// Core chain locked height and chain id; `epoch` is what the node reports, not signed.
    pub metadata: ResponseMetadata,
    /// The proof the state was verified with.
    pub proof: Proof,
}

/// What a wait's response says about the state before the transition's block.
#[derive(Debug, PartialEq)]
pub enum StateBeforeBlockVerification {
    /// The response carries no state before the block: the client did not ask for it, or the
    /// node was not asked before the transition's block was finalized, or did not prove it.
    NotInResponse,
    /// The response carries a proof of the state before the block that is not read: this
    /// state transition has no reader for the state before it
    /// (`Drive::state_transition_prior_state_is_readable`), as a batch of several items in the
    /// older wire form, which no node proves; or the caller or the node that made the proof is
    /// at a protocol version before 16, where no kind has one; or that node's version proves
    /// no such transition, as a batch of several items where a batch takes one. Nothing of
    /// that proof was verified.
    NotReadable,
    /// The state before the block, verified against the quorum signature of its own block.
    Verified(Box<StateBeforeBlock>),
}

/// The verified answer of a wait for a state transition, with the state before the block the
/// node reports executed it when the response carries it.
#[derive(Debug)]
pub struct StateTransitionResultAroundBlock {
    /// The state the response's own proof holds, as [`FromProof`](super::FromProof) returns it
    /// for [`StateTransitionProofOutcome`].
    pub outcome: StateTransitionProofOutcome,
    /// The block the response's own proof is of. When `state_before_block` is present, it is the
    /// block the node reports executed the transition. The quorum signature covers its height,
    /// time, protocol version, Core chain locked height and chain id; `epoch` is what the node
    /// reports, not signed.
    pub metadata: ResponseMetadata,
    /// The state before that block.
    pub state_before_block: StateBeforeBlockVerification,
    /// The transaction's inclusion in a block with its result code, verified against the
    /// submitted bytes, when the response carries the receipt. Always present when
    /// `state_before_block` is not [`StateBeforeBlockVerification::NotInResponse`]: its block
    /// is then the one `metadata` is of, and its header follows the block the state before it
    /// is of.
    pub receipt: Option<VerifiedTransactionReceipt>,
}

/// Verifies a wait's response as [`FromProof`](super::FromProof) does for
/// [`StateTransitionProofOutcome`], and the state before the response's block when the response
/// carries it. The state transition is decoded once for both proofs.
///
/// Both proofs are verified against the quorum signature of their own block, the two blocks
/// must be of the same chain, and they must follow one another. The two proofs say what one
/// block changed, not that the transition is in it, so a response that carries the state
/// before the block must carry the receipt too: the transaction's inclusion with its result
/// code in the later block, whose block id is the one the later proof is signed under and
/// whose header follows the block id the earlier one is signed under. A response with the
/// state before the block and no receipt is refused
/// ([`BlockProofError::StateBeforeBlockWithoutReceipt`]). Pass the response as it arrived:
/// a receipt taken out of it beforehand reads as a missing one.
///
/// A response without the state before the block is verified with or without a receipt, as
/// [`FromProof`](super::FromProof) verifies it.
///
/// The state before the block is read when the caller and the node that made the proof are
/// both at protocol version 16 or later, for every kind whose proof names keys that can be
/// listed: credit transfers, top-ups and credit withdrawals of an identity, a batch of
/// document and token items, and every other kind, read as entries. For any kind when the
/// caller or that node is at an earlier protocol version, the answer is
/// [`StateBeforeBlockVerification::NotReadable`], and the response's own proof is still
/// verified and returned.
///
/// A batch of several items has the pair on a V1 response, the only one that carries its
/// proof: both sides are read as one result per item
/// ([`StateTransitionProofResult::VerifiedBatchFinalState`]), of the same keys.
///
/// The network is the one `provider` answers quorum keys for: the two blocks are checked to be
/// of one chain, and each signature against the key `provider` gives for its quorum, so a
/// caller scopes `provider` to the network it means, as for [`FromProof`](super::FromProof).
pub fn verify_state_transition_result_around_block<I, O>(
    request: I,
    response: O,
    provider: &dyn ContextProvider,
    platform_version: &PlatformVersion,
) -> Result<StateTransitionResultAroundBlock, Error>
where
    I: Into<BroadcastStateTransitionRequest>,
    O: Into<WaitForStateTransitionResultResponse>,
{
    let request: BroadcastStateTransitionRequest = request.into();
    let response: WaitForStateTransitionResultResponse = response.into();

    // Check the receipt while both sides of any proof pair are still present.
    let receipt = verify_wait_transaction_receipt(&request.state_transition, &response, provider)?;
    read_around_block(request, response, receipt, provider, platform_version)
}

/// [`verify_state_transition_result_around_block`] for a caller that verified the response's
/// receipt already, with [`verify_wait_inclusion`](super::wait_receipt::verify_wait_inclusion)
/// over the exact bytes it submitted. Those are the bytes a receipt proves in the block, and
/// for a split-form transaction they are not `request`'s, the legacy form the state proofs are
/// read with, so the receipt cannot be verified here.
///
/// `inclusion` is what that call returned for this `response`, which is passed as it arrived.
/// Everything else is checked as [`verify_state_transition_result_around_block`] checks it: a
/// response that carries the state before the block without a receipt is refused
/// ([`BlockProofError::StateBeforeBlockWithoutReceipt`]), and `inclusion` comes back as the
/// result's `receipt`.
pub fn verify_state_transition_result_around_verified_inclusion<I, O>(
    request: I,
    response: O,
    inclusion: Option<VerifiedTransactionReceipt>,
    provider: &dyn ContextProvider,
    platform_version: &PlatformVersion,
) -> Result<StateTransitionResultAroundBlock, Error>
where
    I: Into<BroadcastStateTransitionRequest>,
    O: Into<WaitForStateTransitionResultResponse>,
{
    read_around_block(
        request.into(),
        response.into(),
        inclusion,
        provider,
        platform_version,
    )
}

/// The reading both entry points share, once `receipt` is the response's verified receipt.
fn read_around_block(
    request: BroadcastStateTransitionRequest,
    mut response: WaitForStateTransitionResultResponse,
    receipt: Option<VerifiedTransactionReceipt>,
    provider: &dyn ContextProvider,
    platform_version: &PlatformVersion,
) -> Result<StateTransitionResultAroundBlock, Error> {
    // Take the prior snapshot out so the response's own proof can be verified without a copy.
    let before = match &mut response.version {
        Some(Version::V0(v0)) => v0.state_before_block.take(),
        Some(Version::V1(v1)) => v1.state_before_block.take(),
        None => return Err(Error::EmptyVersion),
    };

    let state_transition = StateTransition::deserialize_committed_for_proof(
        &request.state_transition,
        platform_version,
    )
    .map_err(|e| Error::ProtocolError {
        error: e.to_string(),
    })?;

    let before = match before {
        Some(before) => {
            let proof = before.proof.ok_or(Error::NoProofInResult)?;
            let metadata = before.metadata.ok_or(Error::EmptyResponseMetadata)?;
            let block_metadata = response_metadata(&response)?;
            if metadata.chain_id != block_metadata.chain_id {
                return Err(Error::ResponseDecodeError {
                    error: format!(
                        "the state before the block is of chain {:?}, and the response's proof \
                         of chain {:?}",
                        metadata.chain_id, block_metadata.chain_id
                    ),
                });
            }
            if metadata.height.checked_add(1) != Some(block_metadata.height) {
                return Err(Error::ResponseDecodeError {
                    error: format!(
                        "the state before the block is of block {}, which is not the block \
                         before block {}, the one the response's proof is of",
                        metadata.height, block_metadata.height
                    ),
                });
            }
            Some((proof, metadata))
        }
        None => None,
    };

    // Decoded once, for the response's own proof and for the state before the block. The
    // response's proof is lent, not copied: only its metadata is kept.
    let (outcome, metadata, _) = verify_state_transition_proof_outcome(
        &state_transition,
        &response,
        provider,
        platform_version,
    )?;
    let metadata = metadata.clone();

    // The pair shows a block's change; only the receipt shows it is this transition's block
    if before.is_some() && receipt.is_none() {
        return Err(BlockProofError::StateBeforeBlockWithoutReceipt.into());
    }

    let state_before_block = match before {
        None => StateBeforeBlockVerification::NotInResponse,
        Some((proof, before_metadata)) => verify_state_before_block(
            &state_transition,
            proof,
            before_metadata,
            &metadata,
            provider,
            platform_version,
        )?,
    };

    Ok(StateTransitionResultAroundBlock {
        outcome,
        metadata,
        state_before_block,
        receipt,
    })
}

/// The metadata of the response's own proof.
fn response_metadata(
    response: &WaitForStateTransitionResultResponse,
) -> Result<&ResponseMetadata, Error> {
    match &response.version {
        Some(Version::V0(v0)) => v0.metadata.as_ref().ok_or(Error::EmptyResponseMetadata),
        Some(Version::V1(v1)) => v1.metadata.as_ref().ok_or(Error::EmptyResponseMetadata),
        None => Err(Error::EmptyVersion),
    }
}

/// Verifies the proof of the state before the response's block against the signature of the
/// block it names. The caller has checked that block is the one before the response's, on the
/// same chain. `block_metadata` is of the response's block, the one that executed the
/// transition.
fn verify_state_before_block(
    state_transition: &StateTransition,
    proof: Proof,
    metadata: ResponseMetadata,
    block_metadata: &ResponseMetadata,
    provider: &dyn ContextProvider,
    platform_version: &PlatformVersion,
) -> Result<StateBeforeBlockVerification, Error> {
    if !Drive::state_transition_prior_state_is_readable(state_transition, platform_version)
        .map_drive_error(&proof, &metadata)?
    {
        return Ok(StateBeforeBlockVerification::NotReadable);
    }

    // The same refusal as for the response's own proof: a producer version this build does not
    // have is refused unless it is newer than the newest one, which is read with the newest
    // tables. A credit transfer, a top-up and a credit withdrawal are read so: they read an
    // identity's balance and revision at paths no protocol version has moved. That is what
    // makes it sound, not the signed root alone: the balance query accepts an absence proof,
    // so a balance moved elsewhere would prove absent at its old path under a genuine root.
    // Moving either path needs a client that reads the new one first.
    //
    // Every other kind is read with its producer's tables: its keys follow from them, and its
    // proof reports explicit absence. A producer newer than this build may keep those keys
    // elsewhere, so its proof is not read with the newest tables this build has: nothing of
    // it is verified, as for a kind without a reader.
    //
    // A producer older than the protocol version that introduces the proof makes none, and
    // the reader below answers that nothing is read for it.
    let reads_paths_no_version_moved = matches!(
        state_transition,
        StateTransition::IdentityCreditTransfer(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
    );
    if !reads_paths_no_version_moved && metadata.protocol_version > LATEST_VERSION {
        return Ok(StateBeforeBlockVerification::NotReadable);
    }
    let query_platform_version = proof_query_platform_version(&metadata)?;

    verify_state_before_block_for_query_version(
        state_transition,
        proof,
        metadata,
        block_metadata,
        provider,
        query_platform_version,
        platform_version,
    )
}

/// Whether the state a wait's own proof is of holds fee shares of the contract whose owner fee
/// pot `request`'s state transition claims.
///
/// A claim of an owner pot is proved as one set of keys whatever the contract declares, and
/// read with the contract the caller holds: as the payout of the whole pot when that contract
/// declares no fee shares, and as the claim of a holding when it does. A caller whose copy of
/// the contract is from before the contract declared its fee shares therefore reads the claim
/// of a holding as the payout of the whole pot, with the last payout the pot had before the
/// shares, or is refused when the pot had none. This tells such a caller so, from the proof
/// alone: `Some(true)` means the state holds fee shares, and a contract that declares none is
/// out of date. The caller fetches the contract again and verifies the same response with it.
///
/// `None` when the transition is not a claim of an owner pot, or the node that made the proof
/// proves such a claim as the pot and its recipients' balances, as every node before protocol
/// version 16 does: no fee shares exist there.
///
/// The proof is verified against the quorum signature of its block, as the reading of the
/// response is.
pub fn owner_pot_claim_proof_shows_fee_shares(
    request: &BroadcastStateTransitionRequest,
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
    platform_version: &PlatformVersion,
) -> Result<Option<bool>, Error> {
    let state_transition = StateTransition::deserialize_committed_for_proof(
        &request.state_transition,
        platform_version,
    )
    .map_err(|e| Error::ProtocolError {
        error: e.to_string(),
    })?;
    let StateTransition::ContractFeeClaim(claim) = &state_transition else {
        return Ok(None);
    };
    if claim.pot() != ContractFeePot::Owner {
        return Ok(None);
    }
    let (proof, metadata) = extract_wait_response_proof(response)?;
    // A producer newer than this build is read with the newest tables this build has, as the
    // reading of the response's own proof does for a kind that is not a batch.
    let query_platform_version = proof_query_platform_version(metadata)?;
    let Some((root_hash, shows_fee_shares)) = Drive::verify_owner_pot_claim_shows_fee_shares(
        supported_grovedb_proof_bytes(proof)?,
        claim.data_contract_id(),
        claim.owner_id(),
        query_platform_version,
        platform_version,
    )
    .map_drive_error(proof, metadata)?
    else {
        return Ok(None);
    };
    verify_tenderdash_proof(proof, metadata, &root_hash, provider)?;
    Ok(Some(shows_fee_shares))
}

/// Reads the proof of the state before the response's block with the tables of the version of
/// the node that made it, already resolved, and verifies its root against the signature of
/// the block it names.
///
/// The version decides which batches are read: a batch of several items is read from a node
/// whose merged prover takes it, and not at all from one that takes a single item per batch.
pub(super) fn verify_state_before_block_for_query_version(
    state_transition: &StateTransition,
    proof: Proof,
    metadata: ResponseMetadata,
    block_metadata: &ResponseMetadata,
    provider: &dyn ContextProvider,
    query_platform_version: &PlatformVersion,
    platform_version: &PlatformVersion,
) -> Result<StateBeforeBlockVerification, Error> {
    // The block that executed the transition, as the reader of the response's own proof is
    // given it
    let block_info = proof_block_info(block_metadata);

    let read = with_contract_lookup(provider, platform_version, |contracts_provider_fn| {
        Drive::verify_state_transition_prior_state_with_proof(
            state_transition,
            &block_info,
            supported_grovedb_proof_bytes(&proof)?,
            contracts_provider_fn,
            query_platform_version,
            platform_version,
        )
        // A genuine state too large for this client to decode is told apart from a proof the
        // block did not sign, as for the response's own proof
        .map_client_refusal_error(&proof, &metadata, provider)
    })?;
    let Some((root_hash, outcome)) = read else {
        return Ok(StateBeforeBlockVerification::NotReadable);
    };

    verify_tenderdash_proof(&proof, &metadata, &root_hash, provider)?;

    let (_, state, owner_balance) = outcome.into_parts();
    Ok(StateBeforeBlockVerification::Verified(Box::new(
        StateBeforeBlock {
            state,
            owner_balance,
            metadata,
            proof,
        },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result as V0Result;
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        StateBeforeBlock as StateBeforeBlockInResponse, WaitForStateTransitionResultResponseV0,
    };
    use dash_context_provider::ContextProviderError;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::prelude::{CoreBlockHeight, Identifier};
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::{
        DocumentDeleteTransition, DocumentTransition,
    };
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use std::sync::Arc;

    /// A provider no test here may reach: each one is refused, or answered, before a proof is
    /// verified.
    struct UnreachableContextProvider;

    impl ContextProvider for UnreachableContextProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            panic!("the context provider must not be reached")
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            panic!("the context provider must not be reached")
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            panic!("the context provider must not be reached")
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            panic!("the context provider must not be reached")
        }
    }

    fn credit_transfer() -> BroadcastStateTransitionRequest {
        let state_transition: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default())
                .into();
        BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: state_transition
                .serialize_to_bytes()
                .expect("expected to serialize"),
        }
    }

    fn metadata_at(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            protocol_version: PlatformVersion::latest().protocol_version,
            ..Default::default()
        }
    }

    fn response(
        height: u64,
        state_before_block: Option<StateBeforeBlockInResponse>,
    ) -> WaitForStateTransitionResultResponse {
        WaitForStateTransitionResultResponse {
            version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(V0Result::Proof(Proof::default())),
                metadata: Some(metadata_at(height)),
                state_before_block,
                transaction_receipt: None,
            })),
        }
    }

    fn state_before(height: u64) -> StateBeforeBlockInResponse {
        StateBeforeBlockInResponse {
            proof: Some(Proof::default()),
            metadata: Some(metadata_at(height)),
        }
    }

    fn verify(
        request: BroadcastStateTransitionRequest,
        response: WaitForStateTransitionResultResponse,
    ) -> Result<StateTransitionResultAroundBlock, Error> {
        verify_state_transition_result_around_block(
            request,
            response,
            &UnreachableContextProvider,
            PlatformVersion::latest(),
        )
    }

    #[test]
    fn should_refuse_a_state_before_block_without_a_proof_or_metadata() {
        let mut no_proof = state_before(9);
        no_proof.proof = None;
        let mut no_metadata = state_before(9);
        no_metadata.metadata = None;

        assert!(matches!(
            verify(credit_transfer(), response(10, Some(no_proof))),
            Err(Error::NoProofInResult)
        ));
        assert!(matches!(
            verify(credit_transfer(), response(10, Some(no_metadata))),
            Err(Error::EmptyResponseMetadata)
        ));
    }

    #[test]
    fn should_refuse_a_state_before_block_that_is_not_of_the_block_before() {
        // The same block, the block two before, a later block, and a height that has no next
        for before_height in [10, 8, 11, u64::MAX] {
            let result = verify(
                credit_transfer(),
                response(10, Some(state_before(before_height))),
            );

            assert!(
                matches!(result, Err(Error::ResponseDecodeError { .. })),
                "block {before_height}: {result:?}"
            );
        }
    }

    #[test]
    fn should_refuse_a_response_without_metadata_when_it_carries_a_state_before_block() {
        let mut response = response(10, Some(state_before(9)));
        let Some(Version::V0(v0)) = &mut response.version else {
            unreachable!()
        };
        v0.metadata = None;

        assert!(matches!(
            verify(credit_transfer(), response),
            Err(Error::EmptyResponseMetadata)
        ));
    }

    #[test]
    fn should_refuse_a_state_before_block_of_another_chain() {
        let mut other_chain = state_before(9);
        other_chain.metadata.as_mut().unwrap().chain_id = "another-chain".to_string();

        let result = verify(credit_transfer(), response(10, Some(other_chain)));

        assert!(
            matches!(result, Err(Error::ResponseDecodeError { ref error }) if error.contains("chain")),
            "{result:?}"
        );
    }

    #[test]
    fn should_not_read_the_state_before_block_of_a_transition_without_a_reader() {
        // A batch of several items in the older wire form is the one transition without a
        // reader: that form carries one item, so no node proves several in it
        let item = || {
            DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                    id: Identifier::from([8; 32]),
                    identity_contract_nonce: 1,
                    document_type_name: "note".to_string(),
                    data_contract_id: Identifier::from([9; 32]),
                }),
            }))
        };
        let state_transition = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: Identifier::from([7; 32]),
            transitions: vec![item(), item()],
            ..Default::default()
        }));

        let verification = verify_state_before_block(
            &state_transition,
            Proof::default(),
            metadata_at(9),
            &metadata_at(10),
            &UnreachableContextProvider,
            PlatformVersion::latest(),
        )
        .expect("expected an answer without verifying a proof");

        assert!(matches!(
            verification,
            StateBeforeBlockVerification::NotReadable
        ));
    }
}
