use super::*;
use crate::clients::tenderdash_client::{
    Block, BlockData, BlockHeader, BlockMeta, BlockTxResult, ConsensusVersion, ResultBlock,
    ResultBlockResults, ResultBlockchainInfo, ResultCommit,
};
use crate::services::platform_service::block_proof::tenderdash_commit_json_at;
use crate::services::platform_service::subscribe_to_events::TenderdashBlocks;
use crate::services::platform_service::subscribe_to_events::block_source::{
    BLOCK_READ_TIMEOUT, MAX_CONCURRENT_FETCHES,
};
use async_trait::async_trait;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use dash_platform_queries::subscriptions::{Role, StateTransitionFilter};
use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::StateTransition;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use drive_proof_verifier::block_proof::{check_state_transition_match, transaction_hash};
use futures::FutureExt;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tokio_stream::StreamExt;

/// The time of every block of the fake chain.
const BLOCK_TIME: &str = "2026-10-05T12:00:00Z";

/// A chain held in memory: height → successful transactions.
#[derive(Default)]
struct FakeChain {
    blocks: Mutex<BTreeMap<u64, Vec<Vec<u8>>>>,
    /// A height whose execution results are not saved yet.
    results_withheld: Mutex<Option<u64>>,
    /// The lowest height the store keeps; 0 keeps all.
    base: AtomicU64,
    /// Whether the commits Tenderdash returns sign blocks without the transactions it serves,
    /// as when its answers disagree.
    commits_of_other_blocks: AtomicBool,
    /// Whether Tenderdash refuses to say how high its chain is, as when it is down.
    unreachable: AtomicBool,
    /// Held by a test to keep Tenderdash from saying how high its chain is.
    status_gate: tokio::sync::Mutex<()>,
    /// RPCs of any kind in flight, the most seen at once, and the `block` calls made.
    reads_in_flight: AtomicUsize,
    max_reads_in_flight: AtomicUsize,
    block_reads: AtomicUsize,
    /// Held by a test to keep `block` calls waiting before they read.
    read_gate: tokio::sync::Mutex<()>,
}

impl FakeChain {
    fn push(&self, txs: Vec<Vec<u8>>) -> u64 {
        let mut blocks = self.blocks.lock().unwrap();
        let height = blocks.len() as u64 + 1;
        blocks.insert(height, txs);
        height
    }

    fn txs(&self, height: u64) -> Option<Vec<Vec<u8>>> {
        self.blocks.lock().unwrap().get(&height).cloned()
    }

    /// Counts an RPC in flight, letting other calls start meanwhile.
    async fn in_flight(&self) {
        let now = self.reads_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_reads_in_flight.fetch_max(now, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.reads_in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl TenderdashBlocks for FakeChain {
    async fn latest_height(&self) -> DAPIResult<u64> {
        drop(self.status_gate.lock().await);
        self.in_flight().await;
        if self.unreachable.load(Ordering::SeqCst) {
            return Err(DapiError::Client("connection refused".to_string()));
        }
        Ok(self.blocks.lock().unwrap().len() as u64)
    }

    async fn earliest_height(&self) -> DAPIResult<u64> {
        Ok(self.base.load(Ordering::SeqCst).max(1))
    }

    async fn block(&self, height: u64) -> DAPIResult<ResultBlock> {
        drop(self.read_gate.lock().await);
        self.block_reads.fetch_add(1, Ordering::SeqCst);
        self.in_flight().await;
        Ok(ResultBlock {
            block: self.txs(height).map(|txs| Block {
                header: BlockHeader {
                    version: ConsensusVersion {
                        app: PlatformVersion::latest().protocol_version as u64,
                        ..Default::default()
                    },
                    height,
                    time: BLOCK_TIME.to_string(),
                    ..Default::default()
                },
                data: BlockData {
                    txs: txs.iter().map(|tx| BASE64_STANDARD.encode(tx)).collect(),
                },
            }),
            ..Default::default()
        })
    }

    async fn block_results(&self, height: u64) -> DAPIResult<ResultBlockResults> {
        self.in_flight().await;
        let withheld = *self.results_withheld.lock().unwrap() == Some(height);
        let txs = self
            .txs(height)
            .filter(|_| !withheld)
            .ok_or_else(|| DapiError::Client("no results for height".to_string()))?;
        Ok(ResultBlockResults {
            txs_results: txs.iter().map(|_| BlockTxResult::default()).collect(),
        })
    }

    async fn blockchain(
        &self,
        min_height: u64,
        max_height: u64,
    ) -> DAPIResult<ResultBlockchainInfo> {
        self.in_flight().await;
        let blocks = self.blocks.lock().unwrap();
        let max_height = max_height.min(blocks.len() as u64);
        let min_height = min_height.max(max_height.saturating_sub(19)).max(1);
        Ok(ResultBlockchainInfo {
            block_metas: (min_height..=max_height)
                .rev()
                .map(|height| BlockMeta {
                    header: BlockHeader {
                        height,
                        ..Default::default()
                    },
                    num_txs: blocks[&height].len() as i64,
                })
                .collect(),
        })
    }

    async fn commit(&self, height: u64) -> DAPIResult<ResultCommit> {
        self.in_flight().await;
        if height < self.base.load(Ordering::SeqCst) {
            return Err(DapiError::Client(format!("height {height} is pruned")));
        }
        let mut txs = self
            .txs(height)
            .ok_or_else(|| DapiError::Client(format!("no block at height {height}")))?;
        if self.commits_of_other_blocks.load(Ordering::SeqCst) {
            txs.push(vec![0xee]);
        }
        let hashes: Vec<Vec<u8>> = txs.iter().map(|tx| transaction_hash(tx).to_vec()).collect();
        let results = vec![BlockTxResult::default(); txs.len()];
        let commit = tenderdash_commit_json_at(
            height,
            &hashes,
            &results,
            PlatformVersion::latest().protocol_version,
            BLOCK_TIME,
        );
        serde_json::from_value(commit).map_err(|e| DapiError::Internal(e.to_string()))
    }

    async fn validator_quorum_type(&self) -> DAPIResult<u32> {
        Ok(6)
    }
}

/// A tip the node read at `height`.
fn readable(height: u64) -> Tip {
    Tip {
        height,
        unreadable: false,
    }
}

fn address(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

/// A serialized transfer from address 1 to address `recipient`.
fn transfer_to(recipient: u8) -> Vec<u8> {
    StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
        AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(address(1), (1, 5000))]),
            outputs: BTreeMap::from([(address(recipient), 4000)]),
            ..Default::default()
        },
    ))
    .serialize_to_bytes()
    .unwrap()
}

fn recipient_filter(recipient: u8) -> ResolvedFilters {
    ResolvedFilters::resolve(
        vec![StateTransitionFilter::Addresses {
            addresses: vec![address(recipient)],
            role: Role::Recipient,
        }],
        |_| None,
        PlatformVersion::latest(),
    )
    .unwrap()
}

struct Harness {
    chain: Arc<FakeChain>,
    blocks: Arc<BlockSource>,
    service: SubscriptionService,
    tip: watch::Sender<Tip>,
}

fn harness(limits: SubscriptionLimits) -> Harness {
    let chain = Arc::new(FakeChain::default());
    let blocks = Arc::new(BlockSource::new(chain.clone()));
    let (tip, tip_receiver) = watch::channel(Tip::default());
    Harness {
        service: SubscriptionService::new(blocks.clone(), tip_receiver, limits),
        blocks,
        chain,
        tip,
    }
}

impl Harness {
    fn commit(&self, txs: Vec<Vec<u8>>) -> u64 {
        let height = self.chain.push(txs);
        self.tip.send_replace(readable(height));
        height
    }

    async fn subscribe(&self, recipient: u8, from: Option<u64>) -> SubscriptionStream {
        self.service
            .start(
                self.service.admit(None).unwrap(),
                recipient_filter(recipient),
                from,
            )
            .await
            .unwrap()
    }

    /// A subscription from `source` to transfers to 7 from height 1, or its refusal.
    async fn subscribe_from(
        &self,
        source: Option<SourceKey>,
    ) -> Result<SubscriptionStream, Status> {
        let admission = self.service.admit(source)?;
        self.service
            .start(admission, recipient_filter(7), Some(1))
            .await
    }
}

enum Message {
    Match { height: u64, tx: Vec<u8> },
    Checkpoint { height: u64, proved: bool },
}

/// The next message. A match must carry the proof of its block and its paths, and every proof
/// a message carries must hold as a client checks it, against the header it signs.
async fn next(stream: &mut SubscriptionStream) -> Message {
    // Longer than a checkpoint interval, so tests on paused time reach the next checkpoint.
    let response = timeout(CHECKPOINT_INTERVAL * 3, stream.next())
        .await
        .expect("expected a message")
        .expect("expected the stream to stay open")
        .expect("expected no error");
    let Some(Version::V0(v0)) = response.version else {
        panic!("expected a v0 response");
    };
    let header = |proof: Option<&TenderdashBlockProof>| {
        let proof = proof.expect("the proof of the block").clone();
        let (header, _) = proof_parts(&proof).expect("a header");
        header.clone()
    };
    match v0.responses.unwrap() {
        Responses::StateTransition(matched) => {
            let header = header(matched.block_proof.as_ref());
            check_state_transition_match(&header, &matched).expect("a match in its block");
            Message::Match {
                height: matched.block_height,
                tx: matched.state_transition.to_vec(),
            }
        }
        Responses::Checkpoint(checkpoint) => {
            let proved = checkpoint.block_proof.is_some();
            if proved {
                let header = header(checkpoint.block_proof.as_ref());
                check_checkpoint(&header, checkpoint.block_height).expect("its block's proof");
            }
            Message::Checkpoint {
                height: checkpoint.block_height,
                proved,
            }
        }
    }
}

/// A checkpoint at `height`, with the proof of its block: every height but 0 has one.
async fn expect_checkpoint(stream: &mut SubscriptionStream, height: u64) {
    expect_checkpoint_proved(stream, height, height > 0).await;
}

async fn expect_checkpoint_proved(stream: &mut SubscriptionStream, height: u64, proof: bool) {
    match next(stream).await {
        Message::Checkpoint { height: at, proved } => {
            assert_eq!(at, height, "checkpoint height");
            assert_eq!(
                proved, proof,
                "whether the checkpoint at {height} is proved"
            );
        }
        Message::Match { height: at, .. } => panic!("expected a checkpoint, got a match at {at}"),
    }
}

async fn expect_match(stream: &mut SubscriptionStream, height: u64, expected: &[u8]) {
    match next(stream).await {
        Message::Match { height: at, tx } => {
            assert_eq!(at, height, "match height");
            assert_eq!(tx, expected, "matched transition");
        }
        Message::Checkpoint { height: at, .. } => {
            panic!("expected a match, got a checkpoint at {at}")
        }
    }
}

#[tokio::test]
async fn should_replay_history_then_follow_new_blocks_without_gaps() {
    let harness = harness(SubscriptionLimits::default());
    // 45 blocks spanning three meta pages; matches at 3 and 30.
    for height in 1..=45u64 {
        let txs = match height {
            3 => vec![transfer_to(9), transfer_to(7)],
            30 => vec![transfer_to(7)],
            h if h % 2 == 0 => vec![transfer_to(9)],
            _ => vec![],
        };
        harness.commit(txs);
    }
    let mut stream = harness.subscribe(7, Some(2)).await;

    expect_checkpoint(&mut stream, 1).await;
    expect_match(&mut stream, 3, &transfer_to(7)).await;
    expect_checkpoint(&mut stream, 3).await;
    expect_match(&mut stream, 30, &transfer_to(7)).await;
    expect_checkpoint(&mut stream, 30).await;

    let height = harness.commit(vec![transfer_to(9), transfer_to(7)]);
    expect_match(&mut stream, height, &transfer_to(7)).await;
    expect_checkpoint(&mut stream, height).await;
}

/// A serialized credit transfer from identity 1 to identity `recipient`.
fn credit_transfer_to(recipient: u8) -> Vec<u8> {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            recipient_id: Identifier::from([recipient; 32]),
            amount: 1000,
            ..Default::default()
        },
    ))
    .serialize_to_bytes()
    .unwrap()
}

/// A serialized top-up of identity `identity` from an asset lock.
fn top_up_of(identity: u8) -> Vec<u8> {
    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
        identity_id: Identifier::from([identity; 32]),
        ..Default::default()
    }))
    .serialize_to_bytes()
    .unwrap()
}

#[tokio::test]
async fn should_replay_and_follow_credits_to_a_watched_identity() {
    let harness = harness(SubscriptionLimits::default());
    // Identity 1, also watched, sends every credit transfer: a recipient filter does not match
    // a sender, nor the top-up of 9 or the address transfer to address 7.
    harness.commit(vec![credit_transfer_to(9)]);
    harness.commit(vec![credit_transfer_to(7)]);
    harness.commit(vec![top_up_of(9), top_up_of(7)]);
    harness.commit(vec![transfer_to(7)]);
    let filters = ResolvedFilters::resolve(
        vec![StateTransitionFilter::Identities {
            identity_ids: vec![Identifier::from([7; 32]), Identifier::from([1; 32])],
            role: Role::Recipient,
        }],
        |_| None,
        PlatformVersion::latest(),
    )
    .unwrap();
    let mut stream = harness
        .service
        .start(harness.service.admit(None).unwrap(), filters, Some(1))
        .await
        .unwrap();

    expect_checkpoint(&mut stream, 0).await;
    expect_match(&mut stream, 2, &credit_transfer_to(7)).await;
    expect_checkpoint(&mut stream, 2).await;
    expect_match(&mut stream, 3, &top_up_of(7)).await;
    expect_checkpoint(&mut stream, 3).await;

    let height = harness.commit(vec![top_up_of(9), credit_transfer_to(7)]);
    expect_match(&mut stream, height, &credit_transfer_to(7)).await;
    expect_checkpoint(&mut stream, height).await;
}

/// What a wallet watches to hear of its identity's activity on another device: what the
/// identity signed and what credits it, and nothing it neither signed nor received.
#[tokio::test]
async fn should_replay_and_follow_the_activity_of_a_watched_identity_by_role() {
    let harness = harness(SubscriptionLimits::default());
    // Identity 1 sends every credit transfer.
    harness.commit(vec![top_up_of(9)]);
    harness.commit(vec![credit_transfer_to(9)]);
    harness.commit(vec![top_up_of(1)]);
    let subscribe = |role| {
        let filters = ResolvedFilters::resolve(
            vec![StateTransitionFilter::Identities {
                identity_ids: vec![Identifier::from([1; 32])],
                role,
            }],
            |_| None,
            PlatformVersion::latest(),
        )
        .unwrap();
        harness
            .service
            .start(harness.service.admit(None).unwrap(), filters, Some(1))
    };
    let mut any = subscribe(Role::Any).await.unwrap();
    let mut sender = subscribe(Role::Sender).await.unwrap();

    expect_checkpoint(&mut any, 0).await;
    expect_match(&mut any, 2, &credit_transfer_to(9)).await;
    expect_checkpoint(&mut any, 2).await;
    expect_match(&mut any, 3, &top_up_of(1)).await;
    expect_checkpoint(&mut any, 3).await;

    expect_checkpoint(&mut sender, 0).await;
    expect_match(&mut sender, 2, &credit_transfer_to(9)).await;
    expect_checkpoint(&mut sender, 2).await;

    let height = harness.commit(vec![top_up_of(1), top_up_of(9), credit_transfer_to(7)]);
    expect_match(&mut any, height, &top_up_of(1)).await;
    expect_match(&mut any, height, &credit_transfer_to(7)).await;
    expect_checkpoint(&mut any, height).await;
    // The top-ups at 3 and here are not the identity's own doing.
    expect_match(&mut sender, height, &credit_transfer_to(7)).await;
    expect_checkpoint(&mut sender, height).await;
}

#[tokio::test]
async fn should_start_after_the_tip_when_no_height_is_given() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![transfer_to(7)]);
    let mut stream = harness.subscribe(7, None).await;
    expect_checkpoint(&mut stream, 1).await;
    let height = harness.commit(vec![transfer_to(7)]);
    expect_match(&mut stream, height, &transfer_to(7)).await;
}

/// A checkpoint says every height up to it was scanned. A node asked to start above the
/// block after its tip cannot say that of the heights in between, so it starts at its tip:
/// a client that was given a checkpoint the chain had not reached loses none of the blocks
/// committed since.
#[tokio::test]
async fn should_start_at_the_tip_when_asked_to_start_ahead_of_it() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![]);
    let mut stream = harness.subscribe(7, Some(5)).await;
    expect_checkpoint(&mut stream, 1).await;
    // Heights 2 to 4 are below the start that was asked for, and are scanned all the same.
    for _ in 2..=5 {
        let height = harness.commit(vec![transfer_to(7)]);
        expect_match(&mut stream, height, &transfer_to(7)).await;
        expect_checkpoint(&mut stream, height).await;
    }

    // The block after the tip is where a caught-up client resumes: nothing to hold back.
    let mut stream = harness.subscribe(7, Some(6)).await;
    expect_checkpoint(&mut stream, 5).await;
}

#[tokio::test]
async fn should_send_a_match_sharing_the_cached_transaction_bytes() {
    let harness = harness(SubscriptionLimits::default());
    let height = harness.commit(vec![transfer_to(7)]);
    let mut stream = harness.subscribe(7, Some(height)).await;
    expect_checkpoint(&mut stream, height - 1).await;
    let response = stream.next().await.unwrap().unwrap();
    let Some(Version::V0(SubscribeToEventsResponseV0 {
        responses: Some(Responses::StateTransition(matched)),
    })) = response.version
    else {
        panic!("expected a match");
    };
    let block = harness.blocks.read(height).await.unwrap();
    assert_eq!(
        matched.state_transition.as_ptr(),
        block.txs[0].bytes.as_ptr(),
        "the response shares the cached bytes"
    );
}

#[tokio::test(start_paused = true)]
async fn should_send_checkpoints_while_nothing_matches() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![]);
    let mut stream = harness.subscribe(7, None).await;
    expect_checkpoint(&mut stream, 1).await;
    harness.commit(vec![transfer_to(9)]);
    expect_checkpoint(&mut stream, 2).await;
    expect_checkpoint(&mut stream, 2).await;
}

#[tokio::test]
async fn should_refuse_starts_too_far_behind_or_ahead_of_the_tip() {
    let harness = harness(SubscriptionLimits {
        max_replay_blocks: 10,
        max_blocks_ahead: 5,
        ..Default::default()
    });
    for _ in 0..30 {
        harness.commit(vec![]);
    }
    // Behind the window no node replays the height; ahead of the tip this node lacks it.
    for (from, code) in [
        (5, tonic::Code::OutOfRange),
        (40, tonic::Code::FailedPrecondition),
    ] {
        let error = harness
            .service
            .start(
                harness.service.admit(None).unwrap(),
                recipient_filter(7),
                Some(from),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), code, "from {from}");
    }
}

#[tokio::test]
async fn should_limit_subscriptions_per_source() {
    let harness = harness(SubscriptionLimits {
        max_subscriptions_per_source: 2,
        ..Default::default()
    });
    let source = |ip: &str| Some(SourceKey::from(ip.parse::<IpAddr>().unwrap()));
    let first = harness.service.admit(source("203.0.113.7")).unwrap();
    let _second = harness.service.admit(source("203.0.113.7")).unwrap();
    assert_eq!(
        harness
            .service
            .admit(source("203.0.113.7"))
            .err()
            .unwrap()
            .code(),
        tonic::Code::ResourceExhausted
    );
    // Another source is not affected; a released slot can be reused.
    assert!(harness.service.admit(source("203.0.113.8")).is_ok());
    drop(first);
    assert!(harness.service.admit(source("203.0.113.7")).is_ok());
}

#[tokio::test]
async fn should_end_the_stream_on_a_transaction_this_node_cannot_decode() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![vec![0xff, 0x00, 0x13]]);
    let mut stream = harness.subscribe(7, Some(1)).await;
    expect_checkpoint(&mut stream, 0).await;
    let status = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
}

/// A node starts a stream at its tip when asked to start above it, so the block that ends
/// the stream can be below the height its client holds. The status names that block and
/// tells no height to resume from: a client that followed one would move its place back.
#[tokio::test]
async fn should_name_the_block_that_ends_a_stream_and_no_height_to_resume_from() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![]);
    // The client holds checkpoint 4; this node is at height 1.
    let mut stream = harness.subscribe(7, Some(5)).await;
    expect_checkpoint(&mut stream, 1).await;
    harness.commit(vec![vec![0xff, 0x00, 0x13]]);
    let status = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    assert!(status.message().contains("block 2"), "{status}");
    assert!(!status.message().contains("resume from"), "{status}");
}

/// The first checkpoint of a stream says where it starts. The node proves it when it holds
/// the block there, and sends it without a proof when it does not, below its store's base.
/// Every checkpoint after it is proved.
#[tokio::test]
async fn should_prove_the_opening_checkpoint_where_the_node_holds_its_block() {
    let harness = harness(SubscriptionLimits::default());
    for _ in 0..4 {
        harness.commit(vec![]);
    }
    harness.chain.base.store(3, Ordering::SeqCst);

    let mut stream = harness.subscribe(7, Some(4)).await;
    expect_checkpoint_proved(&mut stream, 3, true).await;

    let mut stream = harness.subscribe(7, Some(3)).await;
    expect_checkpoint_proved(&mut stream, 2, false).await;
    let height = harness.commit(vec![transfer_to(7)]);
    expect_match(&mut stream, height, &transfer_to(7)).await;
    expect_checkpoint_proved(&mut stream, height, true).await;
}

/// A chain without a block has nothing to prove: a stream on it checkpoints at 0 without a
/// proof, and goes on doing so while the chain is quiet.
#[tokio::test(start_paused = true)]
async fn should_checkpoint_a_chain_without_blocks_at_0_without_a_proof() {
    let harness = harness(SubscriptionLimits::default());
    let mut stream = harness.subscribe(7, Some(1)).await;
    expect_checkpoint(&mut stream, 0).await;
    expect_checkpoint(&mut stream, 0).await;
}

/// A match goes out with the proof of its block only if the block's signed header commits to
/// the transaction read. When this node's Tenderdash answers disagree, it sends nothing a
/// client would refuse: the stream ends, and the client resumes on another node.
#[tokio::test]
async fn should_end_the_stream_rather_than_send_a_proof_that_does_not_hold() {
    let harness = harness(SubscriptionLimits::default());
    let height = harness.commit(vec![transfer_to(7)]);
    harness
        .chain
        .commits_of_other_blocks
        .store(true, Ordering::SeqCst);
    let mut stream = harness.subscribe(7, Some(height)).await;
    expect_checkpoint(&mut stream, height - 1).await;
    let status = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert!(
        status.message().contains(&format!("block {height}")),
        "{status}"
    );
}

fn buffered(stream: &SubscriptionStream) -> usize {
    stream.buffer.lock().unwrap().messages.len()
}

#[tokio::test(start_paused = true)]
async fn should_free_a_slow_clients_slot_and_buffer_and_end_its_stream() {
    let harness = harness(SubscriptionLimits {
        max_subscriptions: 1,
        ..Default::default()
    });
    // More matches than the stream buffer holds, and a client that stops reading.
    for _ in 0..100 {
        harness.commit(vec![transfer_to(7)]);
    }
    let mut stream = harness.subscribe(7, Some(1)).await;
    assert!(
        harness.service.admit(None).is_err(),
        "the only slot is taken"
    );

    // Just past the slow-reader deadline, not a second one, the slot is free again.
    sleep(SEND_DEADLINE + Duration::from_secs(5)).await;
    assert!(
        harness.service.admit(None).is_ok(),
        "a slow client's slot is freed at its deadline"
    );

    // What it left buffered is discarded: it resumes from its last received checkpoint.
    let status = stream
        .next()
        .await
        .expect("the stream ends with a status")
        .expect_err("no buffered message is kept");
    assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    assert!(stream.next().await.is_none(), "the status is the last item");
}

#[tokio::test(start_paused = true)]
async fn should_drop_the_buffers_of_stalled_streams_while_replacements_are_admitted() {
    let harness = harness(SubscriptionLimits {
        max_subscriptions: 3,
        ..Default::default()
    });
    for _ in 0..100 {
        harness.commit(vec![transfer_to(7)]);
    }
    // Batches of stalled streams, each opened once the previous batch timed out, all kept open.
    let mut stalled = Vec::new();
    for _ in 0..3 {
        let mut batch = Vec::new();
        for _ in 0..3 {
            batch.push(harness.subscribe(7, Some(1)).await);
        }
        sleep(Duration::from_secs(1)).await;
        for stream in &batch {
            assert_eq!(buffered(stream), STREAM_BUFFER, "the buffer is full");
        }
        sleep(SEND_DEADLINE + Duration::from_secs(5)).await;
        stalled.extend(batch);
        for stream in &stalled {
            assert_eq!(buffered(stream), 0, "a stalled stream keeps no messages");
        }
    }
    for mut stream in stalled {
        let status = stream.next().await.unwrap().unwrap_err();
        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    }
}

#[tokio::test(start_paused = true)]
async fn should_hold_a_failed_streams_slot_until_its_buffer_is_read_or_discarded() {
    let harness = harness(SubscriptionLimits {
        max_subscriptions_per_source: 2,
        ..Default::default()
    });
    // A match, then a height this node cannot decode, which ends every scan.
    harness.commit(vec![transfer_to(7)]);
    harness.commit(vec![vec![0xff, 0x00, 0x13]]);
    let source = Some(SourceKey::from("203.0.113.7".parse::<IpAddr>().unwrap()));
    let subscribe = || harness.subscribe_from(source);

    // Failed streams nobody reads keep their slots until the deadline, then lose their buffers.
    let stalled = [subscribe().await.unwrap(), subscribe().await.unwrap()];
    sleep(Duration::from_secs(1)).await;
    for stream in &stalled {
        assert_eq!(buffered(stream), 3, "checkpoint, match, checkpoint");
    }
    assert_eq!(
        harness.service.admit(source).err().unwrap().code(),
        tonic::Code::ResourceExhausted,
        "a failed stream keeps its slot while its buffer may still be read"
    );
    sleep(SEND_DEADLINE).await;
    for stream in &stalled {
        assert_eq!(buffered(stream), 0, "an unread buffer is discarded");
    }
    for mut stream in stalled {
        let status = stream.next().await.unwrap().unwrap_err();
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    }

    // A client that reads gets what was buffered, then the failure, then its slot back.
    let mut readers = [subscribe().await.unwrap(), subscribe().await.unwrap()];
    for stream in &mut readers {
        expect_checkpoint(stream, 0).await;
        expect_match(stream, 1, &transfer_to(7)).await;
        expect_checkpoint(stream, 1).await;
        let status = stream.next().await.unwrap().unwrap_err();
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        assert!(stream.next().await.is_none(), "the status is the last item");
    }
    assert!(subscribe().await.is_ok(), "the readers' slots are free");
}

/// A stream that opens before the tip is known asks Tenderdash for it, one such call at a
/// time. After a restart many clients open at once, and the ones still waiting their turn
/// when the tracker publishes the tip take it from there, instead of each asking in turn
/// and the last of them running out of time.
#[tokio::test(start_paused = true)]
async fn should_open_with_the_tip_the_tracker_publishes_while_its_own_read_waits() {
    let harness = harness(SubscriptionLimits::default());
    // Stored but not published: the tip watch is still 0.
    let height = harness.chain.push(vec![]);
    let slow = harness.chain.status_gate.lock().await;

    let opening = harness.subscribe(7, None);
    tokio::pin!(opening);
    assert!(
        timeout(Duration::from_secs(1), &mut opening).await.is_err(),
        "Tenderdash has not said how high its chain is"
    );
    harness.tip.send_replace(readable(height));
    let mut stream = timeout(Duration::from_secs(1), &mut opening)
        .await
        .expect("opens with the published tip");
    expect_checkpoint(&mut stream, height).await;
    drop(slow);
}

#[tokio::test]
async fn should_start_a_live_subscription_below_a_tip_whose_results_are_not_saved() {
    let harness = harness(SubscriptionLimits::default());
    // Stored but not published: the tip watch is still 0.
    harness.chain.push(vec![]);
    let withheld = harness.chain.push(vec![transfer_to(7)]);
    *harness.chain.results_withheld.lock().unwrap() = Some(withheld);
    let mut stream = harness.subscribe(7, None).await;
    expect_checkpoint(&mut stream, withheld - 1).await;

    *harness.chain.results_withheld.lock().unwrap() = None;
    harness.tip.send_replace(readable(withheld));
    expect_match(&mut stream, withheld, &transfer_to(7)).await;
    expect_checkpoint(&mut stream, withheld).await;
}

#[tokio::test(start_paused = true)]
async fn should_not_pin_decoded_blocks_while_waiting_on_a_stalled_reader() {
    let harness = harness(SubscriptionLimits::default());
    // Several matches a block, many blocks: far more than the stream buffer holds.
    for _ in 0..40 {
        harness.commit(vec![transfer_to(7), transfer_to(7), transfer_to(7)]);
    }
    let _stalled = harness.subscribe(7, Some(1)).await;
    // On paused time this returns only once the scan is blocked on the full buffer.
    sleep(Duration::from_secs(1)).await;

    for height in 1..=40 {
        let block = harness.blocks.read(height).await.unwrap();
        // Held by the cache and by this test only, never by the stalled scan.
        assert!(
            Arc::strong_count(&block) <= 2,
            "block {height} is pinned by {} owners",
            Arc::strong_count(&block)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn should_free_the_slots_of_dropped_streams_whose_reads_are_queued() {
    let harness = harness(SubscriptionLimits {
        max_subscriptions: 4,
        ..Default::default()
    });
    for _ in 0..25 {
        harness.commit(vec![transfer_to(7)]);
    }
    // Heights 1-20 have their metas cached; 21-25 do not.
    harness.blocks.meta_page(1, 25).await.unwrap();
    // Every fetch permit is taken by a read held at the gate.
    let gate = harness.chain.read_gate.lock().await;
    let held: Vec<_> = (1..=MAX_CONCURRENT_FETCHES as u64)
        .map(|height| {
            let blocks = harness.blocks.clone();
            tokio::spawn(async move { blocks.read(height).await })
        })
        .collect();
    sleep(Duration::from_secs(1)).await;

    // Two scans queue for block 9, two for the metas of 21-25.
    let mut streams = Vec::new();
    for from in [9, 9, 21, 21] {
        streams.push(harness.subscribe(7, Some(from)).await);
    }
    sleep(Duration::from_secs(1)).await;
    assert!(harness.service.admit(None).is_err(), "every slot is taken");

    drop(streams);
    sleep(Duration::from_secs(1)).await;
    let admissions: Vec<_> = (0..4).map(|_| harness.service.admit(None)).collect();
    assert!(
        admissions.iter().all(Result::is_ok),
        "dropped streams free their slots while their reads are queued"
    );
    assert_eq!(harness.chain.block_reads.load(Ordering::SeqCst), 0);

    drop(gate);
    for read in held {
        read.await.unwrap().unwrap();
    }
    sleep(Duration::from_secs(1)).await;
    assert_eq!(
        harness.chain.block_reads.load(Ordering::SeqCst),
        MAX_CONCURRENT_FETCHES,
        "no read runs for a dropped stream"
    );
}

/// A scan waits for its turn to match a block, then for the block. Both waits are one wait
/// to its client: the scans that hold the turns are waiting on the same stalled read, and
/// the one queued behind them must give up with them, not start waiting again after them.
#[tokio::test(start_paused = true)]
async fn should_give_up_a_read_on_time_when_it_queued_for_its_turn_to_match() {
    let harness = harness(SubscriptionLimits::default());
    harness.commit(vec![transfer_to(7)]);
    let stalled = harness.chain.read_gate.lock().await;

    // One more scan than there are turns, all at the one block Tenderdash does not answer for.
    let mut streams = Vec::new();
    for _ in 0..=MAX_CONCURRENT_MATCHES {
        let mut stream = harness.subscribe(7, Some(1)).await;
        expect_checkpoint(&mut stream, 0).await;
        streams.push(stream);
    }
    let started = Instant::now();
    for mut stream in streams {
        let status = stream
            .next()
            .await
            .expect("the stream ends with a status")
            .expect_err("the block cannot be read");
        assert_eq!(status.code(), tonic::Code::Unavailable);
        // The block is named; where to resume is the client's to know.
        assert!(status.message().contains("block 1"), "{status}");
        assert!(!status.message().contains("resume from"), "{status}");
    }
    assert_eq!(started.elapsed(), BLOCK_READ_TIMEOUT);
    drop(stalled);
}

#[tokio::test]
async fn should_bound_concurrent_tenderdash_fetches() {
    let harness = harness(SubscriptionLimits::default());
    for _ in 0..MAX_CONCURRENT_FETCHES * 3 {
        harness.commit(vec![transfer_to(7)]);
    }
    let tip = harness.chain.blocks.lock().unwrap().len() as u64;
    // Block reads, readiness probes and metas pages all share the budget.
    let reads = (1..=tip).map(|height| harness.blocks.read(height).map(|read| read.map(drop)));
    let probes = (1..=tip).map(|height| harness.blocks.results_saved(height).boxed());
    let tips = (1..=tip).map(|_| {
        harness
            .blocks
            .latest_height()
            .map(|tip| tip.map(drop))
            .boxed()
    });
    let pages = (1..=tip).step_by(20).map(|height| {
        harness
            .blocks
            .meta_page(height, tip)
            .map(|page| page.map(drop))
            .boxed()
    });
    let calls = reads
        .map(|read| read.boxed())
        .chain(probes)
        .chain(tips)
        .chain(pages);
    for call in futures::future::join_all(calls).await {
        call.unwrap();
    }
    assert_eq!(
        harness.chain.max_reads_in_flight.load(Ordering::SeqCst),
        MAX_CONCURRENT_FETCHES
    );
}

#[tokio::test(start_paused = true)]
async fn should_publish_a_tip_only_once_its_results_are_saved() {
    let chain = Arc::new(FakeChain::default());
    chain.push(vec![]);
    let withheld = chain.push(vec![transfer_to(7)]);
    *chain.results_withheld.lock().unwrap() = Some(withheld);
    let (tip, mut tip_receiver) = watch::channel(Tip::default());
    let (events, new_blocks) = broadcast::channel(4);
    tokio::spawn(SubscriptionService::track_tip(
        Arc::new(BlockSource::new(chain.clone())),
        tip,
        new_blocks,
    ));

    sleep(Duration::from_secs(1)).await;
    assert_eq!(
        tip_receiver.borrow_and_update().height,
        withheld - 1,
        "height 2 has no results yet; the height before it does"
    );

    // A new-block event publishes it as soon as its results are saved.
    *chain.results_withheld.lock().unwrap() = None;
    events.send(()).unwrap();
    timeout(Duration::from_secs(1), tip_receiver.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tip_receiver.borrow_and_update().height, withheld);

    // Blocks faster than their results: each event still advances the tip to the height
    // before the newest.
    for _ in 0..3 {
        chain.push(vec![]);
        let newest = chain.push(vec![]);
        *chain.results_withheld.lock().unwrap() = Some(newest);
        events.send(()).unwrap();
        timeout(Duration::from_secs(1), tip_receiver.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tip_receiver.borrow_and_update().height, newest - 1);
    }

    // Without events, the poll still advances the tip.
    *chain.results_withheld.lock().unwrap() = None;
    drop(events);
    sleep(Duration::from_secs(1)).await;
    tip_receiver.borrow_and_update();
    let height = chain.push(vec![]);
    timeout(TIP_POLL_INTERVAL * 2, tip_receiver.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tip_receiver.borrow().height, height);
}

/// A chain where nothing happens and a node that cannot read its chain look the same from
/// the published height: it does not move. While the node reads its tip, a caught-up
/// stream keeps saying so with checkpoints. Once it has failed to for the deadline, the
/// stream ends and new ones are refused, until the tip is read again.
#[tokio::test(start_paused = true)]
async fn should_end_caught_up_streams_once_the_tip_cannot_be_read() {
    let chain = Arc::new(FakeChain::default());
    let height = chain.push(vec![]);
    let blocks = Arc::new(BlockSource::new(chain.clone()));
    let (tip, tip_receiver) = watch::channel(Tip::default());
    let (_events, new_blocks) = broadcast::channel::<()>(4);
    tokio::spawn(SubscriptionService::track_tip(
        blocks.clone(),
        tip,
        new_blocks,
    ));
    let service =
        SubscriptionService::new(blocks, tip_receiver.clone(), SubscriptionLimits::default());
    let subscribe = || async {
        let admission = service.admit(None).unwrap();
        service.start(admission, recipient_filter(7), None).await
    };

    // A quiet chain: the tip is read at one height for far longer than the deadline.
    let mut stream = subscribe().await.unwrap();
    for _ in 0..12 {
        expect_checkpoint(&mut stream, height).await;
    }
    assert_eq!(*tip_receiver.borrow(), readable(height));

    // Tenderdash stops answering. The stream ends within the deadline and a poll.
    chain.unreachable.store(true, Ordering::SeqCst);
    let failing_since = Instant::now();
    let status = loop {
        match stream.next().await.expect("the stream ends with a status") {
            Ok(_) => {}
            Err(status) => break status,
        }
    };
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert!(status.message().contains("chain tip"), "{status}");
    let ended_after = failing_since.elapsed();
    assert!(
        ended_after >= TIP_FAILURE_DEADLINE
            && ended_after <= TIP_FAILURE_DEADLINE + TIP_POLL_INTERVAL * 2,
        "{ended_after:?}"
    );
    assert_eq!(
        subscribe().await.unwrap_err().code(),
        tonic::Code::Unavailable
    );

    // It answers again: the next poll reads the tip, and streams are served.
    chain.unreachable.store(false, Ordering::SeqCst);
    sleep(TIP_POLL_INTERVAL * 2).await;
    let mut stream = subscribe().await.unwrap();
    expect_checkpoint(&mut stream, height).await;
}

#[tokio::test]
async fn should_keep_a_two_mib_block_cached() {
    let harness = harness(SubscriptionLimits::default());
    let height = harness.commit(vec![vec![0u8; 1024]; 2048]);
    let reads = || harness.chain.block_reads.load(Ordering::SeqCst);

    harness.blocks.read(height).await.unwrap();
    assert_eq!(reads(), 1);
    // Read again after the first load completed: served from the cache.
    harness.blocks.read(height).await.unwrap();
    assert_eq!(reads(), 1, "the block was kept");
}
