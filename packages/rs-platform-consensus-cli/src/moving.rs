use std::error::Error;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use platform_consensus_move::{
    begin_anew, export, import, resume, Imported, MoveError, Node, Resumption,
};
use platform_consensus_node::Chain;
use platform_consensus_safety::CoreRpc;
use tracing_subscriber::EnvFilter;

use crate::home::{Home, Mode, SignerSettings};
use crate::keys::FileSigner;
use crate::program::{now, read_genesis};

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
    /// Lets a validator of a chain that stands still sign again when nobody knows what it signed
    /// last. Only for when no node of the network has a later block, and nothing else signs for
    /// this validator any more. If it signed for this height from a round on that is not lower, or
    /// for a block that is decided meanwhile, the chain can split.
    ///
    /// Without a block and a round, lets a validator of a chain that goes on sign again after it
    /// stopped because another process signed for it. That process has to be gone.
    Resume {
        #[command(flatten)]
        home: MoveHome,
        /// The hash of the last block of the chain.
        #[arg(long, value_parser = block_hash, requires = "round")]
        last_block: Option<BlockHash>,
        /// The first round to sign for: one more than the last that any validator is in. All
        /// validators take the same one, also those that know what they signed.
        #[arg(long, requires = "last_block")]
        round: Option<i32>,
    },
}

type BlockHash = [u8; 32];

fn block_hash(text: &str) -> Result<BlockHash, String> {
    let bytes = hex::decode(text).map_err(|error| error.to_string())?;
    bytes
        .try_into()
        .map_err(|_| "a hash has 32 bytes".to_string())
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
            } => CoreRpc::new(host, user, password).registered_masternode(),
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
        let (Self::Import { home, .. } | Self::Export(home) | Self::Resume { home, .. }) = self;
        let place = home.home.display();
        let home = Home::read(&home.home)
            .map_err(|error| format!("cannot read the settings of the node in {place}: {error}"))?;
        let chain = read_genesis(&home)?.chain;
        match self {
            Self::Import { verify_commits, .. } => {
                println!("{}", take_over(&home, &chain, *verify_commits)?);
            }
            Self::Resume {
                last_block, round, ..
            } => {
                let now = now()?;
                let resumed = with_node(&home, &chain, |node| match last_block.zip(*round) {
                    Some((last_block, round)) => {
                        resume(node, &Resumption { last_block, round }, now)
                    }
                    None => begin_anew(node),
                });
                println!("{}", resumed?);
            }
            Self::Export(_) => println!("{}", with_node(&home, &chain, export)?),
        }
        Ok(())
    }
}
