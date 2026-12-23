use std::error::Error;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use platform_consensus_move::{export, import, Node};
use platform_consensus_safety::CoreRpc;
use tracing_subscriber::EnvFilter;

use crate::home::{Home, Mode, SignerSettings};
use crate::keys::FileSigner;
use crate::program::read_genesis;

/// Moves a node's data between Tenderdash and the engine.
#[derive(Subcommand)]
pub enum MoveCommand {
    /// Takes over what a stopped Tenderdash stored, so that the engine goes on where it stopped.
    /// Tenderdash's own files stay as they are.
    Import {
        #[command(flatten)]
        home: MoveHome,
        /// Also checks the quorums' signatures of all blocks, which takes much longer.
        #[arg(long)]
        verify_commits: bool,
    },
    /// Gives Tenderdash what the stopped engine stored since, so that Tenderdash goes on where the
    /// engine stopped.
    Export(MoveHome),
}

/// The node whose data is moved.
#[derive(Args)]
pub struct MoveHome {
    /// The directory of the Tenderdash node.
    #[arg(long)]
    home: PathBuf,
}

impl SignerSettings {
    /// The masternode to sign for, or nothing when it is not registered yet.
    fn masternode(&self) -> Result<Option<[u8; 32]>, String> {
        match self {
            Self::Core {
                host,
                user,
                password,
            } => CoreRpc::new(host, user, password)
                .map_err(|error| error.to_string())?
                .registered_masternode(),
            Self::File(path) => match FileSigner::read(path) {
                Ok(signer) => Ok(Some(signer.pro_tx_hash())),
                Err(error) => Err(error.to_string()),
            },
        }
    }
}

impl MoveCommand {
    /// Does it, and prints what became of it.
    pub fn run(&self) -> Result<(), Box<dyn Error>> {
        // The program may log already.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
            .try_init();
        let (Self::Import { home, .. } | Self::Export(home)) = self;
        let place = home.home.display();
        let home = Home::read(&home.home)
            .map_err(|error| format!("cannot read the settings of the node in {place}: {error}"))?;
        let genesis = read_genesis(&home)?;
        let voter = || home.signer.masternode();
        let node = Node {
            places: &home.places,
            chain_id: &genesis.chain.chain_id,
            initial_height: genesis.chain.initial_height,
            voter: (home.mode == Mode::Validator).then_some(&voter),
        };
        match self {
            Self::Import { verify_commits, .. } => println!("{}", import(&node, *verify_commits)?),
            Self::Export(_) => println!("{}", export(&node)?),
        }
        Ok(())
    }
}
