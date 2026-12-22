//! A node that knows many addresses and nothing else, for others to begin with.

use std::io;
use std::time::Duration;

use platform_consensus_p2p::{Event, NodeInfo, NodeKey, RouterBuilder, RouterSettings};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::services::{address_channel, run_addresses};

/// Runs a seed. A peer has to go after its `longest_visit`, so that all get their turn.
pub async fn run_seed(
    key: NodeKey,
    info: NodeInfo,
    settings: RouterSettings,
    longest_visit: Option<Duration>,
    listener: TcpListener,
) -> io::Result<()> {
    let mut builder = RouterBuilder::new(key, info, settings);
    let mut events = builder.open(vec![address_channel()], 128);
    let router = builder.build();
    let (sender, passed_on) = mpsc::channel(128);
    let watch = async {
        while let Some(event) = events.recv().await {
            if let (Event::Up(peer), Some(visit)) = (&event, longest_visit) {
                let peer = peer.clone();
                tokio::spawn(async move {
                    sleep(visit).await;
                    peer.part();
                });
            }
            if sender.send(event).await.is_err() {
                break;
            }
        }
        Ok(())
    };
    tokio::select! {
        () = router.clone().run(Some(listener)) => Ok(()),
        result = run_addresses(router.clone(), passed_on) => result,
        result = watch => result,
    }
}
