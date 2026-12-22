use crate::proto::types as pb;
use crate::proto::types::{SignedMsgType, VoteExtensionType};

use crate::crypto::SignatureScheme;
use crate::evidence::check_vote_extensions;
use crate::sign::{vote_extension_sign_hash, vote_extension_type, vote_sign_hash};
use crate::{BlockId, ConsensusError, ValidatorSet, MAX_VOTE_EXTENSIONS};

const SIGNATURE_SIZE: usize = 96;

/// The two votes of a round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoteType {
    /// The vote on whether the proposal is good.
    Prevote,
    /// The vote to commit what enough prevotes agreed on.
    Precommit,
}

impl From<VoteType> for SignedMsgType {
    fn from(vote_type: VoteType) -> Self {
        match vote_type {
            VoteType::Prevote => Self::Prevote,
            VoteType::Precommit => Self::Precommit,
        }
    }
}

impl TryFrom<i32> for VoteType {
    type Error = ConsensusError;

    fn try_from(vote_type: i32) -> Result<Self, ConsensusError> {
        match SignedMsgType::try_from(vote_type) {
            Ok(SignedMsgType::Prevote) => Ok(Self::Prevote),
            Ok(SignedMsgType::Precommit) => Ok(Self::Precommit),
            _ => Err(ConsensusError::malformed("vote", "not a vote type")),
        }
    }
}

/// One validator's vote for a block, or for nil.
#[derive(Debug, Clone, PartialEq)]
pub struct Vote {
    /// Which of the round's votes this is.
    pub vote_type: VoteType,
    /// The height voted on.
    pub height: i64,
    /// The round voted in.
    pub round: i32,
    /// The block, or nil.
    pub block_id: BlockId,
    /// The validator, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// The validator's position in the set.
    pub index: i32,
    /// The validator's share of the quorum's signature.
    pub signature: Vec<u8>,
    /// What the application adds to a precommit, each with a share of its own.
    pub extensions: Vec<pb::VoteExtension>,
}

impl Vote {
    /// Reads a vote and checks what needs no chain state.
    pub fn from_proto(vote: &pb::Vote) -> Result<Self, ConsensusError> {
        let malformed = |reason| Err(ConsensusError::malformed("vote", reason));
        let vote_type = VoteType::try_from(vote.r#type)?;
        let block_id = BlockId::from_proto(vote.block_id.as_ref())?;
        if vote.height < 0 || vote.round < 0 || vote.validator_index < 0 {
            return malformed("a negative number");
        }
        if !block_id.is_nil() && !block_id.is_complete() {
            return malformed("the block ID is neither empty nor complete");
        }
        let Ok(pro_tx_hash) = vote.validator_pro_tx_hash.as_slice().try_into() else {
            return malformed("the validator's proTxHash is not 32 bytes");
        };
        if vote.block_signature.is_empty() || vote.block_signature.len() > SIGNATURE_SIZE {
            return malformed("the signature is missing or too long");
        }
        if vote_type != VoteType::Precommit || block_id.is_nil() {
            if !vote.vote_extensions.is_empty() {
                return malformed("only a precommit of a block has extensions");
            }
        } else {
            check_vote_extensions(&vote.vote_extensions)?;
        }
        Ok(Self {
            vote_type,
            height: vote.height,
            round: vote.round,
            block_id,
            pro_tx_hash,
            index: vote.validator_index,
            signature: vote.block_signature.clone(),
            extensions: vote.vote_extensions.clone(),
        })
    }

    /// The vote as messages hold it.
    pub fn to_proto(&self) -> pb::Vote {
        pb::Vote {
            r#type: SignedMsgType::from(self.vote_type).into(),
            height: self.height,
            round: self.round,
            block_id: Some(self.block_id.to_proto()),
            validator_pro_tx_hash: self.pro_tx_hash.to_vec(),
            validator_index: self.index,
            block_signature: self.signature.clone(),
            vote_extensions: self.extensions.clone(),
        }
    }

    /// The hash the validator signs for the block.
    pub fn sign_hash(&self, chain_id: &str, quorum_type: u8, quorum_hash: &[u8; 32]) -> [u8; 32] {
        vote_sign_hash(
            chain_id,
            quorum_type,
            quorum_hash,
            self.vote_type.into(),
            self.height,
            self.round,
            &self.block_id,
        )
    }

    /// The hash the validator signs for each extension.
    pub fn extension_sign_hashes(
        &self,
        chain_id: &str,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Vec<[u8; 32]>, ConsensusError> {
        if self.extensions.len() > MAX_VOTE_EXTENSIONS {
            return Err(ConsensusError::TooManyVoteExtensions(self.extensions.len()));
        }
        let mut hashes = Vec::with_capacity(self.extensions.len());
        for extension in &self.extensions {
            hashes.extend(vote_extension_sign_hash(
                chain_id,
                quorum_type,
                quorum_hash,
                self.height,
                self.round,
                extension,
            )?);
        }
        Ok(hashes)
    }

    /// Checks the validator's signatures over the block and the extensions.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
        public_key: Option<&[u8]>,
    ) -> Result<(), ConsensusError> {
        let (quorum_type, quorum_hash) = (validators.quorum_type, &validators.quorum_hash);
        let hashes = self.extension_sign_hashes(chain_id, quorum_type, quorum_hash)?;
        let Some(public_key) = public_key else {
            return Err(ConsensusError::Refused(
                "vote",
                "the voter's key is unknown",
            ));
        };
        let sign_hash = self.sign_hash(chain_id, quorum_type, quorum_hash);
        if !bls.verify(public_key, &sign_hash, &self.signature) {
            return Err(ConsensusError::Signature("vote"));
        }
        for (sign_hash, extension) in hashes.iter().zip(self.recoverable_extensions()) {
            if !bls.verify(public_key, sign_hash, &extension.signature) {
                return Err(ConsensusError::Signature("vote extension"));
            }
        }
        Ok(())
    }

    /// What tells apart the votes for a block whose extensions can be recovered together.
    pub(crate) fn extension_identity(
        &self,
        chain_id: &str,
        validators: &ValidatorSet,
    ) -> Result<Vec<u8>, ConsensusError> {
        let hashes =
            self.extension_sign_hashes(chain_id, validators.quorum_type, &validators.quorum_hash)?;
        let mut identity = Vec::with_capacity(hashes.len() * 36);
        for (extension, hash) in self.recoverable_extensions().zip(hashes) {
            identity.extend(extension.r#type.to_be_bytes());
            identity.extend(hash);
        }
        Ok(identity)
    }

    /// The extensions a quorum signs.
    pub(crate) fn recoverable_extensions(&self) -> impl Iterator<Item = &pb::VoteExtension> {
        self.extensions.iter().filter(|extension| {
            vote_extension_type(extension).is_ok_and(|kind| kind != VoteExtensionType::Default)
        })
    }
}
