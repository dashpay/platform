//! Locating the block a funding transaction was mined in when the wallet's
//! own record cannot say.
//!
//! A ChainLock asset-lock proof needs only the outpoint and a chain-locked
//! height at or above the transaction's block. The wallet normally reads that
//! height off its transaction record, but a record can be left without one —
//! an `InstantSend` context carries the lock and no `BlockInfo` — and ChainLock
//! promotion only ever advances `InBlock` records, so waiting for the record
//! to change can wait forever. This module asks DAPI where the transaction was
//! mined and accepts the answer only when the SPV header chain has the same
//! block at that height and that block — fetched by the SPV header's hash and
//! checked against its merkle root — actually contains the transaction. DAPI
//! is only a data source: nothing it says is used unverified.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dash_sdk::RequestSettings;
use dashcore::{Block, BlockHash, Txid};

/// What a header store answered for one height.
///
/// "No header there" and "the store could not be read" are different facts:
/// the first says the chain has nothing at that height, the second says
/// nothing at all. Only the first may be treated as evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HeaderLookup {
    /// The store holds this header at that height.
    Found(BlockHash),
    /// The store is readable and holds no header at that height.
    Absent,
    /// The store could not be read.
    Unreadable(String),
    /// There is no header store to ask.
    NoSource,
}

/// Source of SPV-verified block headers, by height.
#[async_trait]
pub(crate) trait BlockHeaderSource: Send + Sync {
    /// What the store holds at `height`.
    async fn header_hash_at(&self, height: u32) -> HeaderLookup;
}

/// Where a lookup placed a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Located {
    /// The SPV header chain holds a block at `height`, and that block's
    /// transactions — checked against its merkle root — include this one.
    Mined {
        /// Height of the block.
        height: u32,
        /// Hash of the SPV header the inclusion was verified against;
        /// re-checked before every use.
        block_hash: BlockHash,
    },
    /// DAPI knows the transaction but reports no block for it.
    NotMined,
    /// DAPI does not know the transaction.
    NotFound,
    /// DAPI reported a block the SPV header store does not hold.
    HeaderMissing { height: u32 },
    /// DAPI reported a block that differs from the SPV header at that height.
    HeaderMismatch { height: u32 },
    /// The SPV-verified block at `height` does not contain the transaction.
    NotIncluded { height: u32 },
    /// The block at `height` could not be checked for the transaction.
    BlockUnverifiable { height: u32, reason: String },
    /// No answer: transport failure, or no lookup is configured.
    Unavailable(String),
}

/// Finds the block a transaction was mined in.
#[async_trait]
pub(crate) trait MinedHeightLocator: Send + Sync {
    /// Where `txid` was mined, as far as this locator can establish.
    async fn locate(&self, txid: &Txid) -> Located;

    /// What the SPV header store this locator verifies against holds at
    /// `height`.
    async fn header_hash_at(&self, height: u32) -> HeaderLookup;
}

/// Locator for managers built without a DAPI + SPV pair. Answers
/// `Unavailable`, so the ChainLock wait relies on the record alone.
pub(crate) struct NoMinedHeightLocator;

#[async_trait]
impl MinedHeightLocator for NoMinedHeightLocator {
    async fn locate(&self, _txid: &Txid) -> Located {
        Located::Unavailable("no mined-height locator configured".to_string())
    }

    async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
        HeaderLookup::NoSource
    }
}

/// Request settings for one placement lookup: a short per-request timeout and a
/// single retry, instead of the SDK defaults (several retries at a longer
/// timeout). The ChainLock wait caps each attempt as well; these keep the
/// transport from spending that whole budget on one node.
const LOCATE_REQUEST_SETTINGS: RequestSettings = RequestSettings {
    connect_timeout: None,
    timeout: Some(Duration::from_secs(5)),
    retries: Some(1),
    ban_failed_address: None,
    ban_busy_address: None,
    max_decoding_message_size: None,
};

/// Request settings for one block fetch: blocks are larger than a transaction
/// reply, so a longer timeout and a decoding limit sized for a full block, but
/// still a single retry.
const BLOCK_REQUEST_SETTINGS: RequestSettings = RequestSettings {
    connect_timeout: None,
    timeout: Some(Duration::from_secs(10)),
    retries: Some(1),
    ban_failed_address: None,
    ban_busy_address: None,
    max_decoding_message_size: Some(4 << 20),
};

/// What DAPI reports about the block a transaction is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReportedPlacement {
    /// Height of the block (0 if unconfirmed).
    pub(crate) height: u32,
    /// Hash of the block, if DAPI reported a well-formed one.
    pub(crate) block_hash: Option<BlockHash>,
}

/// Core chain data served by DAPI. Everything it returns is unverified.
#[async_trait]
pub(crate) trait CoreBlockSource: Send + Sync {
    /// DAPI's placement of `txid`; `Ok(None)` when DAPI does not know it.
    async fn placement(&self, txid: &Txid) -> Result<Option<ReportedPlacement>, String>;

    /// The block with hash `hash`; `Ok(None)` when DAPI does not serve it.
    async fn block(&self, hash: &BlockHash) -> Result<Option<Block>, String>;
}

/// The SDK's DAPI client as a [`CoreBlockSource`].
struct SdkCoreBlockSource(Arc<dash_sdk::Sdk>);

#[async_trait]
impl CoreBlockSource for SdkCoreBlockSource {
    async fn placement(&self, txid: &Txid) -> Result<Option<ReportedPlacement>, String> {
        // Core's RPC takes the display-order hex that `Txid` formats to.
        self.0
            .get_transaction_placement(&txid.to_string(), LOCATE_REQUEST_SETTINGS)
            .await
            .map(|placement| {
                placement.map(|p| ReportedPlacement {
                    height: p.height,
                    block_hash: p.block_hash,
                })
            })
            .map_err(|e| e.to_string())
    }

    async fn block(&self, hash: &BlockHash) -> Result<Option<Block>, String> {
        self.0
            .get_block_by_hash(hash, BLOCK_REQUEST_SETTINGS)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Production locator: DAPI for the placement and the block, the SPV header
/// store to decide which block to trust.
pub(crate) struct DapiSpvLocator {
    core: Arc<dyn CoreBlockSource>,
    headers: Arc<dyn BlockHeaderSource>,
}

impl DapiSpvLocator {
    /// A locator asking `sdk` for placements and blocks and checking them
    /// against `headers`.
    pub(crate) fn new(sdk: Arc<dash_sdk::Sdk>, headers: Arc<dyn BlockHeaderSource>) -> Self {
        Self {
            core: Arc::new(SdkCoreBlockSource(sdk)),
            headers,
        }
    }

    /// A locator over an arbitrary chain-data source, for tests.
    #[cfg(test)]
    pub(crate) fn with_core_source(
        core: Arc<dyn CoreBlockSource>,
        headers: Arc<dyn BlockHeaderSource>,
    ) -> Self {
        Self { core, headers }
    }
}

#[async_trait]
impl MinedHeightLocator for DapiSpvLocator {
    async fn locate(&self, txid: &Txid) -> Located {
        let placement = match self.core.placement(txid).await {
            Ok(Some(placement)) => placement,
            Ok(None) => return Located::NotFound,
            Err(e) => return Located::Unavailable(e),
        };
        let spv_hash = if placement.height > 0 {
            match self.headers.header_hash_at(placement.height).await {
                HeaderLookup::Found(hash) => Some(hash),
                HeaderLookup::Absent => None,
                // Nothing was established, so nothing may be concluded about
                // DAPI's placement — and no block is worth fetching for it.
                HeaderLookup::Unreadable(reason) => {
                    return Located::Unavailable(format!("SPV header read failed: {reason}"))
                }
                HeaderLookup::NoSource => {
                    return Located::Unavailable("no SPV header source".to_string())
                }
            }
        } else {
            None
        };
        let (height, spv_hash) =
            match classify_reported_block(placement.height, placement.block_hash, spv_hash) {
                PlacementCheck::HeaderMatches { height, spv_hash } => (height, spv_hash),
                PlacementCheck::Rejected(located) => return located,
            };

        // Fetch by the SPV header's hash, not DAPI's: the block has to be the
        // one the verified header chain holds.
        let block = match self.core.block(&spv_hash).await {
            Ok(Some(block)) => block,
            Ok(None) => {
                return Located::BlockUnverifiable {
                    height,
                    reason: "block not served".to_string(),
                }
            }
            Err(e) => return Located::Unavailable(e),
        };
        match verify_inclusion(&block, spv_hash, txid) {
            Inclusion::Included => Located::Mined {
                height,
                block_hash: spv_hash,
            },
            Inclusion::NotIncluded => Located::NotIncluded { height },
            Inclusion::BlockHashMismatch => Located::BlockUnverifiable {
                height,
                reason: "served block does not hash to the SPV header".to_string(),
            },
            Inclusion::MerkleRootMismatch => Located::BlockUnverifiable {
                height,
                reason: "served block's transactions do not match its merkle root".to_string(),
            },
        }
    }

    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        self.headers.header_hash_at(height).await
    }
}

/// DAPI's placement checked against the SPV header chain, before inclusion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlacementCheck {
    /// The SPV header at `height` is the block DAPI named; its hash is `spv_hash`.
    HeaderMatches { height: u32, spv_hash: BlockHash },
    /// The placement cannot be used; the reason as a lookup answer.
    Rejected(Located),
}

/// Whether a served block contains a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inclusion {
    /// The block is the SPV header's, its merkle root holds, and it has the tx.
    Included,
    /// The block is verified but does not have the tx.
    NotIncluded,
    /// The block does not hash to the SPV header.
    BlockHashMismatch,
    /// The block's transactions do not produce its header's merkle root.
    MerkleRootMismatch,
}

/// Check that `block` is the SPV-verified block `spv_hash`, that its
/// transactions are the ones its header commits to, and that `txid` is among
/// them.
pub(crate) fn verify_inclusion(block: &Block, spv_hash: BlockHash, txid: &Txid) -> Inclusion {
    if block.block_hash() != spv_hash {
        return Inclusion::BlockHashMismatch;
    }
    if !block.check_merkle_root() {
        return Inclusion::MerkleRootMismatch;
    }
    if block.txdata.iter().any(|tx| tx.txid() == *txid) {
        Inclusion::Included
    } else {
        Inclusion::NotIncluded
    }
}

/// Classify DAPI's placement against the SPV header at the same height.
///
/// The hash is compared in both byte orders: the orientation of the reported
/// bytes is a DAPI serialization detail, and a reversed 32-byte match binds the
/// block just as well. Getting it wrong the other way would turn every lookup
/// into a mismatch and leave the wait unresolvable.
pub(crate) fn classify_reported_block(
    reported_height: u32,
    reported_hash: Option<BlockHash>,
    spv_hash: Option<BlockHash>,
) -> PlacementCheck {
    let Some(reported_hash) = reported_hash.filter(|_| reported_height > 0) else {
        return PlacementCheck::Rejected(Located::NotMined);
    };
    let Some(spv_hash) = spv_hash else {
        return PlacementCheck::Rejected(Located::HeaderMissing {
            height: reported_height,
        });
    };
    let mut reversed = reported_hash.to_byte_array();
    reversed.reverse();
    if spv_hash == reported_hash || spv_hash == BlockHash::from_byte_array(reversed) {
        PlacementCheck::HeaderMatches {
            height: reported_height,
            spv_hash,
        }
    } else {
        PlacementCheck::Rejected(Located::HeaderMismatch {
            height: reported_height,
        })
    }
}

/// The ChainLock proof height a lookup supports, if any: the transaction is
/// verifiably mined, the wallet's own BLS-verified ChainLock already covers
/// its block, and that ChainLock belongs to the SDK's network.
pub(crate) fn chain_proof_height_from_lookup(
    located: &Located,
    wallet_chain_lock_height: Option<u32>,
    networks_match: bool,
) -> Option<u32> {
    match located {
        Located::Mined { height, .. }
            if networks_match && wallet_chain_lock_height.is_some_and(|cl| cl >= *height) =>
        {
            Some(*height)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
