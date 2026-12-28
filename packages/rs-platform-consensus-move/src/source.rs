//! Reads what Tenderdash stores.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::state::{State, ValidatorsInfo};
use platform_consensus::proto::types as pb;
use platform_consensus::{
    digest, Block, BlockId, Bls, ChainState, Commit, ConsensusParams, LightBlock, Part, PartSet,
    PartSetHeader, PreviousBlock, ValidatorSet,
};
use platform_consensus_node::{BlockMeta, CommittedEvidence};
use prost::Message;

use crate::error::{at, check, MoveError};
use crate::keys::{self, height_in, key, read_text_key};
use crate::level::{is_there, Entries, Level, Lock, Lookup};

pub(crate) const BLOCKS: &str = "blockstore.db";
pub(crate) const STATES: &str = "state.db";
pub(crate) const EVIDENCE: &str = "evidence.db";
/// Tenderdash stores a whole validator set at least this often.
pub(crate) const CHECKPOINT: i64 = 100_000;
/// How Tenderdash 3 ran a block with witnesses.
pub(crate) const WITNESSES_VALIDATED: u8 = 1;
pub(crate) const WITNESSES_OMITTED: u8 = 2;

/// The locks of Tenderdash's databases, which it cannot run without.
pub(crate) struct Locks(#[allow(dead_code)] Vec<Lock>);

impl Locks {
    pub(crate) fn take(data: &Path) -> Result<Self, MoveError> {
        let places = [BLOCKS, STATES, EVIDENCE].map(|name| data.join(name));
        let locks = places
            .iter()
            .filter(|place| is_there(place))
            .map(|place| Lock::take(place));
        Ok(Self(locks.collect::<Result<_, _>>()?))
    }
}

/// Whether Tenderdash stored something here.
pub(crate) fn has_data(data: &Path) -> bool {
    is_there(&data.join(BLOCKS)) || is_there(&data.join(STATES))
}

pub(crate) fn decode<M: Message + Default>(
    height: i64,
    what: &str,
    bytes: &[u8],
) -> Result<M, MoveError> {
    M::decode(bytes).map_err(|error| at(height)(format!("the {what} does not decode: {error}")))
}

/// Tenderdash's databases, open for reading. Tenderdash's own files stay as they are.
pub(crate) struct Tenderdash {
    pub(crate) blocks: Level,
    pub(crate) states: Level,
    pub(crate) evidence: Option<Level>,
    scratch: PathBuf,
}

impl Drop for Tenderdash {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// A block with what Tenderdash keeps of it.
pub(crate) struct Kept {
    pub(crate) block: Block,
    pub(crate) parts: PartSet,
    /// The commit this node decided it with.
    pub(crate) commit: Commit,
    pub(crate) witnesses: Option<PartSet>,
    /// Whether Tenderdash ran the block without its witnesses.
    pub(crate) omits_witnesses: bool,
    pub(crate) validators: Arc<ValidatorSet>,
    /// The parameters, encoded.
    pub(crate) params: Arc<Vec<u8>>,
    /// The application's answer, encoded.
    pub(crate) response: Option<Vec<u8>>,
}

/// Tenderdash's `ConsensusParamsInfo` with the parameters as they are encoded. Tenderdash 2 has
/// more in them than Tenderdash 3 reads.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct ParamsInfo {
    #[prost(bytes = "vec", tag = "1")]
    pub(crate) params: Vec<u8>,
    #[prost(int64, tag = "2")]
    pub(crate) last_height_changed: i64,
}

/// Tenderdash's `ABCIResponses` with the answer as it is encoded.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct Responses {
    #[prost(bytes = "vec", tag = "1")]
    pub(crate) process_proposal: Vec<u8>,
}

/// Parameters as they are encoded, and as they were read.
type Params = (Arc<Vec<u8>>, Arc<ConsensusParams>);

impl Tenderdash {
    /// Opens the databases in `data`. `scratch` is a directory for what is written on top of them.
    pub(crate) fn open(data: &Path, scratch: &Path) -> Result<Self, MoveError> {
        for name in [BLOCKS, STATES] {
            if !is_there(&data.join(name)) {
                let place = data.display();
                return Err(MoveError::refused(format!("there is no {name} in {place}")));
            }
        }
        let open = |name: &str| Level::open(&data.join(name), &scratch.join(name));
        let evidence = is_there(&data.join(EVIDENCE)).then(|| open(EVIDENCE));
        Ok(Self {
            blocks: open(BLOCKS)?,
            states: open(STATES)?,
            evidence: evidence.transpose()?,
            scratch: scratch.to_path_buf(),
        })
    }

    pub(crate) fn meta(&mut self, height: i64) -> Result<Option<BlockMeta>, MoveError> {
        let bytes = self.blocks.get(&key(&[keys::BLOCK_META, height]))?;
        bytes.map(|bytes| read_meta(height, &bytes)).transpose()
    }

    /// The first height with a header, the first one with a block and the last one.
    pub(crate) fn range(&mut self) -> Result<Option<(i64, i64, i64)>, MoveError> {
        let Some(oldest) = self.blocks.first(keys::BLOCK_META)? else {
            return Ok(None);
        };
        // The heights have no gaps, and the headers without a block come first.
        let last = self.search(oldest, |meta| meta.is_none())? - 1;
        let first = self.search(oldest, |meta| {
            meta.as_ref().is_none_or(|meta| !meta.is_header)
        })?;
        if first > last {
            return Err(MoveError::refused(
                "Tenderdash has headers here and no block",
            ));
        }
        Ok(Some((oldest, first, last)))
    }

    /// The first height from one on where something holds, which then holds for all after it.
    fn search(
        &mut self,
        from: i64,
        holds: impl Fn(&Option<BlockMeta>) -> bool,
    ) -> Result<i64, MoveError> {
        let mut step = 1;
        let mut low = from;
        while !holds(&self.meta(low + step - 1)?) {
            low += step;
            step *= 2;
        }
        let mut high = low + step - 1;
        while low < high {
            let middle = low + (high - low) / 2;
            match holds(&self.meta(middle)?) {
                true => high = middle,
                false => low = middle + 1,
            }
        }
        Ok(low)
    }

    pub(crate) fn stored_state(&mut self) -> Result<Option<State>, MoveError> {
        let bytes = self.states.get(&key(&[keys::STATE]))?;
        bytes.map(|bytes| decode(0, "state", &bytes)).transpose()
    }

    /// The state after the last block, as the engine has it.
    pub(crate) fn state(&mut self) -> Result<Option<ChainState>, MoveError> {
        let Some(stored) = self.stored_state()? else {
            return Ok(None);
        };
        let height = stored.last_block_height;
        let damaged = at(height);
        let read = |set: Option<&pb::ValidatorSet>| {
            let set = set.ok_or_else(|| damaged("the state has no validators"))?;
            ValidatorSet::from_proto(&Bls, set).map_err(at(height))
        };
        // Before the application named them there are none.
        if stored
            .validators
            .as_ref()
            .is_none_or(|set| set.validators.is_empty())
        {
            return Ok(None);
        }
        let validators = read(stored.validators.as_ref())?;
        let params = stored.consensus_params.unwrap_or_default();
        let meta = match height {
            0 => None,
            _ => Some(
                self.meta(height)?
                    .ok_or_else(|| at(height)("Tenderdash's state is ahead of its blocks"))?,
            ),
        };
        let header = meta.as_ref().and_then(|meta| meta.header.as_ref());
        let last_validators = match height {
            0 => validators.clone(),
            _ => read(stored.last_validators.as_ref())?,
        };
        let state = ChainState {
            chain_id: stored.chain_id,
            initial_height: stored.initial_height,
            last_height: height,
            last_block_id: BlockId::from_proto(stored.last_block_id.as_ref())
                .map_err(at(height))?,
            last_block_time: stored.last_block_time.unwrap_or_default(),
            last_core_chain_locked_height: stored.last_core_chain_locked_block_height,
            previous: match (&meta, header) {
                (Some(meta), Some(header)) => Some(PreviousBlock {
                    validators_hash: last_validators.hash(),
                    proposer: header
                        .proposer_pro_tx_hash
                        .as_slice()
                        .try_into()
                        .map_err(|_| at(height)("the proposer's proTxHash is not 32 bytes"))?,
                    round: meta.round,
                }),
                _ => None,
            },
            last_app_version: header
                .and_then(|header| header.version)
                .map_or(0, |version| version.app),
            last_validators,
            validators,
            params: ConsensusParams::from_stored(&params).map_err(at(height))?,
            last_app_hash: stored.app_hash,
            is_seed_due: stored.last_block_seed_required,
            last_results_hash: stored.last_results_hash,
        };
        if let Some(header) = header {
            check_state(&state, header, &meta)?;
        }
        Ok(Some(state))
    }

    /// The heights from `first` to `last`, whose blocks are all there.
    pub(crate) fn blocks(&mut self, first: i64, last: i64) -> Result<Blocks, MoveError> {
        let previous = match self.meta(first - 1)? {
            Some(meta) => Some(named_next(first - 1, &meta)?),
            None => None,
        };
        let last_commit = self.blocks.get(&key(&[keys::SEEN_COMMIT]))?;
        let last_commit = last_commit
            .map(|bytes| Commit::decode(&bytes).map_err(at(last)))
            .transpose()?;
        let mut lookup = |kind| {
            let entries = self.blocks.entries(kind, first)?;
            Lookup::new(entries)
        };
        let (metas, commits, seen) = (
            lookup(keys::BLOCK_META)?,
            lookup(keys::COMMIT)?,
            lookup(keys::SEEN_COMMIT_AT)?,
        );
        Ok(Blocks {
            next: first,
            last,
            metas,
            parts: self.blocks.entries(keys::BLOCK_PART, first)?,
            witness_parts: Lookup::new(self.blocks.entries(keys::WITNESS_PART, first)?)?,
            witness_status: Lookup::new(self.blocks.entries(keys::WITNESS_STATUS, first)?)?,
            commits,
            seen,
            last_commit,
            responses: Lookup::new(self.states.entries(keys::RESPONSE, first)?)?,
            sets: Sets::new(self, first)?,
            previous,
        })
    }

    /// The headers from before the first block, the newest first.
    pub(crate) fn header(&mut self, height: i64) -> Result<LightBlock, MoveError> {
        let damaged = at(height);
        let meta = self
            .meta(height)?
            .ok_or_else(|| damaged("the header is missing"))?;
        let header = meta.header.ok_or_else(|| damaged("no header"))?;
        let id = BlockId::from_proto(meta.block_id.as_ref()).map_err(at(height))?;
        let hash = digest::header_hash(&header).map_err(at(height))?;
        check(height, id.hash == hash, "the header has another hash")?;
        let commit = self
            .blocks
            .get(&key(&[keys::COMMIT, height]))?
            .ok_or_else(|| damaged("the header has no commit"))?;
        let commit = Commit::decode(&commit).map_err(at(height))?;
        check(
            height,
            commit.block_id == id,
            "the commit is for another block",
        )?;
        let (validators, _) = Sets::at(self, height)?;
        check(
            height,
            header.validators_hash == validators.hash(),
            "the validators are not those of the header",
        )?;
        Ok(LightBlock {
            header,
            id,
            commit,
            validators,
        })
    }

    /// The evidence in blocks.
    pub(crate) fn committed_evidence(&mut self) -> Result<Vec<CommittedEvidence>, MoveError> {
        let Some(evidence) = &mut self.evidence else {
            return Ok(Vec::new());
        };
        let entries = evidence.entries(keys::COMMITTED_EVIDENCE, 0)?;
        let read = entries.map(|entry| {
            let (key, note) = entry?;
            let (height, hash) = read_text_key(&key)
                .ok_or_else(|| MoveError::refused("evidence with an odd key"))?;
            Ok(CommittedEvidence { height, hash, note })
        });
        read.collect()
    }

    /// The evidence that waits for a block.
    pub(crate) fn pending_evidence(&mut self) -> Result<Vec<pb::DuplicateVoteEvidence>, MoveError> {
        let Some(evidence) = &mut self.evidence else {
            return Ok(Vec::new());
        };
        let mut pending = Vec::new();
        for entry in evidence.entries(keys::PENDING_EVIDENCE, 0)? {
            let (key, bytes) = entry?;
            let height = height_in(&key).unwrap_or_default();
            let piece: pb::Evidence = decode(height, "evidence", &bytes)?;
            if let Some(pb::evidence::Sum::DuplicateVoteEvidence(piece)) = piece.sum {
                pending.push(piece);
            }
        }
        Ok(pending)
    }
}

/// Reads what Tenderdash stores for a block. The engine marks headers without a block in another
/// way.
pub(crate) fn read_meta(height: i64, bytes: &[u8]) -> Result<BlockMeta, MoveError> {
    let meta: pb::BlockMeta = decode(height, "block meta", bytes)?;
    let is_header = meta.block_size < 0;
    Ok(BlockMeta {
        block_id: meta.block_id,
        header: meta.header,
        size: meta.block_size,
        transactions: meta.num_txs,
        round: meta.round,
        has_core_chain_lock: meta.has_core_chain_lock,
        is_header,
        witnesses: None,
        omits_witnesses: false,
    })
}

/// Checks the state against the header of the last block.
fn check_state(
    state: &ChainState,
    header: &pb::Header,
    meta: &Option<BlockMeta>,
) -> Result<(), MoveError> {
    let id = meta.as_ref().and_then(|meta| meta.block_id.as_ref());
    let height = state.last_height;
    let id = BlockId::from_proto(id).map_err(at(height))?;
    for (holds, what) in [
        (id == state.last_block_id, "block"),
        (header.app_hash == state.last_app_hash, "application hash"),
        (header.results_hash == state.last_results_hash, "results"),
        (
            header.next_validators_hash == state.validators.hash(),
            "validators",
        ),
        (
            header.next_consensus_hash == state.params.hash(),
            "parameters",
        ),
        (
            header.validators_hash == state.last_validators.hash(),
            "last validators",
        ),
    ] {
        check(
            height,
            holds,
            &format!("the state does not fit the last header: {what}"),
        )?;
    }
    Ok(())
}

/// The validators and parameters of heights in a row. Tenderdash stores them where they change,
/// and names that height at the others.
struct Sets {
    validators: Lookup,
    params: Lookup,
    current: Option<(Arc<ValidatorSet>, i64)>,
    current_params: Option<(Params, i64)>,
}

impl Sets {
    fn new(source: &mut Tenderdash, first: i64) -> Result<Self, MoveError> {
        let info: Option<(ValidatorsInfo, ParamsInfo)> = source
            .states
            .get(&key(&[keys::VALIDATORS, first]))?
            .zip(source.states.get(&key(&[keys::PARAMS, first]))?)
            .map(|(validators, params)| {
                let validators = decode(first, "validators", &validators)?;
                Ok::<_, MoveError>((validators, decode(first, "parameters", &params)?))
            })
            .transpose()?;
        // What holds for the first height can be stored before it.
        let (current, current_params) = match info {
            Some((validators, params)) => {
                let (set, held) = Self::at(source, first)?;
                (
                    Some((Arc::new(set), validators.last_height_changed)),
                    held.map(|held| (held, params.last_height_changed)),
                )
            }
            None => (None, None),
        };
        Ok(Self {
            validators: Lookup::new(source.states.entries(keys::VALIDATORS, first)?)?,
            params: Lookup::new(source.states.entries(keys::PARAMS, first)?)?,
            current,
            current_params,
        })
    }

    /// The validators and the parameters of one height. The parameters can be missing.
    fn at(
        source: &mut Tenderdash,
        height: i64,
    ) -> Result<(ValidatorSet, Option<Params>), MoveError> {
        let damaged = at(height);
        let mut info = |at: i64| -> Result<ValidatorsInfo, MoveError> {
            let bytes = source.states.get(&key(&[keys::VALIDATORS, at]))?;
            let bytes = bytes.ok_or_else(|| damaged("the validators are missing"))?;
            decode(height, "validators", &bytes)
        };
        let found = info(height)?;
        let set = match found.validator_set {
            Some(set) => set,
            None => {
                let checkpoint = height - height % CHECKPOINT;
                info(found.last_height_changed.max(checkpoint))?
                    .validator_set
                    .ok_or_else(|| damaged("the validators are missing"))?
            }
        };
        let set = ValidatorSet::from_proto(&Bls, &set).map_err(at_height(height))?;
        let mut info = |at: i64| -> Result<Option<ParamsInfo>, MoveError> {
            let bytes = source.states.get(&key(&[keys::PARAMS, at]))?;
            bytes
                .map(|bytes| decode(height, "parameters", &bytes))
                .transpose()
        };
        let mut params = info(height)?;
        if let Some(changed) = params.as_ref().filter(|info| !has_params(info)) {
            params = info(changed.last_height_changed)?;
        }
        let params = params
            .filter(has_params)
            .map(|info| read_params(height, info.params));
        Ok((set, params.transpose()?))
    }

    /// The validators and the parameters of the next height.
    fn next(&mut self, height: i64) -> Result<(Arc<ValidatorSet>, Params), MoveError> {
        let damaged = at(height);
        let bytes = self.validators.get(&key(&[keys::VALIDATORS, height]))?;
        let bytes = bytes.ok_or_else(|| damaged("the validators are missing"))?;
        let info: ValidatorsInfo = decode(height, "validators", &bytes)?;
        match (&self.current, &info.validator_set) {
            (Some((_, since)), _) if *since == info.last_height_changed => {}
            (_, Some(set)) => {
                let set = ValidatorSet::from_proto(&Bls, set).map_err(at(height))?;
                self.current = Some((Arc::new(set), info.last_height_changed));
            }
            _ => {
                return Err(damaged(
                    "the validators changed, and the new ones are missing",
                ))
            }
        }
        let bytes = self.params.get(&key(&[keys::PARAMS, height]))?;
        let bytes = bytes.ok_or_else(|| damaged("the parameters are missing"))?;
        let info: ParamsInfo = decode(height, "parameters", &bytes)?;
        match &self.current_params {
            Some((_, since)) if *since == info.last_height_changed => {}
            _ if has_params(&info) => {
                let params = read_params(height, info.params)?;
                self.current_params = Some((params, info.last_height_changed));
            }
            _ => {
                return Err(damaged(
                    "the parameters changed, and the new ones are missing",
                ))
            }
        }
        let (Some((validators, _)), Some((params, _))) = (&self.current, &self.current_params)
        else {
            return Err(damaged("the validators or parameters are missing"));
        };
        Ok((validators.clone(), params.clone()))
    }
}

fn at_height<E: ToString>(height: i64) -> impl Fn(E) -> MoveError {
    move |error| at(height)(error.to_string())
}

fn has_params(info: &ParamsInfo) -> bool {
    !info.params.is_empty()
}

fn read_params(height: i64, encoded: Vec<u8>) -> Result<Params, MoveError> {
    let params = decode(height, "parameters", &encoded)?;
    let params = ConsensusParams::from_stored(&params).map_err(at(height))?;
    Ok((Arc::new(encoded), Arc::new(params)))
}

/// The blocks of heights in a row, each checked against what the chain says about it.
pub(crate) struct Blocks {
    next: i64,
    last: i64,
    metas: Lookup,
    parts: Entries,
    witness_parts: Lookup,
    witness_status: Lookup,
    commits: Lookup,
    seen: Lookup,
    last_commit: Option<Commit>,
    responses: Lookup,
    sets: Sets,
    /// The last block's ID, and the hashes its header has for the next height.
    previous: Option<Named>,
}

/// What a header says about the next block: the ID it has to name, and the hashes of its validators
/// and parameters.
type Named = (BlockId, Vec<u8>, Vec<u8>);

fn named_next(height: i64, meta: &BlockMeta) -> Result<Named, MoveError> {
    let header = meta.header.as_ref();
    let header = header.ok_or_else(|| at(height)("no header"))?;
    Ok((
        BlockId::from_proto(meta.block_id.as_ref()).map_err(at(height))?,
        header.next_validators_hash.clone(),
        header.next_consensus_hash.clone(),
    ))
}

impl Blocks {
    /// The next block, or none after the last one.
    pub(crate) fn next(&mut self) -> Result<Option<Kept>, MoveError> {
        let height = self.next;
        if height > self.last {
            return Ok(None);
        }
        self.next += 1;
        self.read(height).map(Some)
    }

    fn read(&mut self, height: i64) -> Result<Kept, MoveError> {
        let damaged = at(height);
        let meta = self.metas.get(&key(&[keys::BLOCK_META, height]))?;
        let meta = meta.ok_or_else(|| damaged("the block is missing"))?;
        let meta = read_meta(height, &meta)?;
        let id = BlockId::from_proto(meta.block_id.as_ref()).map_err(at(height))?;
        let (validators, (encoded_params, params)) = self.sets.next(height)?;

        let mut parts = PartSet::from_header(id.part_set_header.clone());
        while !parts.is_complete() {
            let (part_key, bytes) = self
                .parts
                .next()
                .transpose()?
                .ok_or_else(|| damaged("a part of the block is missing"))?;
            let index = i64::from(parts.count());
            let is_next = part_key == key(&[keys::BLOCK_PART, height, index]);
            check(height, is_next, "a part of the block is missing")?;
            add_part(&mut parts, height, &bytes)?;
        }
        let block = Block::from_parts(&parts, &params).map_err(at(height))?;
        check(height, block.id == id, "the block has another ID")?;
        let header = &block.header;
        check(
            height,
            header.height == height,
            "the block has another height",
        )?;
        check(
            height,
            Some(header) == meta.header.as_ref(),
            "the block has another header",
        )?;
        check(
            height,
            header.validators_hash == validators.hash(),
            "the validators are not those of the header",
        )?;
        check(
            height,
            header.consensus_hash == params.hash(),
            "the parameters are not those of the header",
        )?;
        if let Some((last, next_validators, next_params)) = &self.previous {
            let named = BlockId::from_proto(header.last_block_id.as_ref()).map_err(at(height))?;
            check(
                height,
                named == *last,
                "the block does not follow the last one",
            )?;
            check(
                height,
                header.validators_hash == *next_validators && header.consensus_hash == *next_params,
                "the last header names other validators or parameters",
            )?;
        }

        // The node's own commit comes first: its round is the one in the block meta.
        let commit = self.seen.get(&key(&[keys::SEEN_COMMIT_AT, height]))?;
        let commit = commit
            .map(|bytes| Commit::decode(&bytes).map_err(at(height)))
            .transpose()?;
        let last_commit = self
            .last_commit
            .as_ref()
            .filter(|commit| commit.height == height);
        let commit = match commit.or_else(|| last_commit.cloned()) {
            Some(commit) => commit,
            None => {
                let bytes = self.commits.get(&key(&[keys::COMMIT, height]))?;
                let bytes = bytes.ok_or_else(|| damaged("the block has no commit"))?;
                Commit::decode(&bytes).map_err(at(height))?
            }
        };
        check(
            height,
            commit.height == height && commit.block_id == id,
            "the commit is for another block",
        )?;

        let response = self.responses.get(&key(&[keys::RESPONSE, height]))?;
        let response = response
            .map(|bytes| decode::<Responses>(height, "application's answer", &bytes))
            .transpose()?
            .map(|responses| responses.process_proposal);
        if let Some(response) = &response {
            let answer: ResponseProcessProposal = decode(height, "application's answer", response)?;
            let results = digest::results_hash(&answer.tx_results);
            check(
                height,
                answer.app_hash == header.app_hash && header.results_hash == results,
                "the application's answer is not the one of the header",
            )?;
        }
        let witnesses = match &block.witnesses {
            Some(header) => self.witnesses(height, header)?,
            None => None,
        };
        let status = self
            .witness_status
            .get(&key(&[keys::WITNESS_STATUS, height]))?;
        let omits_witnesses =
            block.witnesses.is_some() && omits_witnesses(status.as_deref()).map_err(at(height))?;
        self.previous = Some(named_next(height, &meta)?);
        Ok(Kept {
            block,
            parts,
            commit,
            witnesses,
            omits_witnesses,
            validators,
            params: encoded_params,
            response,
        })
    }

    /// The witnesses of a block, unless Tenderdash went without them or deleted them.
    fn witnesses(
        &mut self,
        height: i64,
        header: &PartSetHeader,
    ) -> Result<Option<PartSet>, MoveError> {
        let mut parts = PartSet::from_header(header.clone());
        for index in 0..i64::from(header.total) {
            let bytes = self
                .witness_parts
                .get(&key(&[keys::WITNESS_PART, height, index]))?;
            match bytes {
                Some(bytes) => add_part(&mut parts, height, &bytes)?,
                None => return Ok(None),
            }
        }
        Ok(Some(parts))
    }
}

/// Whether a node did without the witnesses of a block, by the status that it stored.
pub(crate) fn omits_witnesses(status: Option<&[u8]>) -> Result<bool, &'static str> {
    match status {
        Some([WITNESSES_VALIDATED]) => Ok(false),
        // Tenderdash counts those without a status among the ones it did not check.
        Some([WITNESSES_OMITTED]) | None => Ok(true),
        _ => Err("its witnesses have an odd status"),
    }
}

fn add_part(parts: &mut PartSet, height: i64, bytes: &[u8]) -> Result<(), MoveError> {
    let part = Part::from_proto(decode(height, "block part", bytes)?).map_err(at(height))?;
    parts.add(Arc::new(part)).map_err(at(height))?;
    Ok(())
}
