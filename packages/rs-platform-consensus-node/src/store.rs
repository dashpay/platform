use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use platform_consensus::machine::Decided;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::types as pb;
use platform_consensus::{
    Block, BlockId, BlockSeed, ChainState, Commit, ConsensusParams, LightBlock, Part, PartSet,
    PartSetHeader, PreviousBlock, SignatureScheme, ValidatorSet, Witnesses,
};
use prost::Message;
use prost_types::Timestamp;
use sha2::{Digest, Sha256};

use crate::database::{Batch, Database, Write};

/// What is kept of a block next to its parts.
#[derive(Clone, PartialEq, Message)]
pub struct BlockMeta {
    /// The block's ID.
    #[prost(message, optional, tag = "1")]
    pub block_id: Option<pb::BlockId>,
    /// The block's header.
    #[prost(message, optional, tag = "2")]
    pub header: Option<pb::Header>,
    /// The size of the block in bytes.
    #[prost(int64, tag = "3")]
    pub size: i64,
    /// The number of transactions.
    #[prost(int64, tag = "4")]
    pub transactions: i64,
    /// The round the block was decided in.
    #[prost(int32, tag = "5")]
    pub round: i32,
    /// Whether the block holds a chain lock of Dash Core.
    #[prost(bool, tag = "6")]
    pub has_core_chain_lock: bool,
    /// Whether the block itself is not here, because this node started later.
    #[prost(bool, tag = "7")]
    pub is_header: bool,
    /// The parts of the witnesses of the block's transactions, when it has any.
    #[prost(message, optional, tag = "8")]
    pub witnesses: Option<pb::PartSetHeader>,
    /// Whether this node ran the block without its witnesses.
    #[prost(bool, tag = "9")]
    pub omits_witnesses: bool,
}

/// Where the witnesses of the blocks begin that a node has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WitnessBases {
    /// The first height from which on they are all here.
    pub held: i64,
    /// The first height from which on this node checked them all.
    pub validated: i64,
}

/// The transactions of a block that is gone, and what they did. Tenderdash's index keeps them too.
#[derive(Clone, PartialEq, Message)]
pub struct KeptTransactions {
    /// The transactions.
    #[prost(bytes = "vec", repeated, tag = "1")]
    pub transactions: Vec<Vec<u8>>,
    /// What the application answered to the block.
    #[prost(message, optional, tag = "2")]
    pub response: Option<ResponseProcessProposal>,
}

/// The headers from before a node's start that it still has to fetch, for evidence that refers to
/// them.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct MissingHeaders {
    /// The oldest height whose header is here. The missing ones come before it.
    #[prost(int64, tag = "1")]
    pub(crate) oldest: i64,
    /// Older headers are not needed when they are also from before `since`.
    #[prost(int64, tag = "2")]
    pub(crate) from: i64,
    #[prost(message, optional, tag = "3")]
    pub(crate) since: Option<Timestamp>,
}

#[derive(Clone, PartialEq, Message)]
struct StoredPrevious {
    #[prost(bytes = "vec", tag = "1")]
    validators_hash: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    proposer: Vec<u8>,
    #[prost(int32, tag = "3")]
    round: i32,
}

/// The state between two heights as it is on disk.
#[derive(Clone, PartialEq, Message)]
struct StoredState {
    #[prost(string, tag = "1")]
    chain_id: String,
    #[prost(int64, tag = "2")]
    initial_height: i64,
    #[prost(int64, tag = "3")]
    last_height: i64,
    #[prost(message, optional, tag = "4")]
    last_block_id: Option<pb::BlockId>,
    #[prost(message, optional, tag = "5")]
    last_block_time: Option<Timestamp>,
    #[prost(uint32, tag = "6")]
    last_core_chain_locked_height: u32,
    /// The digests of the validator sets and the parameters, which many heights share.
    #[prost(bytes = "vec", tag = "7")]
    last_validators: Vec<u8>,
    #[prost(bytes = "vec", tag = "8")]
    validators: Vec<u8>,
    #[prost(bytes = "vec", tag = "9")]
    params: Vec<u8>,
    #[prost(bytes = "vec", tag = "10")]
    last_app_hash: Vec<u8>,
    #[prost(bytes = "vec", tag = "11")]
    last_results_hash: Vec<u8>,
    #[prost(message, optional, tag = "12")]
    previous: Option<StoredPrevious>,
    #[prost(uint64, tag = "13")]
    last_app_version: u64,
    #[prost(bool, tag = "14")]
    is_seed_due: bool,
}

/// The blocks, the commits that decided them and the state after them.
#[derive(Clone)]
pub struct Store {
    database: Arc<dyn Database>,
    /// How many of the latest blocks to keep the witnesses of, beyond what the chain asks for.
    /// Without it they all stay.
    witness_retention: Option<i64>,
    /// Whether nothing of a block stays when it goes.
    forgets_all: bool,
}

fn damaged(what: &str, reason: impl ToString) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the stored {what} is damaged: {}", reason.to_string()),
    )
}

pub(crate) fn key(kind: u8, height: i64) -> Vec<u8> {
    let mut key = vec![kind];
    key.extend((height as u64).to_be_bytes());
    key
}

/// The height in a key that [`key`] gave.
fn height_in(key: &[u8]) -> Option<i64> {
    let bytes = key.get(1..9)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes) as i64)
}

fn part_key(kind: u8, height: i64, index: u32) -> Vec<u8> {
    let mut key = key(kind, height);
    key.extend(index.to_be_bytes());
    key
}

const STATE: &[u8] = b"S";
/// The key of the last block meta.
pub(crate) const LAST: &[u8] = b"L";
/// The first height a node that started in the middle of the chain has a block of.
pub(crate) const FIRST: &[u8] = b"F";
const MISSING_HEADERS: &[u8] = b"O";
pub(crate) const META: u8 = b'm';
const PART: u8 = b'p';
/// The commit the next block holds, and the one this node saw itself.
const COMMIT: u8 = b'c';
const SEEN_COMMIT: u8 = b's';
/// The digests of the validator set and the parameters that hold for a height.
pub(crate) const VALIDATORS: u8 = b'v';
pub(crate) const PARAMS: u8 = b'k';
/// The digest of the parameters, only at the heights where others took over.
pub(crate) const PARAMS_CHANGE: u8 = b'K';
/// The most changes of the parameters to look at. Each takes an upgrade of the network.
const MAX_CHANGES: usize = 10_000;
/// A validator set or parameters, by their digest.
pub(crate) const SHARED: u8 = b'd';
/// The last height that a validator set decided before another one took over, by its digest.
const LAST_USE: u8 = b'u';
const WITNESS_PART: u8 = b'w';
/// The first height from which on all witnesses are here, or were all checked.
pub(crate) const WITNESSES_HELD: &[u8] = b"H";
const WITNESSES_VALIDATED: &[u8] = b"V";
pub(crate) const RESPONSE: u8 = b'r';
const KEPT: u8 = b't';
const HASH: u8 = b'h';
const BLOCK_SEED: u8 = b'b';
/// How many heights are deleted at a time.
const PRUNE_BATCH: usize = 500;

impl Store {
    /// A store in a database that holds nothing else, or only keys that start with `e`, `t` or
    /// `x`.
    pub fn new(database: Arc<dyn Database>) -> Self {
        Self {
            database,
            witness_retention: None,
            forgets_all: false,
        }
    }

    /// The same store, but with nothing left of the blocks that are pruned.
    pub fn forgetting_all(self) -> Self {
        Self {
            forgets_all: true,
            ..self
        }
    }

    /// Deletes old witnesses as blocks come, except for those the chain asks nodes to keep and
    /// those of the latest `retention` blocks.
    pub fn pruning_witnesses(self, retention: i64) -> Self {
        Self {
            witness_retention: Some(retention),
            ..self
        }
    }

    /// The database behind the store.
    pub fn database(&self) -> &Arc<dyn Database> {
        &self.database
    }

    fn message<M: Message + Default>(&self, key: &[u8], what: &str) -> io::Result<Option<M>> {
        self.database
            .get(key)?
            .map(|bytes| M::decode(bytes.as_slice()).map_err(|error| damaged(what, error)))
            .transpose()
    }

    /// The first and the last height with a block.
    pub fn range(&self) -> io::Result<Option<(i64, i64)>> {
        let height = |key: &[u8]| height_in(key).ok_or_else(|| damaged("block", "an odd key"));
        // Without it there are only headers.
        let Some(last) = self.database.get(LAST)? else {
            return Ok(None);
        };
        let from = self.database.get(FIRST)?;
        let from = from.unwrap_or_else(|| vec![META]);
        let first = self.database.scan(&from, &[META + 1], 1)?;
        let (first, _) = first
            .first()
            .ok_or_else(|| damaged("block", "no first height"))?;
        Ok(Some((height(first)?, height(&last)?)))
    }

    /// The first height with a header, which can come before the first block.
    pub fn oldest(&self) -> io::Result<Option<i64>> {
        let first = self.database.scan(&[META], &[META + 1], 1)?;
        Ok(first.first().and_then(|(key, _)| height_in(key)))
    }

    /// Stores a decided block with its witnesses, which are missing when this node runs it
    /// without them. It is on disk once something later is.
    pub fn save_block(
        &self,
        block: &Block,
        parts: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
    ) -> io::Result<()> {
        let omits = witnesses.is_none();
        self.database
            .write(block_batch(block, parts, commit, witnesses, omits)?, false)
    }

    /// Stores a decided block with what the application answered to it. It is on disk when this
    /// returns.
    pub fn save_answered_block(
        &self,
        block: &Block,
        parts: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
        response: &ResponseProcessProposal,
    ) -> io::Result<()> {
        let mut batch = block_batch(block, parts, commit, witnesses, witnesses.is_none())?;
        batch.push(response_entry(block.height(), response));
        self.database.write(batch, true)
    }

    /// Stores a header with its commit and its validators, without the block.
    pub fn save_light_block(&self, light: &LightBlock) -> io::Result<()> {
        let height = light.header.height;
        let meta = BlockMeta {
            block_id: Some(light.id.to_proto()),
            header: Some(light.header.clone()),
            round: light.commit.round,
            is_header: true,
            ..BlockMeta::default()
        };
        let mut batch = vec![
            Write::Put(key(META, height), meta.encode_to_vec()),
            Write::Put(hash_key(&light.id.hash), key(META, height)),
            commit_entry(COMMIT, height, &light.commit),
        ];
        let digest = self.share(&light.validators.to_proto(), &mut batch)?;
        // The newest header comes first.
        if self.database.get(&shared_key(LAST_USE, &digest))?.is_none() {
            batch.push(last_use_entry(&digest, height));
        }
        batch.push(Write::Put(key(VALIDATORS, height), digest));
        self.database.write(batch, false)
    }

    /// Adds something that many heights share to a batch, unless it is there already. Gives its
    /// digest.
    pub(crate) fn share(&self, message: &impl Message, batch: &mut Batch) -> io::Result<Vec<u8>> {
        self.share_encoded(message.encode_to_vec(), batch)
    }

    pub(crate) fn share_encoded(&self, bytes: Vec<u8>, batch: &mut Batch) -> io::Result<Vec<u8>> {
        let digest = Sha256::digest(&bytes).to_vec();
        let key = shared_key(SHARED, &digest);
        if self.database.get(&key)?.is_none() {
            batch.push(Write::Put(key, bytes));
        }
        Ok(digest)
    }

    fn shared<M: Message + Default>(&self, digest: &[u8], what: &str) -> io::Result<M> {
        self.message(&shared_key(SHARED, digest), what)?
            .ok_or_else(|| damaged(what, "it is not there"))
    }

    /// What holds for a height, by the digest that is stored for it.
    fn shared_at<M: Message + Default>(
        &self,
        kind: u8,
        height: i64,
        what: &str,
    ) -> io::Result<Option<M>> {
        self.database
            .get(&key(kind, height))?
            .map(|digest| self.shared(&digest, what))
            .transpose()
    }

    /// Stores the state after a height whose block this node does not have, with the height's
    /// commit and the older headers that are still to come. It is on disk when this returns.
    pub(crate) fn begin_at(
        &self,
        state: &ChainState,
        commit: &Commit,
        missing: &MissingHeaders,
    ) -> io::Result<()> {
        let next = state.next_height();
        // An earlier start may have left headers from further on.
        loop {
            let metas = self
                .database
                .scan(&key(META, next), &[META + 1], PRUNE_BATCH)?;
            let (Some((from, _)), Some((to, _))) = (metas.first(), metas.last()) else {
                break;
            };
            self.delete_metas(&metas, from, to)?;
        }
        let mut batch = self.state_batch(state)?;
        batch.push(commit_entry(SEEN_COMMIT, commit.height, commit));
        batch.push(Write::Put(FIRST.to_vec(), key(META, next)));
        batch.push(Write::Put(
            MISSING_HEADERS.to_vec(),
            missing.encode_to_vec(),
        ));
        self.database.write(batch, true)
    }

    /// Has the store begin with a block and the state after it. Whatever it had before goes. This is
    /// on disk when it returns.
    pub(crate) fn begin_with(
        &self,
        state: &ChainState,
        (block, parts, commit): (&Block, &PartSet, &Commit),
        witnesses: Option<&PartSet>,
    ) -> io::Result<()> {
        let mut batch = block_batch(block, parts, commit, witnesses, false)?;
        batch.extend(self.state_batch(state)?);
        batch.push(Write::Put(FIRST.to_vec(), key(META, block.height())));
        self.database.write(batch, true)?;
        self.prune(block.height())
    }

    /// The headers this node still has to fetch, if any.
    pub(crate) fn missing_headers(&self) -> io::Result<Option<MissingHeaders>> {
        self.message(MISSING_HEADERS, "list of missing headers")
    }

    /// Notes which headers are still missing. It is on disk after the headers from before.
    pub(crate) fn note_missing_headers(&self, missing: Option<&MissingHeaders>) -> io::Result<()> {
        let key = MISSING_HEADERS.to_vec();
        let write = match missing {
            Some(missing) => Write::Put(key, missing.encode_to_vec()),
            None => Write::Delete(key),
        };
        self.database.write(vec![write], false)
    }

    /// What is kept of a block next to its parts.
    pub fn meta(&self, height: i64) -> io::Result<Option<BlockMeta>> {
        self.message(&key(META, height), "block meta")
    }

    /// The height of the block with this hash.
    pub fn height_of(&self, hash: &[u8]) -> io::Result<Option<i64>> {
        let key = self.database.get(&hash_key(hash))?;
        Ok(key.and_then(|key| height_in(&key)))
    }

    /// One part of a block.
    pub fn part(&self, height: i64, index: u32) -> io::Result<Option<Arc<Part>>> {
        self.part_at(&part_key(PART, height, index))
    }

    /// One part of the witnesses of a block.
    pub fn witness_part(&self, height: i64, index: u32) -> io::Result<Option<Arc<Part>>> {
        self.part_at(&part_key(WITNESS_PART, height, index))
    }

    fn part_at(&self, key: &[u8]) -> io::Result<Option<Arc<Part>>> {
        self.message(key, "block part")?
            .map(|part| {
                Part::from_proto(part)
                    .map(Arc::new)
                    .map_err(|error| damaged("block part", error))
            })
            .transpose()
    }

    /// A block with its parts.
    pub fn block(&self, height: i64) -> io::Result<Option<(Arc<Block>, Arc<PartSet>)>> {
        let Some(meta) = self.meta(height)?.filter(|meta| !meta.is_header) else {
            return Ok(None);
        };
        let block_id = BlockId::from_proto(meta.block_id.as_ref())
            .map_err(|error| damaged("block ID", error))?;
        let mut parts = PartSet::from_header(block_id.part_set_header);
        for index in 0..parts.header().total {
            let part = self
                .part(height, index)?
                .ok_or_else(|| damaged("block", "a part is missing"))?;
            parts.add(part).map_err(|error| damaged("block", error))?;
        }
        // Before the first one with witnesses, blocks can hold bytes that only look like them.
        let block = match self.params(height)? {
            Some(params) => Block::from_parts(&parts, &params),
            None => Block::from_stored_parts(&parts),
        };
        let block = block.map_err(|error| damaged("block", error))?;
        Ok(Some((Arc::new(block), Arc::new(parts))))
    }

    /// The parts of the witnesses of a block, when they are here.
    pub fn witness_parts(&self, height: i64) -> io::Result<Option<PartSet>> {
        let header = self.meta(height)?.and_then(|meta| meta.witnesses);
        let Some(header) = header else {
            return Ok(None);
        };
        let mut parts = PartSet::from_header(PartSetHeader::from_proto(&header));
        for index in 0..parts.header().total {
            let Some(part) = self.witness_part(height, index)? else {
                return Ok(None);
            };
            parts
                .add(part)
                .map_err(|error| damaged("witnesses", error))?;
        }
        Ok(Some(parts))
    }

    /// The witnesses of a stored block, as far as they are here.
    pub fn witnesses(&self, block: &Block) -> io::Result<Witnesses> {
        if block.witnesses.is_none() {
            return Ok(Witnesses::None);
        }
        let height = block.height();
        let params = self.params(height)?;
        let (Some(parts), Some(params)) = (self.witness_parts(height)?, params) else {
            return Ok(Witnesses::Omitted);
        };
        block
            .read_witnesses(&parts, &params)
            .map(Witnesses::Held)
            .map_err(|error| damaged("witnesses", error))
    }

    /// Where the witnesses begin that this node has, if it has blocks.
    pub fn witness_bases(&self) -> io::Result<Option<WitnessBases>> {
        let Some((first, _)) = self.range()? else {
            return Ok(None);
        };
        let from = |key: &[u8]| -> io::Result<i64> {
            let from = self.database.get(key)?.and_then(|key| height_in(&key));
            Ok(from.unwrap_or(first).max(first))
        };
        Ok(Some(WitnessBases {
            held: from(WITNESSES_HELD)?,
            validated: from(WITNESSES_VALIDATED)?,
        }))
    }

    fn commit_at(&self, key: &[u8]) -> io::Result<Option<Commit>> {
        self.message::<pb::Commit>(key, "commit")?
            .map(|commit| Commit::from_proto(&commit).map_err(|error| damaged("commit", error)))
            .transpose()
    }

    /// The commit of a height that the next block holds.
    pub fn commit(&self, height: i64) -> io::Result<Option<Commit>> {
        self.commit_at(&key(COMMIT, height))
    }

    /// The commit of a height that this node decided it with.
    pub fn seen_commit(&self, height: i64) -> io::Result<Option<Commit>> {
        self.commit_at(&key(SEEN_COMMIT, height))
    }

    /// Stores the commit of a height whose block this node does not have.
    pub fn save_seen_commit(&self, commit: &Commit) -> io::Result<()> {
        let entry = commit_entry(SEEN_COMMIT, commit.height, commit);
        self.database.write(vec![entry], true)
    }

    /// Stores what the application answered to a decided block. It is on disk when this returns.
    pub fn save_response(&self, height: i64, response: &ResponseProcessProposal) -> io::Result<()> {
        self.database
            .write(vec![response_entry(height, response)], true)
    }

    /// What the application answered to a decided block.
    pub fn response(&self, height: i64) -> io::Result<Option<ResponseProcessProposal>> {
        self.message(&key(RESPONSE, height), "application response")
    }

    /// The validators that decide a height, as they are stored.
    pub fn stored_validators(&self, height: i64) -> io::Result<Option<pb::ValidatorSet>> {
        self.shared_at(VALIDATORS, height, "validator set")
    }

    /// The validators that decide a height, as far as their set is known.
    pub fn validators(
        &self,
        bls: &dyn SignatureScheme,
        height: i64,
    ) -> io::Result<Option<ValidatorSet>> {
        self.stored_validators(height)?
            .map(|set| {
                ValidatorSet::from_proto(bls, &set).map_err(|error| damaged("validator set", error))
            })
            .transpose()
    }

    /// The same without a check of the members' keys against the quorum's, which takes long for
    /// large quorums. They were checked before they were stored.
    pub(crate) fn own_validators(&self, height: i64) -> io::Result<Option<ValidatorSet>> {
        self.stored_validators(height)?
            .map(|set| {
                ValidatorSet::from_checked(&set).map_err(|error| damaged("validator set", error))
            })
            .transpose()
    }

    /// The parameters that hold for a height.
    pub fn params(&self, height: i64) -> io::Result<Option<ConsensusParams>> {
        self.shared_at::<pb::ConsensusParams>(PARAMS, height, "consensus parameters")?
            .map(|params| {
                ConsensusParams::from_stored(&params)
                    .map_err(|error| damaged("consensus parameters", error))
            })
            .transpose()
    }

    /// Stores the state after a height. It is on disk once something later is: the block and what
    /// the application answered to it, which are, lead to it again.
    pub fn save_state(&self, state: &ChainState) -> io::Result<()> {
        self.database.write(self.state_batch(state)?, false)
    }

    /// Stores the state before the first block. It is on disk when this returns.
    pub fn save_first_state(&self, state: &ChainState) -> io::Result<()> {
        self.database.write(self.state_batch(state)?, true)
    }

    fn state_batch(&self, state: &ChainState) -> io::Result<Batch> {
        let next = state.next_height();
        let mut batch = Batch::new();
        let last_validators = self.share(&state.last_validators.to_proto(), &mut batch)?;
        let validators = self.share(&state.validators.to_proto(), &mut batch)?;
        let params = self.share(&state.params.to_proto(), &mut batch)?;
        if last_validators != validators && state.last_height > 0 {
            batch.push(last_use_entry(&last_validators, state.last_height));
        }
        if self.database.get(&key(PARAMS, state.last_height))?.as_ref() != Some(&params) {
            batch.push(Write::Put(key(PARAMS_CHANGE, next), params.clone()));
        }
        let stored = StoredState {
            chain_id: state.chain_id.clone(),
            initial_height: state.initial_height,
            last_height: state.last_height,
            last_block_id: Some(state.last_block_id.to_proto()),
            last_block_time: Some(state.last_block_time),
            last_core_chain_locked_height: state.last_core_chain_locked_height,
            last_validators,
            validators: validators.clone(),
            params: params.clone(),
            last_app_hash: state.last_app_hash.clone(),
            last_results_hash: state.last_results_hash.clone(),
            previous: state.previous.as_ref().map(|previous| StoredPrevious {
                validators_hash: previous.validators_hash.to_vec(),
                proposer: previous.proposer.to_vec(),
                round: previous.round,
            }),
            last_app_version: state.last_app_version,
            is_seed_due: state.is_seed_due,
        };
        batch.extend([
            Write::Put(key(VALIDATORS, next), validators),
            Write::Put(key(PARAMS, next), params),
            Write::Put(STATE.to_vec(), stored.encode_to_vec()),
        ]);
        Ok(batch)
    }

    /// The state after the last height.
    pub fn state(&self, bls: &dyn SignatureScheme) -> io::Result<Option<ChainState>> {
        let Some(stored) = self.message::<StoredState>(STATE, "state")? else {
            return Ok(None);
        };
        let bad = |error| damaged("state", error);
        let validators = |digest: &[u8]| {
            ValidatorSet::from_proto(bls, &self.shared(digest, "validator set")?).map_err(bad)
        };
        let params: pb::ConsensusParams = self.shared(&stored.params, "consensus parameters")?;
        let hash = |hash: Vec<u8>| -> io::Result<[u8; 32]> {
            hash.try_into()
                .map_err(|_| damaged("state", "a hash is not 32 bytes"))
        };
        Ok(Some(ChainState {
            chain_id: stored.chain_id,
            initial_height: stored.initial_height,
            last_height: stored.last_height,
            last_block_id: BlockId::from_proto(stored.last_block_id.as_ref()).map_err(bad)?,
            last_block_time: stored.last_block_time.unwrap_or_default(),
            last_core_chain_locked_height: stored.last_core_chain_locked_height,
            last_validators: validators(&stored.last_validators)?,
            validators: validators(&stored.validators)?,
            params: ConsensusParams::from_stored(&params).map_err(bad)?,
            last_app_version: stored.last_app_version,
            last_app_hash: stored.last_app_hash,
            last_results_hash: stored.last_results_hash,
            previous: stored
                .previous
                .map(|previous| {
                    Ok::<_, io::Error>(PreviousBlock {
                        validators_hash: hash(previous.validators_hash)?,
                        proposer: hash(previous.proposer)?,
                        round: previous.round,
                    })
                })
                .transpose()?,
            is_seed_due: stored.is_seed_due,
        }))
    }

    /// Follows a decision: stores the new state, then forgets what the application does not need.
    /// Stores the seed of a block, and forgets those from before the last `window` heights.
    pub fn save_block_seed(&self, seed: &BlockSeed, window: i64) -> io::Result<()> {
        let first = (seed.height - window + 1).max(0);
        let batch = vec![
            Write::DeleteRange(key(BLOCK_SEED, 0), key(BLOCK_SEED, first)),
            Write::Put(
                key(BLOCK_SEED, seed.height),
                seed.to_proto().encode_to_vec(),
            ),
        ];
        self.database.write(batch, true)
    }

    /// The seed of one of the last blocks, when it is known.
    pub fn block_seed(&self, height: i64) -> io::Result<Option<BlockSeed>> {
        let what = "block seed";
        self.message::<pb::BlockSeed>(&key(BLOCK_SEED, height), what)?
            .map(|seed| BlockSeed::from_proto(&seed).map_err(|error| damaged(what, error)))
            .transpose()
    }

    pub(crate) fn follow(&self, decided: &Decided<'_>) -> io::Result<()> {
        self.save_state(decided.state)?;
        self.forget(decided.state.last_height, decided.retain_height)
    }

    /// Forgets the blocks the application does not need any more, and the witnesses that this
    /// node was told not to keep.
    pub(crate) fn forget(&self, height: i64, retain_height: i64) -> io::Result<()> {
        if retain_height <= 0 && self.witness_retention.is_none() {
            return Ok(());
        }
        if self.forgets_all {
            return self.prune(retain_height);
        }
        let window = self.witness_window(height)?;
        if retain_height > 0 {
            self.prune(retain_height.min(window))?;
        }
        if let Some(retention) = self.witness_retention {
            let own = match retention > 0 {
                true => height - retention + 1,
                false => window,
            };
            self.prune_witnesses(window.min(own))?;
        }
        Ok(())
    }

    /// The first height whose witnesses a node keeps when the last block is at `height`: those of
    /// as many blocks as the parameters asked for at any height since.
    pub fn witness_window(&self, height: i64) -> io::Result<i64> {
        let first = self.range()?.map_or(1, |(first, _)| first);
        let changes = self.database.scan_back(
            &[PARAMS_CHANGE],
            &key(PARAMS_CHANGE, height + 2),
            MAX_CHANGES,
        )?;
        if changes.len() == MAX_CHANGES {
            // Nobody can tell what the older ones asked for.
            return Ok(first);
        }
        let mut start = height + 1;
        let mut until = height + 1;
        for (change, digest) in &changes {
            let from = height_in(change).ok_or_else(|| damaged("parameters", "an odd key"))?;
            let params: pb::ConsensusParams = self.shared(digest, "consensus parameters")?;
            let retention = params.block.map_or(0, |block| block.witness_retention);
            if retention > height - until {
                start = start.min(height + 1 - retention);
            }
            until = from - 1;
        }
        Ok(start.max(first))
    }

    /// Deletes the witnesses of the blocks below a height, but not the blocks.
    pub fn prune_witnesses(&self, below: i64) -> io::Result<()> {
        let from = self.witness_bases()?.map_or(0, |bases| bases.held);
        if from >= below {
            return Ok(());
        }
        self.database.write(
            vec![
                Write::DeleteRange(key(WITNESS_PART, 0), key(WITNESS_PART, below)),
                Write::Put(WITNESSES_HELD.to_vec(), key(META, below)),
            ],
            false,
        )
    }

    /// Deletes the blocks below a height, and what belongs to them. The validators and parameters
    /// of a height go with its block.
    pub fn prune(&self, below: i64) -> io::Result<()> {
        if below <= 0 {
            return Ok(());
        }
        // The last block stays, and its commit with it.
        let last = self.range()?.map_or(0, |(_, last)| last);
        let below = below.min(last);
        loop {
            let metas = self
                .database
                .scan(&key(META, 0), &key(META, below), PRUNE_BATCH)?;
            let Some((last, _)) = metas.last() else {
                return Ok(());
            };
            for (_, meta) in &metas {
                self.keep_transactions(&decode_meta(meta)?)?;
            }
            self.delete_metas(&metas, &key(META, 0), last)?;
        }
    }

    /// Notes the transactions of a block that is about to go.
    fn keep_transactions(&self, meta: &BlockMeta) -> io::Result<()> {
        if self.forgets_all || meta.is_header || meta.transactions == 0 {
            return Ok(());
        }
        let height = meta.header.as_ref().map_or(0, |header| header.height);
        let Some((block, _)) = self.block(height)? else {
            return Ok(());
        };
        let kept = KeptTransactions {
            transactions: block.transactions.clone(),
            response: self.response(height)?,
        };
        let entry = Write::Put(key(KEPT, height), kept.encode_to_vec());
        self.database.write(vec![entry], false)
    }

    /// The transactions of a block that is gone, if it had some.
    pub fn kept_transactions(&self, height: i64) -> io::Result<Option<KeptTransactions>> {
        let kept = self.database.get(&key(KEPT, height))?;
        kept.map(|bytes| KeptTransactions::decode(bytes.as_slice()))
            .transpose()
            .map_err(|error| damaged("transactions", error))
    }

    /// Deletes the validator sets that no height after these ones needs.
    fn forget_validators(&self, from: &[u8], to: &[u8], batch: &mut Batch) -> io::Result<()> {
        let (Some(first), Some(last)) = (height_in(from), height_in(to)) else {
            return Ok(());
        };
        let current = self.message::<StoredState>(STATE, "state")?;
        let current = current.map(|state| [state.validators, state.last_validators]);
        let heights = self.database.scan(
            &key(VALIDATORS, first),
            &key(VALIDATORS, last + 1),
            PRUNE_BATCH,
        )?;
        let digests: BTreeSet<Vec<u8>> = heights.into_iter().map(|(_, digest)| digest).collect();
        for digest in digests {
            let is_current = current
                .as_ref()
                .is_some_and(|current| current.contains(&digest));
            let last_use = self.database.get(&shared_key(LAST_USE, &digest))?;
            let is_over = last_use.is_some_and(|key| height_in(&key) <= Some(last));
            if !is_current && is_over {
                batch.push(Write::Delete(shared_key(SHARED, &digest)));
                batch.push(Write::Delete(shared_key(LAST_USE, &digest)));
            }
        }
        Ok(())
    }

    /// Deletes blocks with what belongs to them, given their metas and the keys of the first and
    /// the last height.
    fn delete_metas(&self, metas: &[(Vec<u8>, Vec<u8>)], from: &[u8], to: &[u8]) -> io::Result<()> {
        let mut batch: Batch = Vec::new();
        for (_, meta) in metas {
            let hash = decode_meta(meta)?
                .block_id
                .map(|id| id.hash)
                .unwrap_or_default();
            batch.push(Write::Delete(hash_key(&hash)));
        }
        self.forget_validators(from, to, &mut batch)?;
        for kind in [
            META,
            PART,
            WITNESS_PART,
            COMMIT,
            SEEN_COMMIT,
            VALIDATORS,
            PARAMS,
            RESPONSE,
        ] {
            let of_kind = |key: &[u8]| {
                let mut of_kind = vec![kind];
                of_kind.extend(key.get(1..).unwrap_or_default());
                of_kind
            };
            // Past the last part of the last height.
            let mut end = of_kind(to);
            end.extend([0xff; 5]);
            batch.push(Write::DeleteRange(of_kind(from), end));
        }
        self.database.write(batch, false)
    }
}

fn decode_meta(bytes: &[u8]) -> io::Result<BlockMeta> {
    BlockMeta::decode(bytes).map_err(|error| damaged("block meta", error))
}

/// What to write for a block. `omits` says that this node ran it without witnesses, if it has some.
pub(crate) fn block_batch(
    block: &Block,
    parts: &PartSet,
    commit: &Commit,
    witnesses: Option<&PartSet>,
    omits: bool,
) -> io::Result<Batch> {
    let height = block.height();
    let is_without = block.witnesses.is_some() && omits;
    let meta = BlockMeta {
        block_id: Some(block.id.to_proto()),
        header: Some(block.header.clone()),
        size: parts.byte_size(),
        transactions: block.transactions.len() as i64,
        round: commit.round,
        has_core_chain_lock: block.core_chain_lock.is_some(),
        is_header: false,
        witnesses: block.witnesses.as_ref().map(PartSetHeader::to_proto),
        omits_witnesses: is_without,
    };
    let mut batch: Batch = vec![
        Write::Put(key(META, height), meta.encode_to_vec()),
        commit_entry(SEEN_COMMIT, height, commit),
        commit_entry(COMMIT, height - 1, &block.last_commit),
        Write::Put(hash_key(&block.id.hash), key(META, height)),
        Write::Put(LAST.to_vec(), key(META, height)),
    ];
    if is_without {
        for base in [WITNESSES_HELD, WITNESSES_VALIDATED] {
            batch.push(Write::Put(base.to_vec(), key(META, height + 1)));
        }
    }
    for (kind, parts) in [(PART, Some(parts)), (WITNESS_PART, witnesses)] {
        let Some(parts) = parts else { continue };
        for index in 0..parts.header().total {
            let part = parts
                .get(index as usize)
                .ok_or_else(|| damaged("block", "a part is missing"))?;
            batch.push(Write::Put(
                part_key(kind, height, index),
                part.to_proto().encode_to_vec(),
            ));
        }
    }
    Ok(batch)
}

fn commit_entry(kind: u8, height: i64, commit: &Commit) -> Write {
    Write::Put(key(kind, height), commit.to_proto().encode_to_vec())
}

fn response_entry(height: i64, response: &ResponseProcessProposal) -> Write {
    // Tenderdash keeps the events of the transactions, but not those of the block itself.
    let kept = ResponseProcessProposal {
        events: Vec::new(),
        ..response.clone()
    };
    Write::Put(key(RESPONSE, height), kept.encode_to_vec())
}

pub(crate) fn shared_key(kind: u8, digest: &[u8]) -> Vec<u8> {
    [&[kind], digest].concat()
}

pub(crate) fn last_use_entry(digest: &[u8], height: i64) -> Write {
    Write::Put(shared_key(LAST_USE, digest), key(META, height))
}

fn hash_key(hash: &[u8]) -> Vec<u8> {
    shared_key(HASH, hash)
}
