//! Runs Drive with an exploratory consensus engine in the same process, where Tenderdash and a
//! socket would be. Nothing that ships uses this.

mod app;
mod start;

pub use app::{DriveApplication, DriveChecker, DriveOrderRules};
pub use start::{read_config, rotate_logs, start_logs, stop_on_panic, Drive};
