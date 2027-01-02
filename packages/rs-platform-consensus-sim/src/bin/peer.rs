//! Connects to a node over the peer-to-peer protocol and shows what it answers.

use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use platform_consensus::proto::blocksync::{BlockRequest, StatusRequest};
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::{Block, Commit};
use platform_consensus_p2p::{
    Channel, Event, Letter, NodeAddress, NodeInfo, NodeKey, PeerSettings, RouterBuilder,
    RouterSettings, P2P_VERSION,
};
use tokio::time::{timeout, Instant};

const BLOCK_SYNC: u8 = 0x40;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// The node, as `<node ID>@<host>:<port>`.
    address: NodeAddress,
    /// The chain it is on.
    #[arg(long)]
    network: String,
    /// The version of the block protocol.
    #[arg(long, default_value_t = 14)]
    block_version: u64,
    /// The first block to ask for.
    #[arg(long, default_value_t = 1)]
    height: i64,
    /// The number of blocks to ask for.
    #[arg(long, default_value_t = 100)]
    blocks: i64,
}

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn Error>> {
    let arguments = Arguments::parse();
    let key = NodeKey::generate();
    let info = NodeInfo {
        id: key.id(),
        p2p_version: P2P_VERSION,
        block_version: arguments.block_version,
        app_version: 0,
        listen_address: "tcp://127.0.0.1:1".to_string(),
        network: arguments.network.clone(),
        version: "3.0.0-dev.1".to_string(),
        channels: Vec::new(),
        moniker: "platform-consensus".to_string(),
        pro_tx_hash: Vec::new(),
        rpc_address: String::new(),
    };
    let peers = PeerSettings {
        persistent: vec![arguments.address.clone()],
        ..PeerSettings::default()
    };
    let mut builder = RouterBuilder::new(
        key,
        info,
        RouterSettings {
            peers,
            ..RouterSettings::default()
        },
    );
    let channel = Channel {
        id: BLOCK_SYNC,
        priority: 6,
        send_capacity: 100,
        max_message: 104_857_600,
    };
    let mut events = builder.open(vec![channel], 16);
    let router = tokio::spawn(builder.build().run(None));

    let last = arguments.height + arguments.blocks - 1;
    let (mut next, mut bytes) = (arguments.height, 0);
    let start = Instant::now();
    while next <= last {
        match timeout(Duration::from_secs(30), events.recv()).await? {
            Some(Event::Up(peer)) => {
                println!("connected: {:?}", peer.info());
                peer.send(
                    BLOCK_SYNC,
                    Letter::request(Sum::StatusRequest(StatusRequest {})),
                )
                .await;
                let request = BlockRequest { height: next };
                peer.send(BLOCK_SYNC, Letter::request(Sum::BlockRequest(request)))
                    .await;
            }
            Some(Event::Message { from, message, .. }) => match message.body {
                Sum::StatusResponse(status) => println!("status: {status:?}"),
                Sum::StatusRequest(_) => {}
                Sum::BlockResponse(response) => {
                    let block = Block::decode(&response.block)?;
                    let commit = response.commit.ok_or("no commit")?;
                    let commit = Commit::from_proto(&commit)?;
                    if block.height() != next || commit.block_id != block.id {
                        return Err(format!("another block than {next}").into());
                    }
                    bytes += response.block.len();
                    next += 1;
                    if next <= last {
                        let request = BlockRequest { height: next };
                        from.send(BLOCK_SYNC, Letter::request(Sum::BlockRequest(request)))
                            .await;
                    }
                }
                other => println!("something else: {other:?}"),
            },
            Some(Event::Down(_)) | None => return Err("the node hung up".into()),
        }
    }
    router.abort();
    let seconds = start.elapsed().as_secs_f64();
    println!(
        "{} blocks, {bytes} bytes in {seconds:.1} s",
        arguments.blocks
    );
    Ok(ExitCode::SUCCESS)
}
