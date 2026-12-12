//! Transaction broadcasting abstraction.
//!
//! Network acceptance—not a socket write—counts as success:
//! - [`SpvBroadcaster`]: P2P via `dash-spv` acceptance detection (peer echo, InstantSend lock, or
//!   confirmation).
//! - [`DapiBroadcaster`]: DAPI gRPC fallback; every failure is conservatively
//!   [`BroadcastError::MaybeSent`].

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dash_sdk::dapi_client::{DapiRequestExecutor, IntoInner, RequestSettings};
use dash_sdk::dapi_grpc::core::v0::BroadcastTransactionRequest;
use dash_spv::BroadcastResult;
use dashcore::{consensus, Transaction, Txid};

use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::asset_lock::sync::locate::{BlockHeaderSource, HeaderLookup};

/// Failed broadcast classified by whether the transaction definitively never entered the network.
#[derive(Debug, thiserror::Error)]
pub enum BroadcastError {
    /// Definitively never entered the network; reserved inputs may be released and retried.
    #[error("transaction broadcast rejected: {reason}")]
    Rejected { reason: String },

    /// Acceptance unknown; keep reserved inputs until sync or reservation-TTL reconciliation.
    #[error("transaction broadcast outcome unknown — the network may already have accepted it: {reason}")]
    MaybeSent { reason: String },
}

impl From<BroadcastError> for PlatformWalletError {
    fn from(error: BroadcastError) -> Self {
        match error {
            BroadcastError::Rejected { reason } => {
                PlatformWalletError::TransactionBroadcast(reason)
            }
            BroadcastError::MaybeSent { reason } => {
                PlatformWalletError::TransactionBroadcastUnconfirmed(reason)
            }
        }
    }
}

/// Broadcasts a signed Core transaction to the Dash network.
///
/// `Ok(txid)` requires proven network acceptance (SPV peer echo / InstantSend lock / confirmation
/// or an accepting Core endpoint), never merely a socket write.
#[async_trait]
pub trait TransactionBroadcaster: Send + Sync + 'static {
    /// Return `Err(BroadcastError::Rejected)` only when the transaction definitively never entered
    /// the network; any ambiguity must be `Err(BroadcastError::MaybeSent)`.
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError>;

    /// Wait up to `timeout` until the transport can reach the network; returns whether ready.
    /// Bounded `Duration` prevents deadlocks when called under FFI `block_on`.
    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

/// Broadcasts transactions via Platform's DAPI gRPC endpoint.
pub struct DapiBroadcaster {
    sdk: Arc<dash_sdk::Sdk>,
}

impl DapiBroadcaster {
    pub fn new(sdk: Arc<dash_sdk::Sdk>) -> Self {
        Self { sdk }
    }
}

#[async_trait]
impl TransactionBroadcaster for DapiBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let request = BroadcastTransactionRequest {
            transaction: consensus::serialize(transaction),
            allow_high_fees: false,
            bypass_limits: false,
        };

        // `sdk.execute` retries across nodes and only surfaces the last error, so an earlier
        // attempt may have delivered the tx; classify all failures conservatively as `MaybeSent`.
        let _response = self
            .sdk
            .execute(request, RequestSettings::default())
            .await
            .into_inner()
            .map_err(|e| BroadcastError::MaybeSent {
                reason: format!("DAPI broadcast failed: {e}"),
            })?;

        Ok(transaction.txid())
    }
}

/// SPV broadcast channel delegating to `dash-spv` acceptance detection.
#[async_trait]
pub(crate) trait SpvChannel: Send + Sync {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError>;

    async fn wait_until_ready(&self, timeout: Duration) -> bool;

    async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
        HeaderLookup::NoSource
    }
}

#[async_trait]
impl SpvChannel for SpvRuntime {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.broadcast_transaction_and_wait(transaction, timeout)
            .await
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        SpvRuntime::wait_until_ready(self, timeout).await
    }

    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        SpvRuntime::header_hash_at(self, height).await
    }
}

/// Broadcasts purely over the SPV P2P network via `dash-spv` acceptance detection.
pub struct SpvBroadcaster {
    spv: Arc<dyn SpvChannel>,
}

impl SpvBroadcaster {
    pub fn new(spv: Arc<SpvRuntime>) -> Self {
        Self { spv }
    }

    #[cfg(test)]
    pub(crate) fn from_channel(spv: Arc<dyn SpvChannel>) -> Self {
        Self { spv }
    }
}

#[async_trait]
impl TransactionBroadcaster for SpvBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let txid = transaction.txid();
        match self.spv.broadcast_and_wait(transaction, None).await {
            Ok(BroadcastResult::Accepted { relayed_by }) => {
                tracing::info!(txid = %txid, relayed_by, "SPV broadcast accepted by the network");
                Ok(txid)
            }
            Ok(BroadcastResult::Uncertain) => Err(BroadcastError::MaybeSent {
                reason:
                    "SPV broadcast saw no acceptance signal before dash-spv's acceptance timeout"
                        .to_string(),
            }),
            Err(err) => Err(err),
        }
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        self.spv.wait_until_ready(timeout).await
    }
}

#[async_trait]
impl BlockHeaderSource for SpvBroadcaster {
    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        self.spv.header_hash_at(height).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use super::*;
    use crate::util::lock_unpoisoned;

    struct AcceptanceSpy {
        calls: AtomicUsize,
        verdict: Mutex<Option<Result<BroadcastResult, BroadcastError>>>,
        readiness_budgets: Mutex<Vec<Duration>>,
    }

    impl AcceptanceSpy {
        fn with(verdict: Result<BroadcastResult, BroadcastError>) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                verdict: Mutex::new(Some(verdict)),
                readiness_budgets: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl SpvChannel for AcceptanceSpy {
        async fn broadcast_and_wait(
            &self,
            _transaction: &Transaction,
            _timeout: Option<Duration>,
        ) -> Result<BroadcastResult, BroadcastError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            lock_unpoisoned(&self.verdict)
                .take()
                .expect("one acceptance check")
        }

        async fn wait_until_ready(&self, timeout: Duration) -> bool {
            lock_unpoisoned(&self.readiness_budgets).push(timeout);
            true
        }
    }

    fn transaction() -> Transaction {
        Transaction {
            version: 1,
            lock_time: 0,
            input: Vec::new(),
            output: Vec::new(),
            special_transaction_payload: None,
        }
    }

    #[tokio::test]
    async fn spv_broadcast_maps_dash_spv_verdicts() {
        let cases = [
            (Ok(BroadcastResult::Accepted { relayed_by: 1 }), "accepted"),
            (Ok(BroadcastResult::Uncertain), "uncertain"),
            (
                Err(BroadcastError::Rejected {
                    reason: "not started".to_string(),
                }),
                "never-sent",
            ),
            (
                Err(BroadcastError::MaybeSent {
                    reason: "event bus closed".to_string(),
                }),
                "transport",
            ),
        ];

        for (verdict, label) in cases {
            let spv = Arc::new(AcceptanceSpy::with(verdict));
            let result = SpvBroadcaster::from_channel(spv.clone())
                .broadcast(&transaction())
                .await;

            assert_eq!(spv.calls.load(Ordering::SeqCst), 1, "{label}");
            match label {
                "accepted" => assert!(result.is_ok(), "{label}: {result:?}"),
                "never-sent" => assert!(
                    matches!(result, Err(BroadcastError::Rejected { .. })),
                    "{label}: {result:?}"
                ),
                _ => assert!(
                    matches!(result, Err(BroadcastError::MaybeSent { .. })),
                    "{label}: {result:?}"
                ),
            }
        }
    }

    #[tokio::test]
    async fn spv_broadcaster_delegates_readiness_to_the_spv_channel() {
        let spv = Arc::new(AcceptanceSpy::with(Ok(BroadcastResult::Accepted {
            relayed_by: 1,
        })));
        let broadcaster = SpvBroadcaster::from_channel(spv.clone());

        assert!(broadcaster.wait_until_ready(Duration::from_secs(7)).await);
        assert_eq!(
            *lock_unpoisoned(&spv.readiness_budgets),
            vec![Duration::from_secs(7)]
        );
    }
}
