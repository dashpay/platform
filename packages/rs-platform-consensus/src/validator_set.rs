use crate::address::is_valid_node_address;
use crate::merkle;
use crate::proto::abci::{ValidatorSetUpdate, ValidatorUpdate};
use crate::proto::crypto::{public_key, PublicKey};
use crate::proto::types as pb;

use crate::crypto::SignatureScheme;
use crate::sign::SignItem;
use crate::{BlockId, Commit, ConsensusError, ConsensusParams};

/// The voting power of every validator.
pub const VALIDATOR_POWER: i64 = 100;
const BLS_KEY_SIZE: usize = 48;

/// A member of a validator set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validator {
    /// The masternode, as Dash Core prints its proTxHash.
    pub pro_tx_hash: [u8; 32],
    /// The member's share of the quorum's key, when this node knows it.
    pub public_key: Option<Vec<u8>>,
    /// The voting power, [`VALIDATOR_POWER`] for a member.
    pub voting_power: i64,
    /// The address other validators reach the member at, or empty.
    pub node_address: String,
    /// Whether the member votes and never proposes.
    pub only_votes: bool,
}

/// The quorum that decides the blocks of a height, its members in proTxHash order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatorSet {
    /// The members.
    pub validators: Vec<Validator>,
    /// The quorum's key, which verifies its threshold signatures.
    pub threshold_public_key: Vec<u8>,
    /// The quorum, as Dash Core prints its hash.
    pub quorum_hash: [u8; 32],
    /// The quorum's type, a Dash Core `LLMQType`.
    pub quorum_type: u8,
    /// The voting power that decides, or 0 for the quorum type's.
    pub voting_power_threshold: u64,
    /// Whether every member's key share is known.
    pub has_public_keys: bool,
}

/// The size and the threshold of a quorum type. Tenderdash leaves `llmq_test` out.
pub fn quorum_params(quorum_type: u8) -> Option<(usize, usize)> {
    Some(match quorum_type {
        1 => (50, 30),
        2 => (400, 240),
        3 => (400, 340),
        4 => (100, 67),
        5 => (60, 45),
        6 => (25, 17),
        101 => (12, 6),
        102 | 104 | 106 => (3, 2),
        103 => (4, 2),
        105 => (8, 4),
        107 => (12, 8),
        _ => return None,
    })
}

impl ValidatorSet {
    /// Reads a stored validator set.
    pub fn from_proto(
        bls: &dyn SignatureScheme,
        set: &pb::ValidatorSet,
    ) -> Result<Self, ConsensusError> {
        let read = Self::from_checked(set)?;
        read.validate(bls)?;
        Ok(read)
    }

    /// Reads a set that was checked before.
    pub fn from_checked(set: &pb::ValidatorSet) -> Result<Self, ConsensusError> {
        Ok(Self {
            validators: set
                .validators
                .iter()
                .map(|validator| {
                    validator_from(
                        validator.pub_key.as_ref(),
                        validator.voting_power,
                        &validator.pro_tx_hash,
                        &validator.node_address,
                        validator.cannot_propose,
                    )
                })
                .collect::<Result<_, _>>()?,
            threshold_public_key: key_bytes(
                set.threshold_public_key
                    .as_ref()
                    .and_then(|key| key.sum.as_ref())
                    .ok_or_else(|| malformed("no threshold public key"))?,
            )?,
            quorum_hash: hash32(&set.quorum_hash)?,
            quorum_type: set
                .quorum_type
                .try_into()
                .map_err(|_| malformed("unsupported quorum type"))?,
            voting_power_threshold: set.voting_power_threshold,
            has_public_keys: set.has_public_keys,
        })
    }

    /// The set as Tenderdash stores and sends it.
    pub fn to_proto(&self) -> pb::ValidatorSet {
        pb::ValidatorSet {
            validators: self
                .validators
                .iter()
                .map(|validator| pb::Validator {
                    pub_key: validator.public_key.as_deref().map(bls_key),
                    voting_power: validator.voting_power,
                    pro_tx_hash: validator.pro_tx_hash.to_vec(),
                    node_address: validator.node_address.clone(),
                    cannot_propose: validator.only_votes,
                    ..Default::default()
                })
                .collect(),
            proposer: None,
            total_voting_power: self.total_power(),
            threshold_public_key: Some(bls_key(&self.threshold_public_key)),
            quorum_type: self.quorum_type.into(),
            quorum_hash: self.quorum_hash.to_vec(),
            has_public_keys: self.has_public_keys,
            voting_power_threshold: self.voting_power_threshold,
        }
    }

    /// The first set of a chain, as the application names it.
    pub fn from_update(
        bls: &dyn SignatureScheme,
        update: &ValidatorSetUpdate,
        quorum_type: u8,
        params: &ConsensusParams,
    ) -> Result<Self, ConsensusError> {
        let nobody = Self {
            validators: Vec::new(),
            threshold_public_key: Vec::new(),
            quorum_hash: [0; 32],
            quorum_type,
            voting_power_threshold: 0,
            has_public_keys: false,
        };
        nobody.update(bls, Some(update), params)
    }

    /// The set as an application names it.
    pub fn to_update(&self) -> ValidatorSetUpdate {
        ValidatorSetUpdate {
            validator_updates: self
                .validators
                .iter()
                .map(|validator| ValidatorUpdate {
                    pub_key: validator.public_key.as_deref().map(bls_key),
                    power: validator.voting_power,
                    pro_tx_hash: validator.pro_tx_hash.to_vec(),
                    node_address: validator.node_address.clone(),
                    cannot_propose: validator.only_votes,
                })
                .collect(),
            threshold_public_key: Some(bls_key(&self.threshold_public_key)),
            quorum_hash: self.quorum_hash.to_vec(),
        }
    }

    /// The set after an application's update, which holds from the next height. An update for the
    /// same quorum changes members; one for another quorum replaces the set.
    pub fn update(
        &self,
        bls: &dyn SignatureScheme,
        update: Option<&ValidatorSetUpdate>,
        params: &ConsensusParams,
    ) -> Result<Self, ConsensusError> {
        let mut next = self.clone();
        if let Some(update) = update {
            self.check_update(update, params)?;
            let members = update
                .validator_updates
                .iter()
                .map(|validator| {
                    validator_from(
                        validator.pub_key.as_ref(),
                        validator.power,
                        &validator.pro_tx_hash,
                        &validator.node_address,
                        validator.cannot_propose && params.fixes_validators(),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            // An update without a key, and so without members, says nothing about the set.
            if let Some(key) = update
                .threshold_public_key
                .as_ref()
                .and_then(|key| key.sum.as_ref())
            {
                let key = key_bytes(key)?;
                let quorum_hash = hash32(&update.quorum_hash)?;
                if !members.is_empty()
                    && quorum_hash == self.quorum_hash
                    && !params.fixes_validators()
                {
                    return self.change_same_quorum(bls, members, key, params);
                }
                if !members.is_empty() {
                    next.validators.clear();
                    next.voting_power_threshold = 0;
                    next.change_members(members, false, false)?;
                    if quorum_hash == self.quorum_hash {
                        next.keep_what_is_known(self);
                    }
                    next.has_public_keys = next.has_all_keys();
                    next.quorum_hash = quorum_hash;
                } else if quorum_hash != [0; 32] {
                    next.quorum_hash = quorum_hash;
                }
                next.threshold_public_key = key;
            }
        }
        if let Some(threshold) = params.voting_power_threshold {
            next.voting_power_threshold = threshold;
        }
        // Few blocks change it, and to check all keys takes long.
        if next != *self {
            next.validate(bls)?;
        }
        Ok(next)
    }

    /// The set after changes to the members of its quorum. A member without a key keeps the one it
    /// had, and a set that lacked keys can have them all now.
    fn change_same_quorum(
        &self,
        bls: &dyn SignatureScheme,
        members: Vec<Validator>,
        threshold_public_key: Vec<u8>,
        params: &ConsensusParams,
    ) -> Result<Self, ConsensusError> {
        let mut next = self.clone();
        let is_same_key = threshold_public_key == self.threshold_public_key;
        let new_keys = members
            .iter()
            .filter(|member| member.voting_power > 0 && member.public_key.is_some())
            .count();
        next.change_members(members, true, self.has_public_keys && is_same_key)?;
        next.threshold_public_key = threshold_public_key;
        next.has_public_keys = next.has_all_keys();
        if let Some(threshold) = params.voting_power_threshold {
            next.voting_power_threshold = threshold;
        }
        if self.has_public_keys && !next.has_public_keys {
            return Err(malformed("an update takes keys away"));
        }
        if self.has_public_keys || !next.has_public_keys || new_keys == next.validators.len() {
            next.validate(bls)?;
            return Ok(next);
        }
        // The keys that were there already may never have been checked.
        next.has_public_keys = false;
        next.validate(bls)?;
        next.has_public_keys = next.validate_public_keys(bls).is_ok();
        Ok(next)
    }

    /// Takes the members' keys from another list of the same quorum, if this one lacks some and the
    /// other has all. Gives whether it did. Dash Core can know them only after the quorum was named.
    pub fn learn_keys(&mut self, known: &Self) -> bool {
        let is_same = (
            self.quorum_type,
            &self.quorum_hash,
            &self.threshold_public_key,
        ) == (
            known.quorum_type,
            &known.quorum_hash,
            &known.threshold_public_key,
        );
        if self.has_public_keys || !known.has_public_keys || !is_same {
            return false;
        }
        let earlier = self.clone();
        self.keep_what_is_known(known);
        self.has_public_keys = self.has_all_keys();
        if !self.has_public_keys {
            *self = earlier;
        }
        self.has_public_keys
    }

    /// Takes the keys and addresses that a list of the same quorum had for members of whom this one
    /// leaves them out. A member can leave the masternode list and vote on until its term ends.
    fn keep_what_is_known(&mut self, earlier: &Self) {
        for member in &mut self.validators {
            let index = earlier.index_of(&member.pro_tx_hash);
            let Some(known) = index.map(|index| &earlier.validators[index]) else {
                continue;
            };
            if member.public_key.is_none() {
                member.public_key.clone_from(&known.public_key);
            }
            if member.node_address.is_empty() {
                member.node_address.clone_from(&known.node_address);
            }
        }
    }

    /// The positions of the members that propose, in order.
    pub fn proposers(&self) -> Vec<usize> {
        let members = self.validators.iter().enumerate();
        members
            .filter(|(_, member)| !member.only_votes)
            .map(|(index, _)| index)
            .collect()
    }

    fn has_all_keys(&self) -> bool {
        let mut members = self.validators.iter();
        !self.validators.is_empty() && members.all(|member| member.public_key.is_some())
    }

    fn check_update(
        &self,
        update: &ValidatorSetUpdate,
        params: &ConsensusParams,
    ) -> Result<(), ConsensusError> {
        let no_key = update
            .threshold_public_key
            .as_ref()
            .is_none_or(|key| key.sum.is_none());
        if !update.validator_updates.is_empty() && no_key {
            return Err(malformed("members without a threshold public key"));
        }
        for validator in &update.validator_updates {
            if validator.power == 0 {
                continue;
            }
            let Some(sum) = validator.pub_key.as_ref().and_then(|key| key.sum.as_ref()) else {
                continue;
            };
            let key_type = match sum {
                public_key::Sum::Ed25519(_) => "ed25519",
                public_key::Sum::Secp256k1(_) => "secp256k1",
                public_key::Sum::Bls12381(_) => "bls12381",
            };
            if !params
                .pub_key_types
                .iter()
                .any(|allowed| allowed == key_type)
            {
                return Err(malformed("a key of a type the parameters do not allow"));
            }
        }
        Ok(())
    }

    fn change_members(
        &mut self,
        mut changes: Vec<Validator>,
        allow_removals: bool,
        keeps_keys: bool,
    ) -> Result<(), ConsensusError> {
        changes.sort_by_key(|change| change.pro_tx_hash);
        if changes
            .windows(2)
            .any(|pair| pair[0].pro_tx_hash == pair[1].pro_tx_hash)
        {
            return Err(malformed("the same member twice"));
        }
        for mut change in changes {
            let position = self
                .validators
                .binary_search_by(|validator| validator.pro_tx_hash.cmp(&change.pro_tx_hash));
            match (change.voting_power, position) {
                (0, Ok(index)) if allow_removals => {
                    self.validators.remove(index);
                }
                (0, _) => return Err(malformed("a member that is not there is removed")),
                (VALIDATOR_POWER, Ok(index)) => {
                    let member = &mut self.validators[index];
                    if keeps_keys && change.public_key.is_none() {
                        change.public_key = member.public_key.take();
                    }
                    *member = change;
                }
                (VALIDATOR_POWER, Err(index)) => self.validators.insert(index, change),
                _ => return Err(malformed("a voting power other than 0 or 100")),
            }
        }
        Ok(())
    }

    pub(crate) fn validate(&self, bls: &dyn SignatureScheme) -> Result<(), ConsensusError> {
        if self.validators.is_empty() {
            return Err(malformed("no members"));
        }
        if self.validators.iter().all(|member| member.only_votes) {
            return Err(malformed("no member proposes"));
        }
        if !matches!(self.quorum_type, 1..=6 | 100..=107 | 111) {
            return Err(malformed("unsupported quorum type"));
        }
        if self.threshold_public_key.len() != BLS_KEY_SIZE {
            return Err(malformed("the threshold public key is not a BLS key"));
        }
        if self.has_public_keys {
            self.validate_public_keys(bls)?;
        }
        self.validate_threshold()
    }

    fn validate_public_keys(&self, bls: &dyn SignatureScheme) -> Result<(), ConsensusError> {
        let shares = self
            .validators
            .iter()
            .map(|validator| {
                let key = validator
                    .public_key
                    .as_deref()
                    .and_then(|key| key.try_into().ok())
                    .ok_or_else(|| malformed("a member without a BLS key"))?;
                Ok((validator.pro_tx_hash, key))
            })
            .collect::<Result<Vec<_>, ConsensusError>>()?;
        if bls.recover_public_key(&shares)?.as_slice() != self.threshold_public_key {
            return Err(malformed("the members' keys do not make the quorum's key"));
        }
        Ok(())
    }

    fn validate_threshold(&self) -> Result<(), ConsensusError> {
        let total = self.total_power();
        let threshold = self.threshold_power();
        if threshold <= 0 || threshold > total {
            return Err(malformed("a threshold no vote can reach"));
        }
        if self.voting_power_threshold > 0 {
            return Ok(());
        }
        let valid = match quorum_params(self.quorum_type) {
            Some((size, _)) => self.validators.len() <= size,
            None => match self.validators.len() {
                1 | 2 => threshold == total,
                3 => threshold >= total * 2 / 3,
                _ => threshold > total * 2 / 3,
            },
        };
        if valid {
            Ok(())
        } else {
            Err(malformed("the threshold does not suit the members"))
        }
    }

    /// The voting power of all members.
    pub fn total_power(&self) -> i64 {
        self.validators.len() as i64 * VALIDATOR_POWER
    }

    /// The voting power that decides.
    pub fn threshold_power(&self) -> i64 {
        match self.voting_power_threshold {
            0 => self.recovery_power(),
            threshold => i64::try_from(threshold).unwrap_or(i64::MAX),
        }
    }

    /// The voting power whose signature shares make the quorum's signature.
    pub fn recovery_power(&self) -> i64 {
        let members = quorum_params(self.quorum_type)
            .map_or(self.validators.len() * 2 / 3 + 1, |(_, threshold)| {
                threshold
            });
        members as i64 * VALIDATOR_POWER
    }

    /// The voting power that skips a round: enough to decide and to recover a signature.
    pub fn round_skip_power(&self) -> i64 {
        self.threshold_power().max(self.recovery_power())
    }

    /// Whether every majority that decides can also prove that it skips a round.
    pub fn round_skips_provable(&self) -> bool {
        self.threshold_power() <= self.recovery_power()
    }

    /// The hash a block's header holds. It covers the quorum and its key, not the members.
    pub fn hash(&self) -> [u8; 32] {
        merkle::root(&[self.threshold_public_key.as_slice(), &self.quorum_hash])
    }

    /// The hash a member of this quorum signs for an item.
    pub fn sign_hash(&self, item: &SignItem) -> [u8; 32] {
        item.hash(self.quorum_type, &self.quorum_hash)
    }

    /// The position of a member.
    pub fn index_of(&self, pro_tx_hash: &[u8]) -> Option<usize> {
        self.validators
            .iter()
            .position(|validator| validator.pro_tx_hash == pro_tx_hash)
    }

    /// Checks that this quorum committed `block_id` at `height`.
    pub fn verify_commit(
        &self,
        bls: &dyn SignatureScheme,
        chain_id: &str,
        block_id: &BlockId,
        height: i64,
        commit: &Commit,
    ) -> Result<(), ConsensusError> {
        if commit.height != height {
            return Err(ConsensusError::Mismatch("commit height"));
        }
        if commit.block_id != *block_id {
            return Err(ConsensusError::Mismatch("commit block ID"));
        }
        let extensions = &commit.threshold_vote_extensions;
        let extension_items = commit.extension_sign_items(chain_id)?;
        if commit.quorum_hash != self.quorum_hash {
            return Err(ConsensusError::Mismatch("commit quorum hash"));
        }
        let verify = |item: &SignItem, signature: &[u8]| {
            bls.verify(&self.threshold_public_key, &self.sign_hash(item), signature)
        };
        if !verify(
            &commit.sign_item(chain_id),
            &commit.threshold_block_signature,
        ) {
            return Err(ConsensusError::Signature("block"));
        }
        if extension_items.len() != extensions.len() {
            return Err(ConsensusError::VoteExtensionCount {
                extensions: extension_items.len(),
                signatures: extensions.len(),
            });
        }
        for (item, extension) in extension_items.iter().zip(extensions) {
            if !verify(item, &extension.signature) {
                return Err(ConsensusError::Signature("vote extension"));
            }
        }
        Ok(())
    }
}

fn malformed(reason: &str) -> ConsensusError {
    ConsensusError::malformed("validator set", reason)
}

fn hash32(hash: &[u8]) -> Result<[u8; 32], ConsensusError> {
    hash.try_into()
        .map_err(|_| malformed("a hash is not 32 bytes"))
}

fn bls_key(key: &[u8]) -> PublicKey {
    PublicKey {
        sum: Some(public_key::Sum::Bls12381(key.to_vec())),
    }
}

fn key_bytes(key: &public_key::Sum) -> Result<Vec<u8>, ConsensusError> {
    let (key, size) = match key {
        public_key::Sum::Ed25519(key) => (key, 32),
        public_key::Sum::Secp256k1(key) => (key, 33),
        public_key::Sum::Bls12381(key) => (key, BLS_KEY_SIZE),
    };
    if key.len() != size {
        return Err(malformed("a public key has the wrong size"));
    }
    Ok(key.clone())
}

fn validator_from(
    public_key: Option<&PublicKey>,
    voting_power: i64,
    pro_tx_hash: &[u8],
    node_address: &str,
    only_votes: bool,
) -> Result<Validator, ConsensusError> {
    if voting_power < 0 {
        return Err(malformed("a negative voting power"));
    }
    if !is_valid_node_address(node_address) {
        return Err(malformed("an invalid node address"));
    }
    Ok(Validator {
        pro_tx_hash: hash32(pro_tx_hash)?,
        public_key: public_key
            .and_then(|key| key.sum.as_ref())
            .map(key_bytes)
            .transpose()?,
        voting_power,
        node_address: node_address.to_string(),
        only_votes,
    })
}
