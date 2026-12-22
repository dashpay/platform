//! Runs Drive with an exploratory consensus engine in the same process, where Tenderdash and a
//! socket would be. Nothing that ships uses this.

mod app;

pub use app::{CoreQuorums, DriveApplication, DriveChecker};
