use crate::crypto::SignatureScheme;
use crate::proto::types as pb;
use crate::sign::{block_seed_sign_item, SignItem};
use crate::validator_set::VALIDATOR_POWER;
use crate::{BlockId, ConsensusError, ValidatorSet};

/// A validator's share of the seed of a committed block. A share given away before the block is
/// decided would let others choose among seeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedShare {
    /// The height of the block.
    pub height: i64,
    /// The validator, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// The validator's position in the set that the sender knows, which is only a hint.
    pub index: i32,
    /// The validator's share of the quorum's signature.
    pub signature: [u8; 96],
}

/// The seed of a committed block: a signature of its quorum that nobody can know before the block
/// is decided. A signature has one encoding, so a block has one seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSeed {
    /// The height of the block.
    pub height: i64,
    /// The quorum's signature.
    pub signature: [u8; 96],
}

fn check_height(what: &'static str, height: i64) -> Result<i64, ConsensusError> {
    match height > 0 {
        true => Ok(height),
        false => Err(ConsensusError::malformed(what, "no such height")),
    }
}

fn signature(what: &'static str, signature: &[u8]) -> Result<[u8; 96], ConsensusError> {
    signature
        .try_into()
        .map_err(|_| ConsensusError::malformed(what, "the signature is not 96 bytes"))
}

impl SeedShare {
    /// Reads a share and checks what needs no chain state.
    pub fn from_proto(share: &pb::SeedShare) -> Result<Self, ConsensusError> {
        const WHAT: &str = "seed share";
        let pro_tx_hash = share.validator_pro_tx_hash.as_slice().try_into();
        if share.validator_index < 0 {
            return Err(ConsensusError::malformed(WHAT, "a negative index"));
        }
        Ok(Self {
            height: check_height(WHAT, share.height)?,
            pro_tx_hash: pro_tx_hash
                .map_err(|_| ConsensusError::malformed(WHAT, "a hash is not 32 bytes"))?,
            index: share.validator_index,
            signature: signature(WHAT, &share.signature)?,
        })
    }

    /// The share as messages hold it.
    pub fn to_proto(&self) -> pb::SeedShare {
        pb::SeedShare {
            height: self.height,
            validator_pro_tx_hash: self.pro_tx_hash.to_vec(),
            validator_index: self.index,
            signature: self.signature.to_vec(),
        }
    }
}

impl BlockSeed {
    /// Reads a seed and checks what needs no chain state.
    pub fn from_proto(seed: &pb::BlockSeed) -> Result<Self, ConsensusError> {
        const WHAT: &str = "block seed";
        Ok(Self {
            height: check_height(WHAT, seed.height)?,
            signature: signature(WHAT, &seed.signature)?,
        })
    }

    /// The seed as messages hold it.
    pub fn to_proto(&self) -> pb::BlockSeed {
        pb::BlockSeed {
            height: self.height,
            signature: self.signature.to_vec(),
        }
    }

    /// What the members of the quorum sign for the seed of a block.
    pub fn sign_item(chain_id: &str, height: i64, block_id: &BlockId) -> SignItem {
        block_seed_sign_item(chain_id, height, &block_id.signed_hash())
    }

    /// Checks that the quorum that decided the block signed the seed.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        block_id: &BlockId,
        validators: &ValidatorSet,
    ) -> Result<(), ConsensusError> {
        let item = Self::sign_item(chain_id, self.height, block_id);
        let sign_hash = validators.sign_hash(&item);
        match bls.verify(
            &validators.threshold_public_key,
            &sign_hash,
            &self.signature,
        ) {
            true => Ok(()),
            false => Err(ConsensusError::Signature("block seed")),
        }
    }

    /// Recovers the seed of a block from verified shares of different members, and checks it. The
    /// result does not tell whose shares it was made of.
    pub fn recover(
        bls: &dyn SignatureScheme,
        chain_id: &str,
        height: i64,
        block_id: &BlockId,
        validators: &ValidatorSet,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<Self, ConsensusError> {
        if (shares.len() as i64) * VALIDATOR_POWER < validators.recovery_power() {
            return Err(ConsensusError::malformed("block seed", "too few shares"));
        }
        let seed = Self {
            height,
            signature: bls.recover_signature(shares)?,
        };
        seed.verify(bls, chain_id, block_id, validators)?;
        Ok(seed)
    }
}
