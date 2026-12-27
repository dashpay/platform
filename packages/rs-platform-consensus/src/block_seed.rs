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

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;
    use crate::proto::version::Consensus;
    use crate::{digest, Block, Commit, ConsensusParams};

    const SEED: [u8; 96] = [7; 96];

    /// A block with these bytes after its other fields.
    fn block_with(rest: &[u8]) -> Vec<u8> {
        let commit = Commit::empty();
        let header = pb::Header {
            version: Some(Consensus { block: 14, app: 1 }),
            chain_id: "chain".to_string(),
            height: 5,
            time: Some(Default::default()),
            last_block_id: Some(BlockId::default().to_proto()),
            last_commit_hash: digest::commit_hash(&commit.threshold_block_signature).to_vec(),
            data_hash: digest::data_hash(&[]).to_vec(),
            evidence_hash: digest::evidence_hash(&[]).to_vec(),
            validators_hash: vec![1; 32],
            next_validators_hash: vec![1; 32],
            consensus_hash: vec![1; 32],
            next_consensus_hash: vec![1; 32],
            app_hash: vec![1; 32],
            results_hash: vec![1; 32],
            proposer_pro_tx_hash: vec![2; 32],
            ..Default::default()
        };
        let block = pb::Block {
            header: Some(header),
            data: Some(Default::default()),
            evidence: Some(Default::default()),
            last_commit: Some(commit.to_proto()),
            ..Default::default()
        };
        [block.encode_to_vec(), rest.to_vec()].concat()
    }

    fn field(content: &[u8]) -> Vec<u8> {
        let mut field = vec![7 << 3 | 2];
        prost::encoding::encode_varint(content.len() as u64, &mut field);
        field.extend(content);
        field
    }

    fn at(version: i32) -> ConsensusParams {
        ConsensusParams {
            consensus_version: version,
            ..Default::default()
        }
    }

    /// Tenderdash takes no other encoding: with one, a field that a later version gives a meaning
    /// could be in a block that only some releases take.
    #[test]
    fn should_read_a_seed_in_its_one_encoding_only() {
        let seed = BlockSeed {
            height: 4,
            signature: SEED,
        };
        let content = seed.to_proto().encode_to_vec();
        let signature = &content[2..];
        let read = |rest: &[u8], version| {
            let block = Block::decode_at(&block_with(rest), &at(version));
            block.map(|block| block.last_block_seed)
        };
        assert_eq!(read(&[], 4), Ok(None));
        assert_eq!(read(&field(&content), 4), Ok(Some(seed.clone())));
        assert_eq!(read(&field(&content), 5), Ok(Some(seed)));
        let odd = [
            field(&[&content[..], &[3 << 3, 1]].concat()),
            field(&[&content[..], &content[..]].concat()),
            field(&content).repeat(2),
            [field(&content), field(&[])].concat(),
            field(&[signature, &content[..2]].concat()),
            field(&[&[8, 0x84, 0][..], signature].concat()),
            field(&[]),
            field(&[1, 2, 3]),
            vec![7 << 3, 1],
        ];
        for (index, rest) in odd.iter().enumerate() {
            assert!(read(rest, 4).is_err(), "{index}");
            // Nobody looked at the field before.
            assert_eq!(read(rest, 3), Ok(None), "{index}");
        }
    }

    #[test]
    fn should_read_a_stored_block_whatever_is_in_a_field_that_had_no_meaning() {
        let junk = vec![7 << 3, 1];
        let read = |rest: &[u8]| Block::decode(&block_with(rest)).map(|block| block.height());
        assert_eq!(read(&junk), Ok(5));
        assert_eq!(read(&[&junk[..], &[6 << 3, 1]].concat()), Ok(5));
        assert!(read(&[1 << 3, 1]).is_err());
    }
}
