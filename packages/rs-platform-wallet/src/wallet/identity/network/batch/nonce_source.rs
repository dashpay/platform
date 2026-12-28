//! A durable [`PendingBatchStore`] as the SDK reads it before it hands out an
//! identity-contract nonce, so a batch kept before a restart keeps its nonces whatever the
//! wallet signs first.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use dash_sdk::platform::transition::batch::{PersistedBatchNonceSource, PersistedBatchNonces};

use super::PendingBatchStore;

/// The unresolved batches of a store, as the nonces they reserved. The SDK keeps what it
/// registers for its own life, so this holds the store weakly: the SDK never keeps a store
/// open. The SDK reads a source only until a read succeeds, so a store found closed is one
/// that SDK never read: its batches were never pinned and any nonce may be one of theirs,
/// so the read fails, and every allocation with it. A store closed after it was read is
/// never read again.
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
            return Err(dash_sdk::Error::Generic(
                "the pending-batch store was closed before its unresolved batches were read".into(),
            ));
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
