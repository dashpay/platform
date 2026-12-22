//! The quorum's signature over a block.

use super::header::header_time_ms;
use super::header::{block_id_hash, check_header};
use super::BlockProofError;
use crate::verify::{quorum_public_key, verify_quorum_signature};
use crate::{ContextProvider, Error};
use dapi_grpc::platform::v0::get_blocks_response::get_blocks_response_v0::Block;
use dapi_grpc::platform::v0::tenderdash_block_proof::{BlockId, Header};
use dapi_grpc::platform::v0::{Proof, TenderdashBlockProof};
use dpp::dashcore::Network;
use tenderdash_abci::proto::types::{BlockId as SignedBlockId, Commit, PartSetHeader};
use tenderdash_abci::signatures::Signable;

/// The header and block id of a proof, which a well-formed one always carries.
pub fn proof_parts(proof: &TenderdashBlockProof) -> Result<(&Header, &BlockId), BlockProofError> {
    let header = proof
        .header
        .as_ref()
        .ok_or(BlockProofError::MissingHeader)?;
    let block_id = proof
        .block_id
        .as_ref()
        .ok_or(BlockProofError::MissingBlockId)?;
    Ok((header, block_id))
}

/// Check that the fields a `getBlocks` block repeats from its header are the ones in
/// `proof`. Only the header is signed, and a node reads those fields from another
/// Tenderdash answer than the proof, so nothing else ties them to it.
pub fn check_block_fields(
    proof: &TenderdashBlockProof,
    block: &Block,
) -> Result<(), BlockProofError> {
    let (header, block_id) = proof_parts(proof)?;

    let fields = [
        ("height", block.height == header.height),
        ("hash", block.hash == block_id.hash),
        ("time", block.time_ms == header_time_ms(header)?),
        (
            "core chain locked height",
            block.core_chain_locked_height == header.core_chain_locked_height,
        ),
        ("app hash", block.app_hash == header.app_hash),
        (
            "proposer",
            block.proposer_pro_tx_hash == header.proposer_pro_tx_hash,
        ),
    ];
    match fields.iter().find(|(_, matches)| !matches) {
        Some((field, _)) => Err(BlockProofError::FieldMismatch {
            height: header.height,
            field,
        }),
        None => Ok(()),
    }
}

/// Check that `state` is a proof of the state `block` left: that it is signed under the block
/// id of `block`.
///
/// A state proof's signature is over a vote that names its block by `Proof.block_id_hash`
/// ([`block_id_hash`]). Two blocks a quorum signed at one height have the same height and
/// different block ids, so this is what ties a block that holds a transaction to a state
/// proof of the same height.
///
/// This compares what the two carry. It verifies no signature.
pub fn check_block_of_state_proof(
    block: &TenderdashBlockProof,
    state: &Proof,
) -> Result<(), BlockProofError> {
    let (header, block_id) = proof_parts(block)?;
    if block_id_hash(block_id)?.as_slice() != state.block_id_hash {
        return Err(BlockProofError::ReceiptBlockMismatch {
            height: header.height,
        });
    }
    Ok(())
}

/// Check that `block` is the block the two state proofs of a wait are around: that its block
/// id is the one `state` names ([`check_block_of_state_proof`]), and the block id its header
/// follows the one `state_before` names.
///
/// A state proof's signature is over a vote that names its block by `Proof.block_id_hash`
/// ([`block_id_hash`]), so once each proof's signature verifies, this ties the block that
/// holds a transaction to the two states: `state` is the state that very block left, and
/// `state_before` the state the block right before it left. Heights alone say less: they
/// are equal for two blocks a quorum signed at one height.
///
/// This compares what the three carry. It verifies no signature: the caller verifies the
/// block's ([`verify_block_proof`]) and each state proof's.
pub fn check_block_of_state_proofs(
    block: &TenderdashBlockProof,
    state: &Proof,
    state_before: &Proof,
) -> Result<(), BlockProofError> {
    check_block_of_state_proof(block, state)?;
    let (header, _) = proof_parts(block)?;
    let height = header.height;

    // A header always names the block it follows; one that does not is of no block a
    // quorum signed
    let previous = header.last_block_id.clone().unwrap_or_default();
    if block_id_hash(&previous)?.as_slice() != state_before.block_id_hash {
        return Err(BlockProofError::ReceiptPreviousBlockMismatch { height });
    }
    Ok(())
}

/// Verify that a quorum committed the block `proof` describes, and return that block's
/// header, every field of which the quorum's signature then covers.
///
/// The header must hash to the block hash and the state id of the proof's block id, and
/// the proof's signature must be the quorum's threshold signature over the precommit vote
/// for that block id at the header's chain, height and the proof's round. The quorum's key
/// comes from `provider`, looked up by the quorum type and hash the proof names and the
/// header's Core height.
///
/// Once the signature verifies, and only then, that Core height is reported to
/// [ContextProvider::core_height_verified]: the state id covers it, so the quorum signed it.
///
/// What this does not show: that the block is recent, or that `provider`'s quorum was the
/// validator set of that height. Any quorum of `network`'s Platform quorum type (on a
/// devnet, of any type) whose key `provider` returns is accepted, as for every other
/// Platform proof.
pub fn verify_block_proof<'a>(
    proof: &'a TenderdashBlockProof,
    network: Network,
    provider: &dyn ContextProvider,
) -> Result<&'a Header, Error> {
    let (header, block_id) = proof_parts(proof)?;
    check_header(header, block_id)?;

    let out_of_range = |field| BlockProofError::VoteFieldOutOfRange {
        height: header.height,
        field,
    };
    let height = i64::try_from(header.height).map_err(|_| out_of_range("height"))?;
    let round = i32::try_from(proof.round).map_err(|_| out_of_range("round"))?;
    let quorum_type = u8::try_from(proof.quorum_type).map_err(|_| out_of_range("quorum type"))?;
    let quorum_hash = <[u8; 32]>::try_from(proof.quorum_hash.as_slice()).map_err(|e| {
        Error::ResponseDecodeError {
            error: "invalid quorum hash size: ".to_string() + &e.to_string(),
        }
    })?;

    let public_key = quorum_public_key(
        network,
        provider,
        proof.quorum_type,
        quorum_hash,
        header.core_chain_locked_height,
    )?;

    // The commit Tenderdash stored for the block, as far as its signature covers it
    let commit = Commit {
        height,
        round,
        block_id: Some(SignedBlockId {
            hash: block_id.hash.clone(),
            part_set_header: Some(PartSetHeader {
                total: block_id.part_set_total,
                hash: block_id.part_set_hash.clone(),
            }),
            state_id: block_id.state_id.clone(),
        }),
        quorum_hash: quorum_hash.to_vec(),
        ..Default::default()
    };
    let sign_digest = commit
        .calculate_sign_hash(&header.chain_id, quorum_type, &quorum_hash, height, round)
        .map_err(|e| Error::SignDigestFailed {
            error: e.to_string(),
        })?;

    verify_quorum_signature(
        provider,
        proof.quorum_type,
        quorum_hash,
        header.core_chain_locked_height,
        &public_key,
        &sign_digest,
        &proof.signature,
    )?;

    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{
        block_id_of, header_of, sign, signed_proof, state_proofs_around, TestQuorum, CORE_HEIGHT,
        QUORUM_HASH, QUORUM_TYPE,
    };
    use super::*;

    fn proof() -> TenderdashBlockProof {
        signed_proof(header_of(7, &[]))
    }

    #[test]
    fn should_accept_the_block_two_state_proofs_are_around() {
        let block = proof();
        let (before, after) = state_proofs_around(&block);

        assert_eq!(check_block_of_state_proofs(&block, &after, &before), Ok(()));
    }

    #[test]
    fn should_refuse_a_state_proof_of_another_block_than_the_receipts() {
        let block = proof();
        let (before, mut after) = state_proofs_around(&block);
        // Another block at the same height: same header, other parts
        let mut other = block.clone();
        other.block_id.as_mut().unwrap().part_set_hash[0] ^= 1;

        assert_eq!(
            check_block_of_state_proofs(&other, &after, &before),
            Err(BlockProofError::ReceiptBlockMismatch { height: 7 })
        );
        after.block_id_hash[0] ^= 1;
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &before),
            Err(BlockProofError::ReceiptBlockMismatch { height: 7 })
        );
        after.block_id_hash.clear();
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &before),
            Err(BlockProofError::ReceiptBlockMismatch { height: 7 })
        );
    }

    #[test]
    fn should_refuse_a_state_before_the_block_that_the_header_does_not_follow() {
        let block = proof();
        let (mut before, after) = state_proofs_around(&block);

        // The state of the receipt's own block is not the state before it
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &after),
            Err(BlockProofError::ReceiptPreviousBlockMismatch { height: 7 })
        );
        before.block_id_hash[0] ^= 1;
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &before),
            Err(BlockProofError::ReceiptPreviousBlockMismatch { height: 7 })
        );

        // A header that follows another block, signed or not
        let (before, _) = state_proofs_around(&block);
        let mut header = header_of(7, &[]);
        header.last_block_id.as_mut().unwrap().hash[0] ^= 1;
        let other = signed_proof(header);
        let (_, after) = state_proofs_around(&other);
        assert_eq!(
            check_block_of_state_proofs(&other, &after, &before),
            Err(BlockProofError::ReceiptPreviousBlockMismatch { height: 7 })
        );
    }

    #[test]
    fn should_refuse_to_place_a_block_without_its_parts_between_state_proofs() {
        let (before, after) = state_proofs_around(&proof());
        let mut block = proof();
        block.header = None;
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &before),
            Err(BlockProofError::MissingHeader)
        );
        let mut block = proof();
        block.block_id = None;
        assert_eq!(
            check_block_of_state_proofs(&block, &after, &before),
            Err(BlockProofError::MissingBlockId)
        );
    }

    /// Verify `proof` against the test quorum, expecting no Core height to be reported.
    fn refused(proof: &TenderdashBlockProof) -> Error {
        let quorum = TestQuorum::new();
        let error = verify_block_proof(proof, Network::Regtest, &quorum).unwrap_err();
        assert!(quorum.verified.lock().unwrap().is_empty());
        error
    }

    #[test]
    fn should_accept_a_block_the_quorum_signed() {
        let proof = proof();
        let quorum = TestQuorum::new();

        let header = verify_block_proof(&proof, Network::Regtest, &quorum).unwrap();

        assert_eq!(Some(header), proof.header.as_ref());
        assert_eq!(
            *quorum.verified.lock().unwrap(),
            [(QUORUM_TYPE, QUORUM_HASH, CORE_HEIGHT)]
        );
    }

    #[test]
    fn should_refuse_a_proof_without_its_parts() {
        let mut proof = proof();
        proof.header = None;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::MissingHeader)
        ));

        let mut proof = self::proof();
        proof.block_id = None;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::MissingBlockId)
        ));
    }

    #[test]
    fn should_refuse_a_header_that_does_not_hash_to_the_block_id() {
        let mut proof = proof();
        proof.header.as_mut().unwrap().data_hash[0] ^= 1;

        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::HeaderHashMismatch { height: 7 })
        ));
    }

    #[test]
    fn should_refuse_a_header_that_does_not_hash_to_the_state_id() {
        // The block hash leaves the Core height out, so only the state id catches it
        let mut proof = proof();
        proof.header.as_mut().unwrap().core_chain_locked_height += 1;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::StateIdMismatch { height: 7 })
        ));

        let mut proof = self::proof();
        proof.block_id.as_mut().unwrap().state_id[0] ^= 1;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::StateIdMismatch { height: 7 })
        ));
    }

    /// A node can change a header and derive a matching block id from it, but not sign it.
    #[test]
    fn should_refuse_a_consistent_header_the_quorum_did_not_sign() {
        let changes: [fn(&mut Header); 4] = [
            |header| header.data_hash[0] ^= 1,
            |header| header.results_hash[0] ^= 1,
            |header| header.core_chain_locked_height += 1,
            |header| header.chain_id.push('x'),
        ];
        for change in changes {
            let mut proof = proof();
            let header = proof.header.as_mut().unwrap();
            change(header);
            proof.block_id = Some(block_id_of(header));

            assert!(matches!(refused(&proof), Error::InvalidSignature { .. }));
        }
    }

    #[test]
    fn should_refuse_the_signature_of_another_block() {
        let mut proof = proof();
        proof.signature = signed_proof(header_of(8, &[])).signature;

        assert!(matches!(refused(&proof), Error::InvalidSignature { .. }));
    }

    #[test]
    fn should_refuse_a_signature_when_what_the_vote_covers_changes() {
        let changes: [fn(&mut TenderdashBlockProof); 3] = [
            |proof| proof.round += 1,
            |proof| proof.block_id.as_mut().unwrap().part_set_total += 1,
            |proof| proof.block_id.as_mut().unwrap().part_set_hash[0] ^= 1,
        ];
        for change in changes {
            let mut proof = proof();
            change(&mut proof);

            assert!(matches!(refused(&proof), Error::InvalidSignature { .. }));
        }
    }

    #[test]
    fn should_refuse_a_signature_of_another_key() {
        let quorum = TestQuorum::with_another_key();

        assert!(matches!(
            verify_block_proof(&proof(), Network::Regtest, &quorum),
            Err(Error::InvalidSignature { .. })
        ));
        assert!(quorum.verified.lock().unwrap().is_empty());
    }

    #[test]
    fn should_refuse_a_malformed_signature() {
        let mut proof = proof();
        proof.signature[5] ^= 1;
        assert!(matches!(
            refused(&proof),
            Error::InvalidSignature { .. } | Error::SignatureVerificationError { .. }
        ));

        proof.signature = vec![0; 96];
        assert!(matches!(
            refused(&proof),
            Error::SignatureVerificationError { .. }
        ));

        proof.signature = vec![1; 95];
        assert!(matches!(
            refused(&proof),
            Error::InvalidSignatureFormat { .. }
        ));
    }

    #[test]
    fn should_ask_for_the_key_of_the_quorum_the_proof_names() {
        // Signed for the quorum it names, which the provider does not know
        let mut proof = proof();
        proof.quorum_hash = vec![8; 32];
        sign(&mut proof);
        assert!(matches!(
            refused(&proof),
            Error::QuorumKeyUnavailable {
                quorum_type: QUORUM_TYPE,
                quorum_hash,
                core_chain_locked_height: CORE_HEIGHT,
                ..
            } if quorum_hash == [8; 32]
        ));
    }

    /// Outside devnets, the proof is refused for its quorum type before the provider is asked
    /// for a key, whether the provider knows the quorum or not.
    #[test]
    fn should_refuse_a_quorum_type_other_than_the_networks() {
        let mut other_type = proof();
        other_type.quorum_type = 100;
        sign(&mut other_type);
        assert!(matches!(
            refused(&other_type),
            Error::UnexpectedQuorumType {
                quorum_type: 100,
                network: Network::Regtest,
            }
        ));

        for network in [Network::Mainnet, Network::Testnet] {
            let quorum = TestQuorum::new();
            assert!(matches!(
                verify_block_proof(&proof(), network, &quorum),
                Err(Error::UnexpectedQuorumType {
                    quorum_type: QUORUM_TYPE,
                    network: refused_for,
                }) if refused_for == network
            ));
            assert!(quorum.verified.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn should_verify_a_devnet_block_signed_by_a_quorum_of_another_type() {
        let quorum = TestQuorum::new();

        verify_block_proof(&proof(), Network::Devnet, &quorum)
            .expect("a devnet can sign with another type than the SDK expects");

        assert_eq!(quorum.verified.lock().unwrap().len(), 1);
    }

    #[test]
    fn should_refuse_fields_no_vote_can_carry() {
        let mut proof = proof();
        proof.quorum_hash.pop();
        assert!(matches!(refused(&proof), Error::ResponseDecodeError { .. }));

        let mut proof = self::proof();
        proof.quorum_type = 256;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::VoteFieldOutOfRange {
                field: "quorum type",
                ..
            })
        ));

        let mut proof = self::proof();
        proof.round = u32::MAX;
        assert!(matches!(
            refused(&proof),
            Error::InvalidBlockProof(BlockProofError::VoteFieldOutOfRange { field: "round", .. })
        ));
    }
}
