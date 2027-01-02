//! Takes over what another program kept of a chain, and gives it back.

use std::io;

use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{Block, Commit, PartSet, ValidatorSet};

use crate::database::{Batch, Write};
use crate::evidence::{self, CommittedEvidence};
use crate::store::{
    block_batch, key, last_use_entry, shared_key, Store, FIRST, META, PARAMS, PARAMS_CHANGE,
    RESPONSE, SHARED, VALIDATORS, WITNESSES_HELD,
};

/// The heights that are written at a time.
const HEIGHTS: usize = 64;

/// A block another program ran, with what belongs to it.
pub struct PastBlock<'a> {
    /// The block.
    pub block: &'a Block,
    /// Its parts.
    pub parts: &'a PartSet,
    /// The commit that program decided it with.
    pub commit: &'a Commit,
    /// The witnesses of its transactions, when it has some and they are there.
    pub witnesses: Option<&'a PartSet>,
    /// Whether that program ran it without them.
    pub omits_witnesses: bool,
    /// The validators that decided it.
    pub validators: &'a ValidatorSet,
    /// The parameters that held for it, encoded. What this engine does not know in them stays.
    pub params: &'a [u8],
    /// What the application answered to it, encoded.
    pub response: Option<&'a [u8]>,
}

/// Adds the blocks of a chain's past to a store, from the first one on. Nothing of it is on disk
/// for sure before something is that is synced, and a crash loses only the last blocks.
pub struct Past {
    store: Store,
    batch: Batch,
    heights: usize,
    /// What the last height had, with its digest.
    validators: Option<(ValidatorSet, Vec<u8>)>,
    params: Option<(Vec<u8>, Vec<u8>)>,
}

impl Past {
    /// Goes on after the last block in a store.
    pub fn new(store: Store) -> Self {
        Self {
            store,
            batch: Batch::new(),
            heights: 0,
            validators: None,
            params: None,
        }
    }

    /// Adds the next block.
    pub fn add(&mut self, past: &PastBlock<'_>) -> io::Result<()> {
        let height = past.block.height();
        if self.validators.is_none() && self.store.range()?.is_none() {
            // There can be headers before it.
            let first = Write::Put(FIRST.to_vec(), key(META, height));
            self.batch.push(first);
        }
        let database = self.store.database();
        let validators = match &self.validators {
            Some((set, digest)) if set == past.validators => digest.clone(),
            last => {
                let digest = self
                    .store
                    .share(&past.validators.to_proto(), &mut self.batch)?;
                let last = match last {
                    Some((_, last)) => Some(last.clone()),
                    None => database.get(&key(VALIDATORS, height - 1))?,
                };
                if let Some(last) = last.filter(|last| *last != digest) {
                    self.batch.push(last_use_entry(&last, height - 1));
                }
                self.validators = Some((past.validators.clone(), digest.clone()));
                digest
            }
        };
        let params = match &self.params {
            Some((params, digest)) if params == past.params => digest.clone(),
            last => {
                let encoded = past.params.to_vec();
                let digest = self.store.share_encoded(encoded, &mut self.batch)?;
                let is_new = match last {
                    Some((_, last)) => *last != digest,
                    None => database.get(&key(PARAMS, height - 1))?.as_ref() != Some(&digest),
                };
                if is_new {
                    let change = Write::Put(key(PARAMS_CHANGE, height), digest.clone());
                    self.batch.push(change);
                }
                self.params = Some((past.params.to_vec(), digest.clone()));
                digest
            }
        };
        self.batch.extend(block_batch(
            past.block,
            past.parts,
            past.commit,
            past.witnesses,
            past.omits_witnesses,
        )?);
        if past.block.witnesses.is_some() && past.witnesses.is_none() {
            let next = key(META, height + 1);
            self.batch.push(Write::Put(WITNESSES_HELD.to_vec(), next));
        }
        self.batch.extend([
            Write::Put(key(VALIDATORS, height), validators),
            Write::Put(key(PARAMS, height), params),
        ]);
        let response = past.response.map(<[u8]>::to_vec);
        self.batch
            .extend(response.map(|response| Write::Put(key(RESPONSE, height), response)));
        self.heights += 1;
        match self.heights >= HEIGHTS {
            true => self.write(false),
            false => Ok(()),
        }
    }

    fn write(&mut self, sync: bool) -> io::Result<()> {
        self.heights = 0;
        let batch = std::mem::take(&mut self.batch);
        self.store.database().write(batch, sync)
    }

    /// Writes what is left. Everything is on disk when this returns.
    pub fn finish(mut self) -> io::Result<()> {
        self.write(true)
    }
}

/// The digests of what holds for a height. The same digest stands for the same content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Digests {
    /// That of the validators.
    pub validators: Option<Vec<u8>>,
    /// That of the parameters.
    pub params: Option<Vec<u8>>,
}

impl Store {
    /// The digests of the validators and parameters of a height.
    pub fn digests(&self, height: i64) -> io::Result<Digests> {
        let database = self.database();
        Ok(Digests {
            validators: database.get(&key(VALIDATORS, height))?,
            params: database.get(&key(PARAMS, height))?,
        })
    }

    /// The parameters that hold for a height, as they are stored.
    pub fn encoded_params(&self, height: i64) -> io::Result<Option<Vec<u8>>> {
        let digest = self.digests(height)?.params;
        let shared = digest.map(|digest| self.database().get(&shared_key(SHARED, &digest)));
        Ok(shared.transpose()?.flatten())
    }

    /// What the application answered to a decided block, as it is stored.
    pub fn encoded_response(&self, height: i64) -> io::Result<Option<Vec<u8>>> {
        self.database().get(&key(RESPONSE, height))
    }

    /// Forgets all evidence, for a caller that knows what to keep instead.
    pub fn forget_evidence(&self) -> io::Result<()> {
        self.database().write(vec![evidence::all_keys()], false)
    }

    /// Notes evidence that is in a block already.
    pub fn note_committed_evidence(&self, evidence: CommittedEvidence) -> io::Result<()> {
        let key = evidence::committed_key(evidence.height, &evidence.hash);
        let entry = Write::Put(key, evidence.note);
        self.database().write(vec![entry], false)
    }

    /// Keeps evidence that waits for a block.
    pub fn save_pending_evidence(&self, evidence: &DuplicateVoteEvidence) -> io::Result<()> {
        let entry = evidence::pending_entry(evidence);
        self.database().write(vec![entry], false)
    }

    /// All evidence that waits for a block.
    pub fn pending_evidence(&self) -> io::Result<Vec<DuplicateVoteEvidence>> {
        evidence::pending_evidence(self, usize::MAX)
    }

    /// All evidence that is in blocks.
    pub fn committed_evidence(&self) -> io::Result<Vec<CommittedEvidence>> {
        evidence::committed_evidence(self)
    }
}
