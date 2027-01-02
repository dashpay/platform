use std::iter;

use crate::proto::types as pb;
use crate::proto::types::{SignedMsgType, VoteExtensionType};

use crate::crypto::SignatureScheme;
use crate::evidence::check_vote_extensions;
use crate::sign::{extension_sign_items, vote_extension_type, vote_sign_item, SignItem};
use crate::{BlockId, ConsensusError, ValidatorSet};

const SIGNATURE_SIZE: usize = 96;

/// A hash and the signature over it.
type SignedHash<'a> = ([u8; 32], &'a [u8]);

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

impl From<VoteType> for i32 {
    fn from(vote_type: VoteType) -> Self {
        SignedMsgType::from(vote_type).into()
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

    /// What the validator signs for the block.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        vote_sign_item(
            chain_id,
            self.vote_type,
            self.height,
            self.round,
            &self.block_id,
        )
    }

    /// What the validator signs for the extensions.
    pub fn extension_sign_items(&self, chain_id: &str) -> Result<Vec<SignItem>, ConsensusError> {
        extension_sign_items(chain_id, self.height, self.round, &self.extensions)
    }

    /// The validator's signatures over the block and then over the extensions.
    pub fn signatures(
        &self,
        chain_id: &str,
        validators: &ValidatorSet,
    ) -> Result<Vec<SignedHash<'_>>, ConsensusError> {
        let items = self.extension_sign_items(chain_id)?;
        let extensions = items.iter().zip(self.recoverable_extensions());
        let block = (
            validators.sign_hash(&self.sign_item(chain_id)),
            &self.signature[..],
        );
        Ok(iter::once(block)
            .chain(
                extensions.map(|(item, extension)| {
                    (validators.sign_hash(item), &extension.signature[..])
                }),
            )
            .collect())
    }

    /// Checks the validator's signatures over the block and the extensions.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
        public_key: Option<&[u8]>,
    ) -> Result<(), ConsensusError> {
        let signatures = self.signatures(chain_id, validators)?;
        let Some(public_key) = public_key else {
            return Err(ConsensusError::Refused(
                "vote",
                "the voter's key is unknown",
            ));
        };
        let is_good = |(hash, signature): &SignedHash<'_>| bls.verify(public_key, hash, signature);
        match signatures.iter().position(|signature| !is_good(signature)) {
            None => Ok(()),
            Some(0) => Err(ConsensusError::Signature("vote")),
            Some(_) => Err(ConsensusError::Signature("vote extension")),
        }
    }

    /// Whether another vote has the same extensions, whatever their signatures.
    pub fn has_same_extensions(&self, other: &Self) -> bool {
        let contents = |vote: &Self| {
            let extensions = vote.extensions.iter();
            let contents = extensions.map(|one| (one.r#type, one.extension.clone()));
            contents.collect::<Vec<_>>()
        };
        contents(self) == contents(other)
    }

    /// What tells apart the votes for a block whose extensions can be recovered together.
    pub(crate) fn extension_identity(
        &self,
        chain_id: &str,
        validators: &ValidatorSet,
    ) -> Result<Vec<u8>, ConsensusError> {
        let items = self.extension_sign_items(chain_id)?;
        let mut identity = Vec::with_capacity(items.len() * 36);
        for (extension, item) in self.recoverable_extensions().zip(items) {
            identity.extend(extension.r#type.to_be_bytes());
            identity.extend(validators.sign_hash(&item));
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
