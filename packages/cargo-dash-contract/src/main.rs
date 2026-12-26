//! `cargo dash-contract` builds, checks, deploys and calls smart contracts for Dash Platform.
//!
//! Building is the work of `dash-contract-build`, and talking to the network that of
//! `dash-sdk`. This program only joins them. What it prints to the standard output is JSON.

#![forbid(unsafe_code)]

mod local;
mod network;
mod new;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde::Serialize;

/// Cargo passes the name of the subcommand on as the first argument.
#[derive(Parser)]
#[command(name = "cargo", bin_name = "cargo")]
enum Cargo {
    /// Builds, checks, deploys and calls smart contracts for Dash Platform
    #[command(name = "dash-contract", version)]
    DashContract {
        #[command(subcommand)]
        command: Command,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Starts a contract in a new directory
    New(new::New),
    #[command(flatten)]
    Local(local::Local),
    #[command(flatten)]
    Network(Box<network::Network>),
}

#[tokio::main]
async fn main() -> Result<()> {
    let Cargo::DashContract { command } = Cargo::parse();
    match command {
        Command::New(new) => new.run(),
        Command::Local(command) => command.run(),
        Command::Network(command) => command.run().await,
    }
}

fn print(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
