//! A durable [`PendingBatchStore`] as the SDK reads it before it hands out an
//! identity-contract nonce, so a batch kept before a restart keeps its nonces whatever the
//! wallet signs first.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use dash_sdk::platform::transition::batch::{PersistedBatchNonceSource, PersistedBatchNonces};

use super::PendingBatchStore;

/// The unresolved batches of a store, as the nonces they reserved. The SDK keeps what it
/// registers for its own life, so this holds the store weakly: the SDK never keeps a store
/// open. A store already closed is read as keeping nothing; one opened again on the same
/// database is registered on its own.
pub(crate) struct StoreBatchNonces(Weak<dyn PendingBatchStore>);

impl StoreBatchNonces {
    pub(crate) fn of(store: &Arc<dyn PendingBatchStore>) -> Self {
        Self(Arc::downgrade(store))
    }
}

#[async_trait]
impl PersistedBatchNonceSource for StoreBatchNonces {
    async fn unresolved_batch_nonces(&self) -> Result<Vec<PersistedBatchNonces>, dash_sdk::Error> {
        let Some(store) = self.0.upgrade() else {
            return Ok(Vec::new());
        };
        let batches = store.unresolved_batches().await.map_err(|error| {
            dash_sdk::Error::Generic(format!("the kept batches could not be read: {error}"))
        })?;
        Ok(batches
            .into_iter()
            .filter(|batch| !batch.is_resolved())
            .map(|batch| PersistedBatchNonces {
                intent_id: batch.intent_id,
                identity_id: batch.identity_id,
                ranges: batch.nonce_ranges(),
            })
            .collect())
    }
}
