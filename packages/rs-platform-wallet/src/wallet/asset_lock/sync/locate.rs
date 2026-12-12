//! Locating the block a funding transaction was mined in when the wallet's
//! own record cannot say (DAPI placement + block fetched and verified against
//! SPV headers and the block's merkle root).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dash_sdk::RequestSettings;
use dashcore::{Block, BlockHash, Txid};

/// What an SPV header store answered for a height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderLookup {
    Found(BlockHash),
    Absent,
    Unreadable(String),
    NoSource,
}

/// Source of SPV-verified block headers by height.
#[async_trait]
pub(crate) trait BlockHeaderSource: Send + Sync {
    async fn header_hash_at(&self, height: u32) -> HeaderLookup;
}

/// Verified outcome of a mined-height lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Located {
    Mined { height: u32, block_hash: BlockHash },
    NotMined,
    NotFound,
    HeaderMissing { height: u32 },
    HeaderMismatch { height: u32 },
    NotIncluded { height: u32 },
    BlockUnverifiable { height: u32, reason: String },
    Unavailable(String),
}

/// Finds the block a transaction was mined in.
#[async_trait]
pub(crate) trait MinedHeightLocator: Send + Sync {
    async fn locate(&self, txid: &Txid) -> Located;
    async fn header_hash_at(&self, height: u32) -> HeaderLookup;
}

/// Default no-op locator when no DAPI + SPV header source is installed.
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

const LOCATE_REQUEST_SETTINGS: RequestSettings = RequestSettings {
    connect_timeout: None,
    timeout: Some(Duration::from_secs(5)),
    retries: Some(1),
    ban_failed_address: None,
    ban_busy_address: None,
    max_decoding_message_size: None,
};

const BLOCK_REQUEST_SETTINGS: RequestSettings = RequestSettings {
    connect_timeout: None,
    timeout: Some(Duration::from_secs(10)),
    retries: Some(1),
    ban_failed_address: None,
    ban_busy_address: None,
    max_decoding_message_size: Some(4 << 20),
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReportedPlacement {
    pub(crate) height: u32,
    pub(crate) block_hash: Option<BlockHash>,
}

/// Unverified Core chain data served by DAPI.
#[async_trait]
pub(crate) trait CoreBlockSource: Send + Sync {
    async fn placement(&self, txid: &Txid) -> Result<Option<ReportedPlacement>, String>;
    async fn block(&self, hash: &BlockHash) -> Result<Option<Block>, String>;
}

struct SdkCoreBlockSource(Arc<dash_sdk::Sdk>);

#[async_trait]
impl CoreBlockSource for SdkCoreBlockSource {
    async fn placement(&self, txid: &Txid) -> Result<Option<ReportedPlacement>, String> {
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

/// Production locator verifying DAPI placements and blocks against SPV headers.
pub(crate) struct DapiSpvLocator {
    core: Arc<dyn CoreBlockSource>,
    headers: Arc<dyn BlockHeaderSource>,
}

impl DapiSpvLocator {
    pub(crate) fn new(sdk: Arc<dash_sdk::Sdk>, headers: Arc<dyn BlockHeaderSource>) -> Self {
        Self {
            core: Arc::new(SdkCoreBlockSource(sdk)),
            headers,
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlacementCheck {
    HeaderMatches { height: u32, spv_hash: BlockHash },
    Rejected(Located),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inclusion {
    Included,
    NotIncluded,
    BlockHashMismatch,
    MerkleRootMismatch,
}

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
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use dashcore::block::{Header, Version};
    use dashcore::{CompactTarget, Network, TxMerkleNode};

    use super::super::super::test_harness::{block_hash, dummy_tx};
    use super::*;
    use crate::util::lock_unpoisoned;

    fn reversed(h: BlockHash) -> BlockHash {
        let mut bytes = h.to_byte_array();
        bytes.reverse();
        BlockHash::from_byte_array(bytes)
    }

    fn genesis() -> Block {
        dashcore::constants::genesis_block(Network::Mainnet)
    }

    struct FakeCoreBlockSource {
        placement: Result<Option<ReportedPlacement>, String>,
        block: Result<Option<Block>, String>,
        block_calls: AtomicUsize,
        requested: Mutex<Vec<BlockHash>>,
    }

    impl FakeCoreBlockSource {
        fn new(
            placement: Result<Option<ReportedPlacement>, String>,
            block: Result<Option<Block>, String>,
        ) -> Arc<Self> {
            Arc::new(Self {
                placement,
                block,
                block_calls: AtomicUsize::new(0),
                requested: Mutex::default(),
            })
        }
    }

    #[async_trait]
    impl CoreBlockSource for FakeCoreBlockSource {
        async fn placement(&self, _txid: &Txid) -> Result<Option<ReportedPlacement>, String> {
            self.placement.clone()
        }
        async fn block(&self, hash: &BlockHash) -> Result<Option<Block>, String> {
            self.block_calls.fetch_add(1, Ordering::SeqCst);
            lock_unpoisoned(&self.requested).push(*hash);
            self.block.clone()
        }
    }

    struct FakeHeaders(HeaderLookup);

    #[async_trait]
    impl BlockHeaderSource for FakeHeaders {
        async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
            self.0.clone()
        }
    }

    fn placed_in(block: &Block) -> Result<Option<ReportedPlacement>, String> {
        Ok(Some(ReportedPlacement {
            height: 1,
            block_hash: Some(block.block_hash()),
        }))
    }

    #[test]
    fn classify_reported_block_and_proof_height_rules() {
        let h7 = block_hash(7);
        assert_eq!(
            classify_reported_block(100, Some(h7), Some(h7)),
            PlacementCheck::HeaderMatches {
                height: 100,
                spv_hash: h7
            }
        );
        assert_eq!(
            classify_reported_block(100, Some(reversed(h7)), Some(h7)),
            PlacementCheck::HeaderMatches {
                height: 100,
                spv_hash: h7
            }
        );
        assert_eq!(
            classify_reported_block(100, Some(h7), Some(block_hash(8))),
            PlacementCheck::Rejected(Located::HeaderMismatch { height: 100 })
        );
        assert_eq!(
            classify_reported_block(100, Some(h7), None),
            PlacementCheck::Rejected(Located::HeaderMissing { height: 100 })
        );
        assert_eq!(
            classify_reported_block(0, Some(h7), Some(h7)),
            PlacementCheck::Rejected(Located::NotMined)
        );
        assert_eq!(
            classify_reported_block(100, None, Some(h7)),
            PlacementCheck::Rejected(Located::NotMined)
        );

        let mined = Located::Mined {
            height: 100,
            block_hash: h7,
        };
        assert_eq!(
            chain_proof_height_from_lookup(&mined, Some(100), true),
            Some(100)
        );
        assert_eq!(
            chain_proof_height_from_lookup(&mined, Some(150), true),
            Some(100)
        );
        assert_eq!(chain_proof_height_from_lookup(&mined, Some(99), true), None);
        assert_eq!(chain_proof_height_from_lookup(&mined, None, true), None);
        assert_eq!(
            chain_proof_height_from_lookup(&mined, Some(150), false),
            None
        );
        for other in [
            Located::NotMined,
            Located::NotFound,
            Located::HeaderMissing { height: 100 },
            Located::HeaderMismatch { height: 100 },
            Located::NotIncluded { height: 100 },
            Located::BlockUnverifiable {
                height: 100,
                reason: "missing".into(),
            },
            Located::Unavailable("offline".into()),
        ] {
            assert_eq!(
                chain_proof_height_from_lookup(&other, Some(150), true),
                None
            );
        }
    }

    #[test]
    fn verify_inclusion_checks_block_hash_merkle_root_and_membership() {
        let block = genesis();
        let coinbase = block.txdata[0].txid();
        assert_eq!(
            verify_inclusion(&block, block.block_hash(), &coinbase),
            Inclusion::Included
        );
        assert_eq!(
            verify_inclusion(&block, block.block_hash(), &dummy_tx(9).txid()),
            Inclusion::NotIncluded
        );
        assert_eq!(
            verify_inclusion(&block, block_hash(3), &coinbase),
            Inclusion::BlockHashMismatch
        );

        let mut custom = Block {
            header: Header {
                version: Version::default(),
                prev_blockhash: BlockHash::all_zeros(),
                merkle_root: TxMerkleNode::all_zeros(),
                time: 0,
                bits: CompactTarget::from_consensus(0x1d00ffff),
                nonce: 0,
            },
            txdata: vec![dummy_tx(1), dummy_tx(2)],
        };
        custom.header.merkle_root = custom.compute_merkle_root().unwrap();
        let spv = custom.block_hash();
        let funding = dummy_tx(1).txid();
        assert_eq!(
            verify_inclusion(&custom, spv, &funding),
            Inclusion::Included
        );
        custom.txdata[1] = dummy_tx(3);
        assert_eq!(
            verify_inclusion(&custom, spv, &funding),
            Inclusion::MerkleRootMismatch
        );
    }

    #[tokio::test]
    async fn dapi_spv_locator_verifies_headers_and_inclusion_before_mined() {
        let block = genesis();
        let spv = block.block_hash();
        let coinbase = block.txdata[0].txid();

        // Verified inclusion (including reversed DAPI hash fetched by SPV hash)
        let core = FakeCoreBlockSource::new(
            Ok(Some(ReportedPlacement {
                height: 1,
                block_hash: Some(reversed(spv)),
            })),
            Ok(Some(block.clone())),
        );
        let loc = DapiSpvLocator::with_core_source(
            Arc::clone(&core) as Arc<dyn CoreBlockSource>,
            Arc::new(FakeHeaders(HeaderLookup::Found(spv))),
        );
        assert_eq!(
            loc.locate(&coinbase).await,
            Located::Mined {
                height: 1,
                block_hash: spv
            }
        );
        assert_eq!(core.block_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*lock_unpoisoned(&core.requested), vec![spv]);
        assert_eq!(loc.header_hash_at(5).await, HeaderLookup::Found(spv));

        // Not included
        let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
        let loc = DapiSpvLocator::with_core_source(
            Arc::clone(&core) as Arc<dyn CoreBlockSource>,
            Arc::new(FakeHeaders(HeaderLookup::Found(spv))),
        );
        assert_eq!(
            loc.locate(&dummy_tx(9).txid()).await,
            Located::NotIncluded { height: 1 }
        );

        // Header mismatch & unreadable header skip block fetch
        for (hdr, expected) in [
            (
                HeaderLookup::Found(block_hash(3)),
                Located::HeaderMismatch { height: 1 },
            ),
            (
                HeaderLookup::Unreadable("disk error".into()),
                Located::Unavailable("SPV header read failed: disk error".into()),
            ),
        ] {
            let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
            let loc = DapiSpvLocator::with_core_source(
                Arc::clone(&core) as Arc<dyn CoreBlockSource>,
                Arc::new(FakeHeaders(hdr)),
            );
            assert_eq!(loc.locate(&coinbase).await, expected);
            assert_eq!(core.block_calls.load(Ordering::SeqCst), 0);
        }

        // Unserved block
        let core = FakeCoreBlockSource::new(placed_in(&block), Ok(None));
        let loc =
            DapiSpvLocator::with_core_source(core, Arc::new(FakeHeaders(HeaderLookup::Found(spv))));
        assert_eq!(
            loc.locate(&coinbase).await,
            Located::BlockUnverifiable {
                height: 1,
                reason: "block not served".into(),
            }
        );
    }
}
