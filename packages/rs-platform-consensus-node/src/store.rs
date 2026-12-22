use std::io;
use std::sync::Arc;

use platform_consensus::machine::Decided;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::types as pb;
use platform_consensus::{
    Block, BlockId, ChainState, Commit, ConsensusParams, LightBlock, Part, PartSet, PreviousBlock,
    SignatureScheme, ValidatorSet,
};
use prost::Message;
use prost_types::Timestamp;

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
    #[prost(message, optional, tag = "7")]
    last_validators: Option<pb::ValidatorSet>,
    #[prost(message, optional, tag = "8")]
    validators: Option<pb::ValidatorSet>,
    #[prost(message, optional, tag = "9")]
    params: Option<pb::ConsensusParams>,
    #[prost(bytes = "vec", tag = "10")]
    last_app_hash: Vec<u8>,
    #[prost(bytes = "vec", tag = "11")]
    last_results_hash: Vec<u8>,
    #[prost(message, optional, tag = "12")]
    previous: Option<StoredPrevious>,
}

/// The blocks, the commits that decided them and the state after them.
#[derive(Clone)]
pub struct Store {
    database: Arc<dyn Database>,
}

fn damaged(what: &str, reason: impl ToString) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the stored {what} is damaged: {}", reason.to_string()),
    )
}

fn key(kind: u8, height: i64) -> Vec<u8> {
    let mut key = vec![kind];
    key.extend((height as u64).to_be_bytes());
    key
}

fn part_key(height: i64, index: u32) -> Vec<u8> {
    let mut key = key(PART, height);
    key.extend(index.to_be_bytes());
    key
}

const STATE: &[u8] = b"S";
/// The key of the last block meta.
const LAST: &[u8] = b"L";
/// The first height a node that started in the middle of the chain has a block of.
const FIRST: &[u8] = b"F";
const META: u8 = b'm';
const PART: u8 = b'p';
/// The commit the next block holds, and the one this node saw itself.
const COMMIT: u8 = b'c';
const SEEN_COMMIT: u8 = b's';
const VALIDATORS: u8 = b'v';
const PARAMS: u8 = b'k';
const RESPONSE: u8 = b'r';
const HASH: u8 = b'h';
/// How many heights are deleted at a time.
const PRUNE_BATCH: usize = 500;

impl Store {
    /// A store in a database that holds nothing else, or only keys that start with `e`, `t` or
    /// `x`.
    pub fn new(database: Arc<dyn Database>) -> Self {
        Self { database }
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
        let height = |key: &[u8]| -> io::Result<i64> {
            let bytes = key.get(1..9).and_then(|bytes| bytes.try_into().ok());
            let bytes = bytes.ok_or_else(|| damaged("block", "an odd key"))?;
            Ok(u64::from_be_bytes(bytes) as i64)
        };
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
        let bytes = first.first().and_then(|(key, _)| key.get(1..9));
        let bytes = bytes.and_then(|bytes| bytes.try_into().ok());
        Ok(bytes.map(|bytes| u64::from_be_bytes(bytes) as i64))
    }

    /// Stores a decided block. It is on disk when this returns.
    pub fn save_block(&self, block: &Block, parts: &PartSet, commit: &Commit) -> io::Result<()> {
        let height = block.height();
        let meta = BlockMeta {
            block_id: Some(block.id.to_proto()),
            header: Some(block.header.clone()),
            size: parts.byte_size(),
            transactions: block.transactions.len() as i64,
            round: commit.round,
            has_core_chain_lock: block.core_chain_lock.is_some(),
            is_header: false,
        };
        let mut batch: Batch = vec![
            Write::Put(key(META, height), meta.encode_to_vec()),
            Write::Put(key(SEEN_COMMIT, height), commit.to_proto().encode_to_vec()),
            Write::Put(
                key(COMMIT, height - 1),
                block.last_commit.to_proto().encode_to_vec(),
            ),
            Write::Put(hash_key(&block.id.hash), key(META, height)),
            Write::Put(LAST.to_vec(), key(META, height)),
        ];
        for index in 0..parts.count() {
            let part = parts
                .get(index as usize)
                .ok_or_else(|| damaged("block", "a part is missing"))?;
            batch.push(Write::Put(
                part_key(height, index),
                part.to_proto().encode_to_vec(),
            ));
        }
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
        let batch = vec![
            Write::Put(key(META, height), meta.encode_to_vec()),
            Write::Put(hash_key(&light.id.hash), key(META, height)),
            Write::Put(key(COMMIT, height), light.commit.to_proto().encode_to_vec()),
            Write::Put(
                key(VALIDATORS, height),
                light.validators.to_proto().encode_to_vec(),
            ),
        ];
        self.database.write(batch, false)
    }

    /// Stores the state after a height whose block this node does not have, with the height's
    /// commit. It is on disk when this returns.
    pub fn begin_at(&self, state: &ChainState, commit: &Commit) -> io::Result<()> {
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
        let mut batch = state_batch(state);
        batch.push(Write::Put(
            key(SEEN_COMMIT, commit.height),
            commit.to_proto().encode_to_vec(),
        ));
        batch.push(Write::Put(FIRST.to_vec(), key(META, next)));
        self.database.write(batch, true)
    }

    /// What is kept of a block next to its parts.
    pub fn meta(&self, height: i64) -> io::Result<Option<BlockMeta>> {
        self.message(&key(META, height), "block meta")
    }

    /// The height of the block with this hash.
    pub fn height_of(&self, hash: &[u8]) -> io::Result<Option<i64>> {
        let Some(key) = self.database.get(&hash_key(hash))? else {
            return Ok(None);
        };
        let bytes = key.get(1..9).and_then(|bytes| bytes.try_into().ok());
        Ok(bytes.map(|bytes| u64::from_be_bytes(bytes) as i64))
    }

    /// One part of a block.
    pub fn part(&self, height: i64, index: u32) -> io::Result<Option<Arc<Part>>> {
        self.message(&part_key(height, index), "block part")?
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
        let block = Block::from_parts(&parts).map_err(|error| damaged("block", error))?;
        Ok(Some((Arc::new(block), Arc::new(parts))))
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
        let entry = Write::Put(
            key(SEEN_COMMIT, commit.height),
            commit.to_proto().encode_to_vec(),
        );
        self.database.write(vec![entry], true)
    }

    /// Stores what the application answered to a decided block. It is on disk when this returns.
    pub fn save_response(&self, height: i64, response: &ResponseProcessProposal) -> io::Result<()> {
        let entry = Write::Put(key(RESPONSE, height), response.encode_to_vec());
        self.database.write(vec![entry], true)
    }

    /// What the application answered to a decided block.
    pub fn response(&self, height: i64) -> io::Result<Option<ResponseProcessProposal>> {
        self.message(&key(RESPONSE, height), "application response")
    }

    /// The validators that decide a height, as they are stored.
    pub(crate) fn stored_validators(&self, height: i64) -> io::Result<Option<pb::ValidatorSet>> {
        self.message(&key(VALIDATORS, height), "validator set")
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

    /// The parameters that hold for a height.
    pub fn params(&self, height: i64) -> io::Result<Option<ConsensusParams>> {
        self.message::<pb::ConsensusParams>(&key(PARAMS, height), "consensus parameters")?
            .map(|params| {
                ConsensusParams::from_proto(&params)
                    .map_err(|error| damaged("consensus parameters", error))
            })
            .transpose()
    }

    /// Stores the state after a height. It is on disk when this returns.
    pub fn save_state(&self, state: &ChainState) -> io::Result<()> {
        self.database.write(state_batch(state), true)
    }

    /// The state after the last height.
    pub fn state(&self, bls: &dyn SignatureScheme) -> io::Result<Option<ChainState>> {
        let Some(stored) = self.message::<StoredState>(STATE, "state")? else {
            return Ok(None);
        };
        let bad = |error| damaged("state", error);
        let validators = |set: Option<pb::ValidatorSet>| {
            ValidatorSet::from_proto(bls, &set.unwrap_or_default()).map_err(bad)
        };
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
            last_validators: validators(stored.last_validators)?,
            validators: validators(stored.validators)?,
            params: ConsensusParams::from_proto(&stored.params.unwrap_or_default()).map_err(bad)?,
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
        }))
    }

    /// Follows a decision: stores the new state, then forgets what the application does not need.
    pub(crate) fn follow(&self, decided: &Decided<'_>) -> io::Result<()> {
        self.save_state(decided.state)?;
        if decided.retain_height > 0 {
            self.prune(decided.retain_height)?;
        }
        Ok(())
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
            self.delete_metas(&metas, &key(META, 0), last)?;
        }
    }

    /// Deletes blocks with what belongs to them, given their metas and the keys of the first and
    /// the last height.
    fn delete_metas(&self, metas: &[(Vec<u8>, Vec<u8>)], from: &[u8], to: &[u8]) -> io::Result<()> {
        let mut batch: Batch = Vec::new();
        for (_, meta) in metas {
            let meta =
                BlockMeta::decode(meta.as_slice()).map_err(|error| damaged("block meta", error))?;
            let hash = meta.block_id.map(|id| id.hash).unwrap_or_default();
            batch.push(Write::Delete(hash_key(&hash)));
        }
        for kind in [
            META,
            PART,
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

fn state_batch(state: &ChainState) -> Batch {
    let next = state.next_height();
    let validators = state.validators.to_proto();
    let params = state.params.to_proto();
    let stored = StoredState {
        chain_id: state.chain_id.clone(),
        initial_height: state.initial_height,
        last_height: state.last_height,
        last_block_id: Some(state.last_block_id.to_proto()),
        last_block_time: Some(state.last_block_time),
        last_core_chain_locked_height: state.last_core_chain_locked_height,
        last_validators: Some(state.last_validators.to_proto()),
        validators: Some(validators.clone()),
        params: Some(params.clone()),
        last_app_hash: state.last_app_hash.clone(),
        last_results_hash: state.last_results_hash.clone(),
        previous: state.previous.as_ref().map(|previous| StoredPrevious {
            validators_hash: previous.validators_hash.to_vec(),
            proposer: previous.proposer.to_vec(),
            round: previous.round,
        }),
    };
    vec![
        Write::Put(key(VALIDATORS, next), validators.encode_to_vec()),
        Write::Put(key(PARAMS, next), params.encode_to_vec()),
        Write::Put(STATE.to_vec(), stored.encode_to_vec()),
    ]
}

fn hash_key(hash: &[u8]) -> Vec<u8> {
    let mut key = vec![HASH];
    key.extend(hash);
    key
}
