pub(crate) mod account_balance;
pub mod balance;
pub mod balance_handler;
mod broadcast;
mod fee;
pub mod generation;
mod send;
mod send_stored;
mod sign_message;
pub mod spend_observer;
pub mod stored_coin;
pub mod stored_send;
pub(crate) use sign_message::is_signable_funding_account;
mod transaction;
mod transaction_decode;
pub mod wallet;

pub use balance::WalletBalance;
pub use balance_handler::BalanceUpdateHandler;
pub use fee::{
    core_fee_for_size, core_fee_rate, core_transaction_builder, CORE_FEE_RATE_DUFFS_PER_KB,
};
pub use generation::WalletGeneration;
pub(crate) use generation::{InBroadcastFences, InBroadcastPin};
pub(crate) use send::{send, WatchedSend};
pub use spend_observer::SpendObservationHandler;
pub(crate) use transaction::funds_awaiting_finality;
pub(crate) use transaction::resolve_source_accounts;
#[cfg(feature = "shielded")]
pub(crate) use transaction::resolved_funding_accounts;
pub use transaction::{SignedCoreTransaction, ASSET_LOCK_FUNDING_SOURCES, SEND_FUNDING_SOURCES};
pub use transaction_decode::{
    decode_transaction, DecodedTransaction, DecodedTxInput, DecodedTxOutput,
};
pub use wallet::CoreWallet;
