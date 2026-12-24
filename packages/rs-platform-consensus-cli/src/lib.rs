//! Runs the engine from the directory of a Tenderdash node: its `config.toml`, genesis file and
//! node key, with an application that listens on a socket and Dash Core for the signatures.
//!
//! This is for tests, such as those that Tenderdash has for whole networks. Drive has the engine
//! in its own process and does not need it.

mod abci;
mod home;
mod keys;
mod moving;
mod program;

pub use abci::{read_frame, SharedApp, SocketApp};
pub use home::{Home, Mode, SignerSettings};
pub use keys::FileSigner;
pub use moving::{take_over, MoveCommand, MoveHome};
pub use program::{read_genesis, run, told_to_stop, AppParts, Interleaving};
