use std::error::Error;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use platform_consensus_move::{export, import, Imported, MoveError, Node};
use platform_consensus_node::Chain;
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
        /// Also checks the quorums' signatures of the blocks it takes, which takes much longer.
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

/// Does something with the node of a home.
fn with_node<T>(
    home: &Home,
    chain: &Chain,
    what: impl FnOnce(&Node<'_>) -> Result<T, MoveError>,
) -> Result<T, MoveError> {
    let voter = || home.signer.masternode();
    what(&Node {
        places: &home.places,
        chain_id: &chain.chain_id,
        initial_height: chain.initial_height,
        voter: (home.mode == Mode::Validator).then_some(&voter),
    })
}

/// Takes over what a stopped Tenderdash stored, as `import` does.
pub fn take_over(home: &Home, chain: &Chain, verify_commits: bool) -> Result<Imported, MoveError> {
    with_node(home, chain, |node| import(node, verify_commits))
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
        let chain = read_genesis(&home)?.chain;
        match self {
            Self::Import { verify_commits, .. } => {
                println!("{}", take_over(&home, &chain, *verify_commits)?);
            }
            Self::Export(_) => println!("{}", with_node(&home, &chain, export)?),
        }
        Ok(())
    }
}
