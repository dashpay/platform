//! Transaction broadcasting abstraction.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dash_spv::BroadcastResult;
use dashcore::{Transaction, Txid};

use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;

/// A failed broadcast, classified by whether the transaction definitively never entered the
/// network, lost to another one, or its acceptance remains unknown.
#[derive(Debug, thiserror::Error)]
pub enum BroadcastError {
    /// The network definitively did not take the transaction — a rejection from the submitting
    /// endpoint, or a failure that provably preceded any send.
    #[error("transaction broadcast rejected: {reason}")]
    Rejected { reason: String },

    /// The outcome is unknown — the network may already have accepted the transaction even though
    /// no signal confirmed it. Reserved inputs must be kept until a later sync or the
    /// reservation-TTL backstop reconciles it.
    #[error("transaction broadcast outcome unknown — the network may already have accepted it: {reason}")]
    MaybeSent { reason: String },

    /// An InstantSend-locked transaction won an input of this one, so this one can never confirm.
    /// The wallet's own finding: a [`TransactionBroadcaster`] does not report it.
    #[error(
        "transaction {txid} can never confirm: transaction {by} already spent a coin it depends on"
    )]
    Superseded { txid: Txid, by: Txid },
}

impl BroadcastError {
    /// Whether the transaction holds its inputs no longer, so that the caller gives back what it
    /// reserved for it.
    pub(crate) fn frees_inputs(&self) -> bool {
        match self {
            Self::Rejected { .. } | Self::Superseded { .. } => true,
            Self::MaybeSent { .. } => false,
        }
    }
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
            BroadcastError::Superseded { txid, by } => {
                PlatformWalletError::TransactionSuperseded { txid, by }
            }
        }
    }
}

/// Broadcasts a signed transaction to the Dash network.
///
/// `Ok(txid)` means the network accepted the transaction — proven by SPV peer echo / InstantSend
/// lock / confirmation, or by an accepting Core endpoint. A successful P2P socket write alone must
/// never satisfy this contract. `'static` because the asset-lock manager hands a shared handle onto
/// itself — broadcaster included — to background tasks (the readiness-deferred resume retry), and a
/// spawned task cannot borrow. Every broadcaster is an owned struct anyway; the bound only makes
/// that requirement explicit.
#[async_trait]
pub trait TransactionBroadcaster: Send + Sync + 'static {
    /// Contract: [`BroadcastError::Rejected`] is allowed only when the transaction definitively did
    /// not enter the network. Any timeout, transport ambiguity, or unverifiable response must be
    /// [`BroadcastError::MaybeSent`].
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError>;

    /// Resolve once this broadcaster's transport can actually reach the network, or when `timeout`
    /// elapses. Returns whether readiness was reached.
    ///
    /// Callers that resume queued work at app start use this so they do not race a transport that
    /// is still coming up. Losing that race is not a retryable stumble: a transport that never
    /// dispatched reports [`BroadcastError::Rejected`], the resume paths treat that verdict as
    /// definitive, and nothing reschedules them — so the transaction stays un-broadcast for the
    /// whole session.
    ///
    /// The bound is a plain `Duration` rather than an `Option`, so an unbounded readiness wait is
    /// unrepresentable. These waits run under the FFI's `runtime().block_on(...)`, on host threads
    /// the host also needs in order to *start* the very transport being waited for; a wait with no
    /// ceiling there is a deadlock, not a delay.
    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }

    /// The run of a transport that keeps announcing a transaction once it was given one. A second
    /// [`broadcast`](Self::broadcast) in the same run sends nothing new, and waits for a verdict
    /// that does not come, until the transport stops announcing it after about a day. `None` for a
    /// transport that forgets what it sent.
    fn sending_run(&self) -> Option<u64> {
        None
    }
}

/// Broadcasts transactions via Platform's DAPI gRPC endpoint.
///
/// Used by default when no SPV runtime is available.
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
        use dash_sdk::dapi_client::{DapiRequestExecutor, IntoInner, RequestSettings};
        use dash_sdk::dapi_grpc::core::v0::BroadcastTransactionRequest;
        use dashcore::consensus;

        let tx_bytes = consensus::serialize(transaction);

        let request = BroadcastTransactionRequest {
            transaction: tx_bytes,
            allow_high_fees: false,
            bypass_limits: false,
        };

        let _response = self
            .sdk
            .execute(request, RequestSettings::default())
            .await
            .into_inner()
            .map_err(|e| BroadcastError::MaybeSent {
                reason: format!("DAPI broadcast failed: {}", e),
            })?;

        Ok(transaction.txid())
    }
}

/// The SPV broadcast channel: send through P2P peers and await dash-spv's
/// network-acceptance verdict (rust-dashcore#913).
#[async_trait]
pub(crate) trait SpvChannel: Send + Sync {
    /// Broadcast through SPV peers and await dash-spv's network-acceptance verdict (a withheld peer
    /// announcing the txid back, an InstantSend lock, or a confirmation proves propagation).
    ///
    /// Error contract: `Err(BroadcastError::Rejected)` means the transaction provably never entered
    /// the SPV send pipeline (client not started, or zero connected peers checked before any
    /// dispatch); anything that may follow a partial send is `Err(BroadcastError::MaybeSent)`.
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError>;

    /// Resolve once the SPV client is started and has at least one connected peer — the two
    /// conditions whose absence makes `broadcast_and_wait` fail before any send.
    async fn wait_until_ready(&self, timeout: Duration) -> bool;

    /// See [`TransactionBroadcaster::sending_run`].
    fn sending_run(&self) -> Option<u64> {
        None
    }

    /// What the SPV header store holds at `height`. A channel with no header
    /// store answers `NoSource`.
    async fn header_hash_at(
        &self,
        _height: u32,
    ) -> crate::wallet::asset_lock::sync::locate::HeaderLookup {
        crate::wallet::asset_lock::sync::locate::HeaderLookup::NoSource
    }

    /// The height of the newest masternode list, `None` when it is not known to be current. A
    /// channel with no lists answers `None`.
    async fn current_masternode_list_height(&self) -> Option<u32> {
        None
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

    /// dash-spv announces a transaction again every ten minutes, for a day or until the client
    /// stops.
    fn sending_run(&self) -> Option<u64> {
        Some(self.run_session())
    }

    async fn header_hash_at(
        &self,
        height: u32,
    ) -> crate::wallet::asset_lock::sync::locate::HeaderLookup {
        SpvRuntime::header_hash_at(self, height).await
    }

    async fn current_masternode_list_height(&self) -> Option<u32> {
        SpvRuntime::current_masternode_list_height(self).await
    }
}

/// Broadcasts purely over the SPV P2P network — no DAPI involvement.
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

    /// See [`SpvRuntime::current_masternode_list_height`].
    pub(crate) async fn current_masternode_list_height(&self) -> Option<u32> {
        self.spv.current_masternode_list_height().await
    }
}

#[async_trait]
impl TransactionBroadcaster for SpvBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let txid = transaction.txid();
        match self.spv.broadcast_and_wait(transaction, None).await {
            Ok(BroadcastResult::Accepted { relayed_by }) => {
                tracing::info!(
                    txid = %txid,
                    relayed_by,
                    "SPV broadcast accepted by the network"
                );
                Ok(txid)
            }
            Ok(BroadcastResult::Uncertain) => Err(BroadcastError::MaybeSent {
                reason:
                    "SPV broadcast saw no acceptance signal before dash-spv's acceptance timeout"
                        .to_string(),
            }),
            Err(never_sent @ BroadcastError::Rejected { .. }) => Err(never_sent),
            Err(other) => Err(other),
        }
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        self.spv.wait_until_ready(timeout).await
    }

    fn sending_run(&self) -> Option<u64> {
        self.spv.sending_run()
    }
}

#[async_trait]
impl crate::wallet::asset_lock::sync::locate::BlockHeaderSource for SpvBroadcaster {
    async fn header_hash_at(
        &self,
        height: u32,
    ) -> crate::wallet::asset_lock::sync::locate::HeaderLookup {
        self.spv.header_hash_at(height).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use super::*;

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
            self.verdict.lock().unwrap().take().unwrap()
        }

        async fn wait_until_ready(&self, timeout: Duration) -> bool {
            self.readiness_budgets.lock().unwrap().push(timeout);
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
        let cases: Vec<(Result<BroadcastResult, BroadcastError>, &str)> = vec![
            (Ok(BroadcastResult::Accepted { relayed_by: 1 }), "accepted"),
            (Ok(BroadcastResult::Uncertain), "uncertain"),
            (
                Err(BroadcastError::Rejected {
                    reason: "SPV broadcast not sent: client not started".to_string(),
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
            let broadcaster = SpvBroadcaster::from_channel(spv.clone());

            let result = broadcaster.broadcast(&transaction()).await;

            assert_eq!(spv.calls.load(Ordering::SeqCst), 1, "{label}");
            match label {
                "accepted" => assert!(result.is_ok(), "{label}: got {result:?}"),
                "never-sent" => std::assert_matches!(
                    result,
                    Err(BroadcastError::Rejected { .. }),
                    "{label}: never-sent must release the reservation, got {result:?}"
                ),
                _ => std::assert_matches!(
                    result,
                    Err(BroadcastError::MaybeSent { .. }),
                    "{label}: got {result:?}"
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
            *spv.readiness_budgets
                .lock()
                .expect("readiness budget mutex"),
            vec![Duration::from_secs(7)]
        );
    }
}
