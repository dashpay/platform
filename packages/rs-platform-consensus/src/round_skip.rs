use crate::crypto::SignatureScheme;
use crate::evidence::GO_ZERO_TIME;
use crate::proto::types as pb;
use crate::sign::{heartbeat_sign_item, round_skip_sign_item, SignItem};
use crate::{ConsensusError, Time, ValidatorSet};

/// A proposer's sign that it is alive while its round waits for transactions.
#[derive(Debug, Clone, PartialEq)]
pub struct ProposerHeartbeat {
    /// The height the proposer proposes at.
    pub height: i64,
    /// The proposer's round.
    pub round: i32,
    /// A number that grows with each heartbeat of the round.
    pub sequence: u64,
    /// The proposer, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// When the proposer signed.
    pub timestamp: Time,
    /// The proposer's signature.
    pub signature: Vec<u8>,
}

/// A validator's wish to leave a round whose proposer is silent.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundSkipVote {
    /// The height of the round.
    pub height: i64,
    /// The round to leave.
    pub round: i32,
    /// The validator, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// The validator's position in the set.
    pub index: i32,
    /// The validator's share of the quorum's signature.
    pub signature: Vec<u8>,
}

/// The proof that enough validators gave up on a round.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundSkipCertificate {
    /// The height of the round.
    pub height: i64,
    /// The round to leave.
    pub round: i32,
    /// The quorum that signed.
    pub quorum_hash: [u8; 32],
    /// The quorum's signature.
    pub signature: Vec<u8>,
}

fn check_round(what: &'static str, height: i64, round: i32) -> Result<(), ConsensusError> {
    if height <= 0 || round < 0 {
        return Err(ConsensusError::malformed(what, "no such height or round"));
    }
    Ok(())
}

fn check_signature(what: &'static str, signature: &[u8]) -> Result<(), ConsensusError> {
    if signature.is_empty() || signature.len() > 96 {
        return Err(ConsensusError::malformed(
            what,
            "the signature is missing or too long",
        ));
    }
    Ok(())
}

fn hash32(what: &'static str, hash: &[u8]) -> Result<[u8; 32], ConsensusError> {
    hash.try_into()
        .map_err(|_| ConsensusError::malformed(what, "a hash is not 32 bytes"))
}

impl ProposerHeartbeat {
    /// Reads a heartbeat and checks what needs no chain state.
    pub fn from_proto(heartbeat: &pb::ProposerHeartbeat) -> Result<Self, ConsensusError> {
        const WHAT: &str = "proposer heartbeat";
        check_round(WHAT, heartbeat.height, heartbeat.round)?;
        check_signature(WHAT, &heartbeat.signature)?;
        Ok(Self {
            height: heartbeat.height,
            round: heartbeat.round,
            sequence: heartbeat.sequence,
            pro_tx_hash: hash32(WHAT, &heartbeat.proposer_pro_tx_hash)?,
            timestamp: heartbeat.timestamp.unwrap_or(GO_ZERO_TIME).into(),
            signature: heartbeat.signature.clone(),
        })
    }

    /// What the proposer signs.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        heartbeat_sign_item(chain_id, self)
    }

    /// The heartbeat as messages hold it.
    pub fn to_proto(&self) -> pb::ProposerHeartbeat {
        pb::ProposerHeartbeat {
            height: self.height,
            round: self.round,
            sequence: self.sequence,
            proposer_pro_tx_hash: self.pro_tx_hash.to_vec(),
            timestamp: Some(self.timestamp.into()),
            signature: self.signature.clone(),
        }
    }

    /// Checks the proposer's signature.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
        public_key: &[u8],
    ) -> Result<(), ConsensusError> {
        let sign_hash = validators.sign_hash(&self.sign_item(chain_id));
        if bls.verify(public_key, &sign_hash, &self.signature) {
            Ok(())
        } else {
            Err(ConsensusError::Signature("proposer heartbeat"))
        }
    }
}

impl RoundSkipVote {
    /// Reads a vote and checks what needs no chain state.
    pub fn from_proto(vote: &pb::RoundSkipVote) -> Result<Self, ConsensusError> {
        const WHAT: &str = "round skip vote";
        check_round(WHAT, vote.height, vote.round)?;
        check_signature(WHAT, &vote.signature)?;
        if vote.validator_index < 0 {
            return Err(ConsensusError::malformed(WHAT, "a negative index"));
        }
        Ok(Self {
            height: vote.height,
            round: vote.round,
            pro_tx_hash: hash32(WHAT, &vote.validator_pro_tx_hash)?,
            index: vote.validator_index,
            signature: vote.signature.clone(),
        })
    }

    /// What the validator signs, which is the same for every validator.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        round_skip_sign_item(chain_id, self.height, self.round)
    }

    /// The vote as messages hold it.
    pub fn to_proto(&self) -> pb::RoundSkipVote {
        pb::RoundSkipVote {
            height: self.height,
            round: self.round,
            validator_pro_tx_hash: self.pro_tx_hash.to_vec(),
            validator_index: self.index,
            signature: self.signature.clone(),
        }
    }

    /// Checks the validator's signature.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
        public_key: &[u8],
    ) -> Result<(), ConsensusError> {
        let sign_hash = validators.sign_hash(&self.sign_item(chain_id));
        if bls.verify(public_key, &sign_hash, &self.signature) {
            Ok(())
        } else {
            Err(ConsensusError::Signature("round skip vote"))
        }
    }
}

impl RoundSkipCertificate {
    /// Reads a certificate and checks what needs no chain state.
    pub fn from_proto(certificate: &pb::RoundSkipCertificate) -> Result<Self, ConsensusError> {
        const WHAT: &str = "round skip certificate";
        check_round(WHAT, certificate.height, certificate.round)?;
        if certificate.threshold_signature.len() != 96 {
            return Err(ConsensusError::malformed(
                WHAT,
                "the signature is not 96 bytes",
            ));
        }
        Ok(Self {
            height: certificate.height,
            round: certificate.round,
            quorum_hash: hash32(WHAT, &certificate.quorum_hash)?,
            signature: certificate.threshold_signature.clone(),
        })
    }

    /// What the quorum signs.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        round_skip_sign_item(chain_id, self.height, self.round)
    }

    /// The certificate as messages hold it.
    pub fn to_proto(&self) -> pb::RoundSkipCertificate {
        pb::RoundSkipCertificate {
            height: self.height,
            round: self.round,
            quorum_hash: self.quorum_hash.to_vec(),
            threshold_signature: self.signature.clone(),
        }
    }

    /// Recovers a certificate from votes of different validators for the same round.
    pub fn recover<'a>(
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
        votes: impl IntoIterator<Item = &'a RoundSkipVote>,
    ) -> Result<Self, ConsensusError> {
        let refused = |reason| ConsensusError::Refused("round skip recovery", reason);
        let votes: Vec<_> = votes.into_iter().collect();
        let (height, round) = votes
            .first()
            .map(|vote| (vote.height, vote.round))
            .ok_or_else(|| refused("no votes"))?;
        let mut shares = Vec::with_capacity(votes.len());
        let mut power = 0;
        for vote in votes {
            let index = validators
                .index_of(&vote.pro_tx_hash)
                .ok_or_else(|| refused("a voter is not a validator"))?;
            power += validators.validators[index].voting_power;
            let share = vote
                .signature
                .as_slice()
                .try_into()
                .map_err(|_| ConsensusError::Signature("threshold share"))?;
            shares.push((vote.pro_tx_hash, share));
        }
        if power < validators.round_skip_power() {
            return Err(refused("too few votes"));
        }
        let certificate = Self {
            height,
            round,
            quorum_hash: validators.quorum_hash,
            signature: bls.recover_signature(&shares)?.to_vec(),
        };
        certificate.verify(bls, chain_id, validators)?;
        Ok(certificate)
    }

    /// Checks that this quorum signed the certificate.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        validators: &ValidatorSet,
    ) -> Result<(), ConsensusError> {
        if self.quorum_hash != validators.quorum_hash {
            return Err(ConsensusError::Mismatch("round skip quorum hash"));
        }
        let sign_hash = validators.sign_hash(&self.sign_item(chain_id));
        if bls.verify(
            &validators.threshold_public_key,
            &sign_hash,
            &self.signature,
        ) {
            Ok(())
        } else {
            Err(ConsensusError::Signature("round skip certificate"))
        }
    }
}
