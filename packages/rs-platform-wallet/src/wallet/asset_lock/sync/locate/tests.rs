use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use dashcore::block::{Header, Version};
use dashcore::{CompactTarget, Network, OutPoint, Transaction, TxIn, TxMerkleNode};

use super::*;

/// A distinct, non-palindromic block hash per `byte`.
fn hash(byte: u8) -> BlockHash {
    let mut bytes = [0u8; 32];
    bytes[0] = byte;
    bytes[31] = byte.wrapping_add(1);
    BlockHash::from_byte_array(bytes)
}

/// `h` with its bytes reversed.
fn reversed(h: BlockHash) -> BlockHash {
    let mut bytes = h.to_byte_array();
    bytes.reverse();
    BlockHash::from_byte_array(bytes)
}

/// A reported block the SPV headers hold places the transaction.
#[test]
fn matching_header_places_the_transaction() {
    assert_eq!(
        classify_reported_block(100, Some(hash(7)), Some(hash(7))),
        PlacementCheck::HeaderMatches {
            height: 100,
            spv_hash: hash(7)
        }
    );
}

/// The reported hash matches in either byte order.
#[test]
fn reversed_reported_hash_still_matches() {
    assert_eq!(
        classify_reported_block(100, Some(reversed(hash(7))), Some(hash(7))),
        PlacementCheck::HeaderMatches {
            height: 100,
            spv_hash: hash(7)
        }
    );
}

/// A different SPV header at that height is a mismatch.
#[test]
fn differing_header_is_a_mismatch() {
    assert_eq!(
        classify_reported_block(100, Some(hash(7)), Some(hash(8))),
        PlacementCheck::Rejected(Located::HeaderMismatch { height: 100 })
    );
}

/// No SPV header at that height is reported as missing.
#[test]
fn absent_header_is_reported_as_missing() {
    assert_eq!(
        classify_reported_block(100, Some(hash(7)), None),
        PlacementCheck::Rejected(Located::HeaderMissing { height: 100 })
    );
}

/// A zero height or an absent hash means not mined.
#[test]
fn no_height_or_no_hash_means_not_mined() {
    assert_eq!(
        classify_reported_block(0, Some(hash(7)), Some(hash(7))),
        PlacementCheck::Rejected(Located::NotMined)
    );
    assert_eq!(
        classify_reported_block(100, None, Some(hash(7))),
        PlacementCheck::Rejected(Located::NotMined)
    );
}

/// A placement yields a height only under the wallet's ChainLock.
#[test]
fn proof_height_needs_wallet_chain_lock_coverage() {
    let mined = Located::Mined {
        height: 100,
        block_hash: hash(7),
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
}

/// A ChainLock from another network yields no height.
#[test]
fn proof_height_refuses_a_network_mismatch() {
    let mined = Located::Mined {
        height: 100,
        block_hash: hash(7),
    };
    assert_eq!(
        chain_proof_height_from_lookup(&mined, Some(150), false),
        None
    );
}

/// Every answer but a verified placement yields no height.
#[test]
fn only_a_verified_placement_yields_a_height() {
    for located in [
        Located::NotMined,
        Located::NotFound,
        Located::HeaderMissing { height: 100 },
        Located::HeaderMismatch { height: 100 },
        Located::NotIncluded { height: 100 },
        Located::BlockUnverifiable {
            height: 100,
            reason: "block not served".to_string(),
        },
        Located::Unavailable("offline".to_string()),
    ] {
        assert_eq!(
            chain_proof_height_from_lookup(&located, Some(150), true),
            None,
            "{located:?}"
        );
    }
}

/// Mainnet's genesis block: a real, one-transaction block.
fn genesis() -> Block {
    dashcore::constants::genesis_block(Network::Mainnet)
}

/// A transaction with a txid unique to `seed`.
fn tx(seed: u8) -> Transaction {
    Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

/// The genesis coinbase is found in the genesis block.
#[test]
fn genesis_coinbase_is_included() {
    let block = genesis();
    let coinbase = block.txdata[0].txid();
    assert_eq!(
        verify_inclusion(&block, block.block_hash(), &coinbase),
        Inclusion::Included
    );
}

/// A txid the verified block does not carry is not included.
#[test]
fn unknown_txid_is_not_included() {
    let block = genesis();
    assert_eq!(
        verify_inclusion(&block, block.block_hash(), &tx(9).txid()),
        Inclusion::NotIncluded
    );
}

/// A block that is not the SPV header's block is rejected before its
/// contents are looked at.
#[test]
fn block_bytes_not_matching_spv_header_are_rejected() {
    let block = genesis();
    let coinbase = block.txdata[0].txid();
    assert_eq!(
        verify_inclusion(&block, hash(3), &coinbase),
        Inclusion::BlockHashMismatch
    );
}

/// Swapping a transaction under an unchanged header breaks the merkle root.
#[test]
fn tampered_txdata_fails_merkle_root() {
    let mut block = Block {
        header: Header {
            version: Version::default(),
            prev_blockhash: BlockHash::all_zeros(),
            merkle_root: TxMerkleNode::all_zeros(),
            time: 0,
            bits: CompactTarget::from_consensus(0x1d00ffff),
            nonce: 0,
        },
        txdata: vec![tx(1), tx(2)],
    };
    block.header.merkle_root = block.compute_merkle_root().expect("non-empty");
    let spv_hash = block.block_hash();
    let funding = tx(1).txid();
    assert_eq!(
        verify_inclusion(&block, spv_hash, &funding),
        Inclusion::Included
    );

    block.txdata[1] = tx(3);
    assert_eq!(
        verify_inclusion(&block, spv_hash, &funding),
        Inclusion::MerkleRootMismatch
    );
}

/// Scripted DAPI answers, counting block fetches and the hashes asked for.
struct FakeCoreBlockSource {
    placement: Result<Option<ReportedPlacement>, String>,
    block: Result<Option<Block>, String>,
    block_calls: AtomicUsize,
    requested: Mutex<Vec<BlockHash>>,
}

impl FakeCoreBlockSource {
    /// A source answering `placement` and `block` on every call.
    fn new(
        placement: Result<Option<ReportedPlacement>, String>,
        block: Result<Option<Block>, String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            placement,
            block,
            block_calls: AtomicUsize::new(0),
            requested: Mutex::new(Vec::new()),
        })
    }

    /// The block hashes `block()` was asked for, in order.
    fn requested_block_hashes(&self) -> Vec<BlockHash> {
        self.requested.lock().unwrap().clone()
    }

    /// How many blocks were fetched.
    fn block_calls(&self) -> usize {
        self.block_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl CoreBlockSource for FakeCoreBlockSource {
    async fn placement(&self, _txid: &Txid) -> Result<Option<ReportedPlacement>, String> {
        self.placement.clone()
    }

    async fn block(&self, hash: &BlockHash) -> Result<Option<Block>, String> {
        self.block_calls.fetch_add(1, Ordering::SeqCst);
        self.requested.lock().unwrap().push(*hash);
        self.block.clone()
    }
}

/// An SPV header store answering the same way at every height.
struct FakeHeaders(HeaderLookup);

#[async_trait]
impl BlockHeaderSource for FakeHeaders {
    async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
        self.0.clone()
    }
}

/// DAPI placing the tx in `block` at height 1.
fn placed_in(block: &Block) -> Result<Option<ReportedPlacement>, String> {
    Ok(Some(ReportedPlacement {
        height: 1,
        block_hash: Some(block.block_hash()),
    }))
}

/// A locator over `core` with the SPV header store holding `spv_hash`,
/// or holding nothing when it is `None`.
fn locator(core: Arc<FakeCoreBlockSource>, spv_hash: Option<BlockHash>) -> DapiSpvLocator {
    let lookup = spv_hash.map_or(HeaderLookup::Absent, HeaderLookup::Found);
    locator_with_headers(core, lookup)
}

/// A locator over `core` whose header store answers `lookup`.
fn locator_with_headers(core: Arc<FakeCoreBlockSource>, lookup: HeaderLookup) -> DapiSpvLocator {
    DapiSpvLocator::with_core_source(core, Arc::new(FakeHeaders(lookup)))
}

/// `Mined` only comes back after the block proved to contain the tx.
#[tokio::test]
async fn locate_verifies_inclusion_before_mined() {
    let block = genesis();
    let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
    let located = locator(Arc::clone(&core), Some(block.block_hash()))
        .locate(&block.txdata[0].txid())
        .await;
    assert_eq!(
        located,
        Located::Mined {
            height: 1,
            block_hash: block.block_hash(),
        }
    );
    assert_eq!(core.block_calls(), 1);
    assert_eq!(core.requested_block_hashes(), vec![block.block_hash()]);
}

/// A verified block without the tx is reported as not including it.
#[tokio::test]
async fn locate_reports_not_included_when_block_lacks_txid() {
    let block = genesis();
    let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
    let located = locator(Arc::clone(&core), Some(block.block_hash()))
        .locate(&tx(9).txid())
        .await;
    assert_eq!(located, Located::NotIncluded { height: 1 });
    assert_eq!(core.requested_block_hashes(), vec![block.block_hash()]);
}

/// A placement the SPV header contradicts never costs a block fetch.
#[tokio::test]
async fn locate_skips_the_block_fetch_on_header_mismatch() {
    let block = genesis();
    let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
    let located = locator(Arc::clone(&core), Some(hash(3)))
        .locate(&block.txdata[0].txid())
        .await;
    assert_eq!(located, Located::HeaderMismatch { height: 1 });
    assert_eq!(core.block_calls(), 0);
}

/// A block DAPI does not serve leaves inclusion unverifiable.
#[tokio::test]
async fn locate_reports_unverifiable_when_block_is_not_served() {
    let block = genesis();
    let core = FakeCoreBlockSource::new(placed_in(&block), Ok(None));
    let located = locator(core, Some(block.block_hash()))
        .locate(&block.txdata[0].txid())
        .await;
    assert_eq!(
        located,
        Located::BlockUnverifiable {
            height: 1,
            reason: "block not served".to_string(),
        }
    );
}

/// The block is fetched by the SPV header's hash even when DAPI reports
/// the same hash in the other byte order.
#[tokio::test]
async fn locate_requests_the_block_by_the_spv_header_hash_not_dapis() {
    let block = genesis();
    let spv = block.block_hash();
    let core = FakeCoreBlockSource::new(
        Ok(Some(ReportedPlacement {
            height: 1,
            block_hash: Some(reversed(spv)),
        })),
        Ok(Some(block.clone())),
    );
    let located = locator(Arc::clone(&core), Some(spv))
        .locate(&block.txdata[0].txid())
        .await;
    assert_eq!(
        located,
        Located::Mined {
            height: 1,
            block_hash: spv,
        }
    );
    assert_eq!(core.requested_block_hashes(), vec![spv]);
}

/// The locator answers header checks from its SPV header store.
#[tokio::test]
async fn locator_exposes_the_spv_header_hash() {
    let core = FakeCoreBlockSource::new(Ok(None), Ok(None));
    let locator = locator(core, Some(hash(3)));
    assert_eq!(
        locator.header_hash_at(5).await,
        HeaderLookup::Found(hash(3))
    );
}

/// An unreadable header store makes the lookup unavailable rather than
/// "no such header", and no block is fetched on the strength of it.
#[tokio::test]
async fn unreadable_header_makes_the_lookup_unavailable() {
    let block = genesis();
    let core = FakeCoreBlockSource::new(placed_in(&block), Ok(Some(block.clone())));
    let located = locator_with_headers(
        Arc::clone(&core),
        HeaderLookup::Unreadable("disk error".to_string()),
    )
    .locate(&block.txdata[0].txid())
    .await;
    assert_eq!(
        located,
        Located::Unavailable("SPV header read failed: disk error".to_string())
    );
    assert_eq!(core.block_calls(), 0);
}
