//! Opens a wallet on a live network, syncs the shielded pool and prints what it finds.
//!
//! It performs real network requests, so it is an example and never a test:
//!
//! ```text
//! cargo run -p shielded-wallet-ffi --features live-example --example live_sync -- testnet /tmp/state
//! ```
//!
//! `SHIELDED_MNEMONIC` names the wallet; without it the example opens a new, empty one.

use std::thread::sleep;
use std::time::{Duration, Instant};

use dashshielded::{
    derive_shielded_address, initialize, platform_receive_address, poll, set_document_directory,
    start_sync, stop,
};
use key_wallet::{Language, Mnemonic};

const ALIAS: &str = "live";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args().skip(1);
    let network = args.next().unwrap_or_else(|| "testnet".to_string());
    let directory = args
        .next()
        .ok_or("usage: live_sync <network> <state directory>")?;
    let mnemonic = match std::env::var("SHIELDED_MNEMONIC") {
        Ok(phrase) => phrase,
        Err(_) => Mnemonic::generate(12, Language::English)?
            .phrase()
            .to_string(),
    };

    set_document_directory(directory)?;
    let started = Instant::now();
    initialize(mnemonic, 0, ALIAS.into(), network, String::new(), 0)?;
    println!("opened in {:?}", started.elapsed());
    println!(
        "shielded address: {}",
        derive_shielded_address(ALIAS.into())?.shielded_address
    );
    println!(
        "platform address: {}",
        platform_receive_address(ALIAS.into(), 0)?
    );

    start_sync(ALIAS.into())?;
    loop {
        let state = poll(ALIAS.into())?;
        println!(
            "{:>6.1?} {} {:.0}% height {} balance {} entries {}",
            started.elapsed(),
            state.status,
            state.scan_progress,
            state.network_block_height,
            state.available_credits,
            state.transactions.len()
        );
        if state.status != "SYNCING" {
            break;
        }
        sleep(Duration::from_secs(2));
    }
    println!("{}", stop(ALIAS.into())?);
    Ok(())
}
