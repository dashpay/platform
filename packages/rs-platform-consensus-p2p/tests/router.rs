//! Routers that talk to each other over local connections.

use std::time::Duration;

use platform_consensus::proto::mempool::Txs;
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus_p2p::{
    Channel, Event, Letter, NodeAddress, NodeId, NodeInfo, NodeKey, Peer, PeerSettings, Router,
    RouterBuilder, RouterSettings, Sent, P2P_VERSION,
};
use tokio::net::TcpListener;
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const CHANNEL: u8 = 0x30;

struct Node {
    router: Router,
    events: Receiver<Event>,
    address: NodeAddress,
    task: JoinHandle<()>,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start(number: u8, network: &str, peers: PeerSettings) -> Node {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let key = NodeKey::from_secret(&[number; 32]);
    let address = NodeAddress {
        id: key.id(),
        host: "127.0.0.1".to_string(),
        port,
    };
    let info = NodeInfo {
        id: key.id(),
        p2p_version: P2P_VERSION,
        block_version: 14,
        app_version: 1,
        listen_address: format!("tcp://127.0.0.1:{port}"),
        network: network.to_string(),
        version: "3.0.0-dev.1".to_string(),
        channels: Vec::new(),
        moniker: format!("node {number}"),
        pro_tx_hash: vec![number; 32],
        rpc_address: String::new(),
    };
    let settings = RouterSettings {
        peers,
        ..RouterSettings::default()
    };
    let mut builder = RouterBuilder::new(key, info, settings);
    let channel = Channel {
        id: CHANNEL,
        priority: 1,
        send_capacity: 2,
        max_message: 100_000,
    };
    let events = builder.open(vec![channel], 16);
    let router = builder.build();
    let task = tokio::spawn(router.clone().run(Some(listener)));
    Node {
        router,
        events,
        address,
        task,
    }
}

fn call(address: &NodeAddress) -> PeerSettings {
    PeerSettings {
        persistent: vec![address.clone()],
        ..PeerSettings::default()
    }
}

impl Node {
    async fn next(&mut self) -> Event {
        timeout(Duration::from_secs(10), self.events.recv())
            .await
            .expect("something happens")
            .expect("the router is there")
    }

    async fn up(&mut self) -> Peer {
        match self.next().await {
            Event::Up(peer) => peer,
            event => panic!("a peer connects first, not {event:?}"),
        }
    }

    async fn down(&mut self) -> NodeId {
        match self.next().await {
            Event::Down(peer) => peer.id(),
            event => panic!("the peer leaves, not {event:?}"),
        }
    }

    async fn message(&mut self) -> Vec<Vec<u8>> {
        match self.next().await {
            Event::Message { message, .. } => match message.body {
                Sum::MempoolTxs(message) => message.txs,
                other => panic!("transactions come, not {other:?}"),
            },
            event => panic!("a message comes, not {event:?}"),
        }
    }
}

fn transactions(txs: Vec<Vec<u8>>) -> Sum {
    Sum::MempoolTxs(Txs {
        txs,
        witnesses: Vec::new(),
    })
}

#[tokio::test]
async fn should_carry_messages_both_ways() {
    let mut one = start(1, "chain", PeerSettings::default()).await;
    let mut other = start(2, "chain", call(&one.address)).await;
    let to_other = one.up().await;
    let to_one = other.up().await;
    assert_eq!(to_other.id(), other.router.id());
    assert_eq!(to_other.info().moniker, "node 2");
    assert_eq!(to_one.info().pro_tx_hash, vec![1; 32]);

    // Longer than a packet and a frame, and nothing at all.
    let long: Vec<u8> = (0..90_000_u32).map(|number| number as u8).collect();
    assert_eq!(
        to_one.send(CHANNEL, transactions(vec![long.clone()])).await,
        Sent::Queued
    );
    assert_eq!(one.message().await, [long]);
    assert_eq!(
        to_other.try_send(CHANNEL, transactions(Vec::new())),
        Sent::Queued
    );
    assert_eq!(other.message().await, Vec::<Vec<u8>>::new());
    let request = Letter::request(transactions(Vec::new()));
    let id = request.request_id.clone().expect("an ID");
    to_one.try_send(CHANNEL, Letter::response("theirs", request.body.clone()));
    to_one.try_send(CHANNEL, request);
    for (request_id, response_id) in [(None, Some("theirs")), (Some(id), None)] {
        let Event::Message { message, .. } = one.next().await else {
            panic!("a message comes");
        };
        assert_eq!(message.response_id.as_deref(), response_id);
        assert!(request_id.is_none() || request_id == message.request_id);
    }
    assert_eq!(
        to_one.try_send(0x99, transactions(Vec::new())),
        Sent::Nowhere
    );
}

#[tokio::test]
async fn should_drop_a_peer_that_sends_too_much() {
    let mut one = start(1, "chain", PeerSettings::default()).await;
    let mut other = start(2, "chain", call(&one.address)).await;
    one.up().await;
    let to_one = other.up().await;
    to_one
        .send(CHANNEL, transactions(vec![vec![0; 100_001]]))
        .await;
    assert_eq!(one.down().await, other.router.id());
    assert_eq!(other.down().await, one.router.id());
    assert_eq!(
        to_one.try_send(CHANNEL, transactions(Vec::new())),
        Sent::Nowhere
    );
    // It is a persistent peer, so there is a new connection.
    let again = other.up().await;
    assert_ne!(again, to_one);
}

#[tokio::test]
async fn should_not_talk_to_another_chain_or_the_wrong_node() {
    let mut one = start(1, "chain", PeerSettings::default()).await;
    let other = start(2, "another chain", call(&one.address)).await;
    let wrong = NodeAddress {
        id: NodeId([7; 20]),
        ..one.address.clone()
    };
    let third = start(3, "chain", call(&wrong)).await;
    // The node that is called cannot know that the third one looks for another, and may see it
    // come and go.
    let until = sleep(Duration::from_millis(1500));
    tokio::pin!(until);
    loop {
        let event = tokio::select! {
            () = &mut until => break,
            event = one.events.recv() => event.expect("the router is there"),
        };
        let (Event::Up(peer) | Event::Down(peer)) = event else {
            panic!("no message comes, not {event:?}");
        };
        assert_eq!(peer.id(), third.router.id());
    }
    assert!(other.router.connected().is_empty() && third.router.connected().is_empty());
}

#[tokio::test]
async fn should_hold_a_peer_up_instead_of_dropping_messages() {
    let mut one = start(1, "chain", PeerSettings::default()).await;
    let mut other = start(2, "chain", call(&one.address)).await;
    let to_other = one.up().await;
    other.up().await;
    // More than all queues in between hold.
    let count: u32 = 400;
    let sender = tokio::spawn(async move {
        for number in 0..count {
            let message = transactions(vec![number.to_le_bytes().to_vec(), vec![0; 20_000]]);
            assert_eq!(to_other.send(CHANNEL, message).await, Sent::Queued);
        }
    });
    for number in 0..count {
        assert_eq!(other.message().await[0], number.to_le_bytes());
    }
    sender.await.expect("all are sent");
}

#[tokio::test]
async fn should_hold_up_a_peer_whose_messages_wait() {
    let mut one = start(1, "chain", PeerSettings::default()).await;
    let mut other = start(2, "chain", call(&one.address)).await;
    one.up().await;
    let to_one = other.up().await;
    let sender = tokio::spawn(async move {
        for _ in 0..40 {
            to_one
                .send(CHANNEL, transactions(vec![vec![7; 99_000]]))
                .await;
        }
    });
    let mut waiting = Vec::new();
    while let Ok(Some(event)) = timeout(Duration::from_secs(5), one.events.recv()).await {
        waiting.push(event);
    }
    assert_eq!(waiting.len(), (2 << 20) / 99_010);
    // Every message comes once the ones before it are dealt with.
    let waited = waiting.len();
    drop(waiting);
    for _ in waited..40 {
        one.message().await;
    }
    sender.await.expect("it ends");
}
