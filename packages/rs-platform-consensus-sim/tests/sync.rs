//! Fetches testnet's first blocks from peers that are slow, forgetful or lying.

use std::path::Path;
use std::sync::Arc;

use platform_consensus::proto::blocksync::{BlockResponse, StatusResponse};
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::{Block, Commit, PartSet};
use platform_consensus_node::{BlockSync, MemoryDatabase, Store, SyncState, SyncWire};
use platform_consensus_sim::corpus;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn stored(blocks: usize) -> Store {
    let files = corpus::files(Path::new(FIXTURES)).expect("fixtures");
    let store = Store::new(Arc::new(MemoryDatabase::default()));
    for record in corpus::read(&files[0])
        .expect("records")
        .iter()
        .take(blocks)
    {
        let block = Block::decode(&record.block).expect("a block");
        let commit = Commit::decode(&record.commit).expect("a commit");
        let parts = PartSet::from_bytes(&record.block);
        store.save_block(&block, &parts, &commit).expect("it saves");
    }
    store
}

#[derive(Default)]
struct Sent {
    /// The peer, the request ID, whether it is an answer, and the message.
    messages: Vec<(u64, String, bool, Sum)>,
    condemned: Vec<u64>,
}

impl SyncWire for Sent {
    fn ask(&mut self, peer: u64, request_id: &str, message: Sum) -> bool {
        self.messages
            .push((peer, request_id.to_string(), false, message));
        true
    }

    fn answer(&mut self, peer: u64, request_id: &str, message: Sum) {
        self.messages
            .push((peer, request_id.to_string(), true, message));
    }

    fn condemn(&mut self, peer: u64, _: &str) {
        self.condemned.push(peer);
    }
}

const OWN: u64 = 1;

/// Lets a node fetch from others until it is done. Gives the blocks it applied, the peers it
/// condemned and how it ended.
fn fetch(
    peers: &mut [BlockSync],
    mut change: impl FnMut(u64, &mut Sum) -> bool,
    is_good: impl Fn(&[u8]) -> bool,
) -> (Vec<i64>, Vec<u64>, SyncState) {
    let mut sync = BlockSync::new(stored(0), Some(1), 0);
    let (mut applied, mut condemned) = (Vec::new(), Vec::new());
    let mut wire = Sent::default();
    for number in 0..peers.len() as u64 {
        sync.peer_up(number, &mut wire).expect("no damage");
    }
    let mut now = 0;
    while sync.state(now) == SyncState::Behind {
        now += 100;
        sync.tick(now, &mut wire);
        for (peer, id, is_answer, message) in std::mem::take(&mut wire.messages) {
            if is_answer || condemned.contains(&peer) {
                continue;
            }
            let mut answers = Sent::default();
            peers[peer as usize]
                .receive(OWN, Some(&id), None, message, &mut answers)
                .expect("no damage");
            for (_, id, _, mut answer) in answers.messages {
                if change(peer, &mut answer) {
                    sync.receive(peer, None, Some(&id), answer, &mut wire)
                        .expect("no damage");
                }
            }
        }
        while let Some(block) = sync.next_block() {
            if is_good(&block.block) {
                applied.push(block.height);
                sync.applied(now);
            } else {
                sync.refused("a bad block");
            }
        }
        for peer in std::mem::take(&mut wire.condemned) {
            sync.peer_down(peer);
            condemned.push(peer);
        }
    }
    (applied, condemned, sync.state(now))
}

fn serving(blocks: usize) -> BlockSync {
    let mut sync = BlockSync::new(stored(blocks), None, 0);
    sync.peer_up(OWN, &mut Sent::default()).expect("no damage");
    sync
}

#[test]
fn should_fetch_all_blocks_in_order() {
    let mut peers = [serving(12), serving(5)];
    let (applied, condemned, state) = fetch(&mut peers, |_, _| true, |_| true);
    assert_eq!(applied, (1..=12).collect::<Vec<_>>());
    assert_eq!((condemned, state), (Vec::new(), SyncState::CaughtUp));
}

#[test]
fn should_ask_others_when_a_peer_is_silent_or_lies() {
    let mut peers = [serving(12), serving(12), serving(12), serving(0)];
    let change = |peer, answer: &mut Sum| match (peer, answer) {
        // It has all blocks and gives none.
        (0, Sum::BlockResponse(_)) => false,
        (1, Sum::BlockResponse(BlockResponse { block, .. })) => {
            *block = b"nonsense".to_vec();
            true
        }
        // It claims blocks that it says it lacks when asked.
        (3, Sum::StatusResponse(StatusResponse { height, base })) => {
            (*base, *height) = (1, 12);
            true
        }
        _ => true,
    };
    let (applied, condemned, state) =
        fetch(&mut peers, change, |block| Block::decode(block).is_ok());
    assert_eq!(applied, (1..=12).collect::<Vec<_>>());
    assert!(condemned.contains(&0) && condemned.contains(&1));
    assert!(!condemned.contains(&2));
    assert_eq!(state, SyncState::CaughtUp);
}

#[test]
fn should_give_up_when_nobody_has_the_next_block() {
    let mut peers = [serving(12)];
    let change = |_, answer: &mut Sum| {
        if let Sum::StatusResponse(status) = answer {
            // The first blocks are pruned.
            status.base = 4;
        }
        true
    };
    let (applied, _, state) = fetch(&mut peers, change, |_| true);
    assert_eq!((applied, state), (Vec::new(), SyncState::Stalled));
}
