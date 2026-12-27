//! Opens a wallet on a live network, syncs the shielded pool, and optionally spends from it.
//!
//! It performs real network requests and, with a spend, moves real value, so it is an example
//! and never a test:
//!
//! ```text
//! cargo run --release -p shielded-wallet-ffi --features live-example --example live_wallet -- \
//!     testnet /tmp/shielded-state [transfer <credits> | unshield <credits> | withdraw <credits> <core address>]
//! ```
//!
//! `SHIELDED_MNEMONIC` names the wallet. The example never makes one up: it prints an address that
//! someone could pay, and only a kept mnemonic can spend what arrives there. A transfer pays the wallet's own shielded address and an unshield its own Platform address, so
//! both cost only their fee.

use std::error::Error;
use std::thread::sleep;
use std::time::{Duration, Instant};

use dashshielded::{
    create_transfer, derive_shielded_address, host_abandon, host_new, initialize,
    platform_receive_address, poll, propose_transfer, set_document_directory, shielded_withdraw,
    start_sync, stop, unshield, Poll, Spend,
};
use key_wallet::{Language, Mnemonic};
use zeroize::Zeroizing;

const ALIAS: &str = "live";

fn alias() -> String {
    ALIAS.to_string()
}

/// Poll until the wallet is no longer syncing, printing each state.
fn wait_for_sync(old: u64, started: Instant) -> Result<Poll, Box<dyn Error>> {
    loop {
        let state = poll(old, Ok(alias()))?;
        println!(
            "{:>6.1?} {} {:.0}% height {} balance {} entries {}",
            started.elapsed(),
            state.status,
            state.scan_progress,
            state.network_block_height,
            state.available_credits,
            state.transactions.len()
        );
        match state.status.as_str() {
            "SYNCED" => return Ok(state),
            "SYNCING" => {}
            other => return Err(format!("the sync ended as {other}").into()),
        }
        sleep(Duration::from_secs(2));
    }
}

/// What a host relies on to find the payment again: the history lists it under the returned id. The
/// history is polled for a while, because one poll may answer with what it read before the spend.
fn confirm_listed(old: u64, spend: &Spend, recipient: &String) -> Result<(), Box<dyn Error>> {
    for _ in 0..30 {
        let entries = poll(old, Ok(alias()))?.transactions;
        if let Some(entry) = entries.iter().find(|entry| entry.txid == spend.txid) {
            if entry.value == spend.amount_credits && entry.to_address.as_ref() == Some(recipient) {
                return Ok(());
            }
            return Err(format!("the id {} names another history entry", spend.txid).into());
        }
        sleep(Duration::from_secs(1));
    }
    Err(format!(
        "the transfer was sent, but the history does not list {} yet",
        spend.txid
    )
    .into())
}

fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [network, directory, spend @ ..] = args.as_slice() else {
        return Err("usage: live_wallet <network> <state directory> [spend]".into());
    };
    let mnemonic = std::env::var("SHIELDED_MNEMONIC")
        .map_err(|_| "set SHIELDED_MNEMONIC to the mnemonic of the wallet to open")?;

    set_document_directory(Ok(directory.clone()))?;
    let (old, new) = (host_new(), host_new());
    let started = Instant::now();
    initialize(
        old,
        Ok((
            Zeroizing::new(mnemonic.clone()),
            0,
            alias(),
            network.clone(),
            String::new(),
            0,
        )),
    )?;
    println!("opened in {:?}", started.elapsed());
    let shielded = derive_shielded_address(old, Ok(alias()))?.shielded_address;
    println!("shielded address: {shielded}");

    start_sync(old, Ok(alias()))?;
    let before = wait_for_sync(old, started)?;

    let sent = match spend {
        [] => false,
        [kind, amount] if kind == "transfer" => {
            let proposal = propose_transfer(
                old,
                Ok((
                    alias(),
                    amount.clone(),
                    shielded.clone(),
                    Some("live_wallet".to_string()),
                )),
            )?;
            println!("transfer fee quoted: {} credits", proposal.fee_credits);
            let spent = Instant::now();
            let spend = create_transfer(
                old,
                Ok((
                    alias(),
                    proposal.proposal_id,
                    Zeroizing::new(mnemonic.clone()),
                )),
            )?;
            println!(
                "transfer sent in {:?}: id {:?}, fee {} credits",
                spent.elapsed(),
                spend.txid,
                spend.fee_credits
            );
            confirm_listed(old, &spend, &shielded)?;
            true
        }
        [kind, amount] if kind == "unshield" => {
            let to = platform_receive_address(old, Ok((alias(), 0)))?;
            let spent = Instant::now();
            unshield(
                old,
                Ok((
                    alias(),
                    to.clone(),
                    amount.clone(),
                    Zeroizing::new(mnemonic.clone()),
                )),
            )?;
            println!(
                "unshielded {amount} credits to {to} in {:?}",
                spent.elapsed()
            );
            true
        }
        [kind, amount, to] if kind == "withdraw" => {
            let spent = Instant::now();
            shielded_withdraw(
                old,
                Ok((
                    alias(),
                    to.clone(),
                    amount.clone(),
                    1,
                    Zeroizing::new(mnemonic.clone()),
                )),
            )?;
            println!("withdrew {amount} credits to {to} in {:?}", spent.elapsed());
            true
        }
        _ => return Err(
            "spend: transfer <credits> | unshield <credits> | withdraw <credits> <core address>"
                .into(),
        ),
    };

    if sent {
        // The balance and history after the spend, once a pass has seen it.
        sleep(Duration::from_secs(5));
        let after = poll(old, Ok(alias()))?;
        println!(
            "balance {} -> {}, entries {} -> {}",
            before.available_credits,
            after.available_credits,
            before.transactions.len(),
            after.transactions.len()
        );
        if let Some(newest) = after.transactions.first() {
            println!(
                "newest entry: {} id {} value {} fee {:?} to {:?} memos {:?}",
                newest.status,
                newest.txid,
                newest.value,
                newest.fee,
                newest.to_address,
                newest.memos
            );
        }
    }
    println!("{}", stop(old, Ok(alias()))?);

    // A stopped alias opens again in the same process, and another wallet's mnemonic is refused
    // without leaving the alias held.
    let other = Mnemonic::generate(12, Language::English)?
        .phrase()
        .to_string();
    match initialize(
        old,
        Ok((
            Zeroizing::new(other),
            0,
            alias(),
            network.clone(),
            String::new(),
            0,
        )),
    ) {
        Ok(()) => return Err("another wallet's mnemonic opened this wallet's files".into()),
        Err(error) => println!("another mnemonic: {error}"),
    }
    initialize(
        old,
        Ok((
            Zeroizing::new(mnemonic.clone()),
            0,
            alias(),
            network.clone(),
            String::new(),
            0,
        )),
    )?;
    println!("opened again");

    // What a reload of the host's JavaScript does: the old instance gives the wallet up in the
    // middle of a sync, and the new one opens it at once.
    start_sync(old, Ok(alias()))?;
    host_abandon(old);
    let reopening = Instant::now();
    initialize(
        new,
        Ok((
            Zeroizing::new(mnemonic.clone()),
            0,
            alias(),
            network.clone(),
            String::new(),
            0,
        )),
    )?;
    println!("opened after abandon in {:?}", reopening.elapsed());
    println!("{}", stop(new, Ok(alias()))?);
    Ok(())
}
