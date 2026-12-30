//! A host can run SDK calls on tasks it spawns.
//!
//! Each `spawn_*` function hands a future to `tokio::spawn`, whose bounds (`Send + 'static`)
//! are the ones a host meets, so a future that is not `Send` stops this file from compiling.
//! That is the check, and it needs no feature. The test at the end also runs each function
//! on a multi-thread runtime against a mock SDK, which needs the `mocks` feature.

use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::platform::address_sync::{AddressFunds, AddressIndex, AddressProvider};
#[cfg(feature = "mocks")]
use dash_sdk::platform::DocumentQuery;
use dash_sdk::platform::{DataContract, DocumentQuerySdk, Fetch, FetchMany, Identifier, Identity};
use dash_sdk::{Error, Sdk};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::task::JoinHandle;

/// A provider that borrows its addresses, the way a wallet's provider borrows the wallet's
/// state for one pass.
struct Borrowing<'a> {
    pending: &'a mut BTreeMap<u32, PlatformAddress>,
}

#[async_trait::async_trait]
impl AddressProvider for Borrowing<'_> {
    type Tag = u32;
    type Address = PlatformAddress;

    fn gap_limit(&self) -> AddressIndex {
        0
    }

    fn pending_addresses(&self) -> impl Iterator<Item = (u32, PlatformAddress)> + '_ {
        self.pending.iter().map(|(tag, address)| (*tag, *address))
    }

    async fn on_address_found(&mut self, tag: u32, _: &PlatformAddress, _: AddressFunds) {
        self.pending.remove(&tag);
    }

    async fn on_address_absent(&mut self, tag: u32, _: &PlatformAddress) {
        self.pending.remove(&tag);
    }

    fn current_balances(&self) -> impl Iterator<Item = (u32, PlatformAddress, AddressFunds)> + '_ {
        std::iter::empty()
    }
}

/// An address sync whose provider borrows from the task that runs it.
#[cfg_attr(not(feature = "mocks"), allow(dead_code))]
fn spawn_address_sync(
    sdk: Arc<Sdk>,
    mut pending: BTreeMap<u32, PlatformAddress>,
) -> JoinHandle<Result<usize, Error>> {
    tokio::spawn(async move {
        let mut provider = Borrowing {
            pending: &mut pending,
        };
        let result = sdk.sync_address_balances(&mut provider, None, None).await?;
        Ok(result.found.len())
    })
}

/// A proved read of one object.
#[cfg_attr(not(feature = "mocks"), allow(dead_code))]
fn spawn_fetch(sdk: Arc<Sdk>, id: Identifier) -> JoinHandle<Result<(), Error>> {
    tokio::spawn(async move { Identity::fetch(&sdk, id).await.map(drop) })
}

/// A proved read of many objects.
#[cfg_attr(not(feature = "mocks"), allow(dead_code))]
fn spawn_fetch_many(sdk: Arc<Sdk>, id: Identifier) -> JoinHandle<Result<(), Error>> {
    tokio::spawn(async move { DataContract::fetch_many(&sdk, vec![id]).await.map(drop) })
}

/// A document query that reads its contract first, built by any implementor of the trait:
/// only the trait's own signature can make this future `Send`.
#[cfg_attr(not(feature = "mocks"), allow(dead_code))]
fn spawn_document_query<D: DocumentQuerySdk + 'static>(
    sdk: Arc<Sdk>,
    id: Identifier,
    document_type: String,
) -> JoinHandle<Result<(), Error>> {
    tokio::spawn(async move {
        D::new_with_data_contract_id(&sdk, id, &document_type)
            .await
            .map(drop)
    })
}

/// The mock SDK has no answer for any request, so every call ends in an error: what is
/// checked is that each one ran to its end on a spawned task.
#[cfg(feature = "mocks")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_sdk_calls_on_spawned_tasks() {
    let sdk = Arc::new(Sdk::new_mock());
    let id = Identifier::from([2; 32]);
    let pending = BTreeMap::from([(0, PlatformAddress::P2pkh([1; 20]))]);

    let synced = spawn_address_sync(Arc::clone(&sdk), pending).await;
    assert!(synced.expect("the sync task ran to its end").is_err());

    let fetched = spawn_fetch(Arc::clone(&sdk), id).await;
    assert!(fetched.expect("the fetch task ran to its end").is_err());

    let fetched_many = spawn_fetch_many(Arc::clone(&sdk), id).await;
    assert!(fetched_many
        .expect("the fetch many task ran to its end")
        .is_err());

    let query = spawn_document_query::<DocumentQuery>(sdk, id, "note".to_owned()).await;
    assert!(query.expect("the query task ran to its end").is_err());
}
