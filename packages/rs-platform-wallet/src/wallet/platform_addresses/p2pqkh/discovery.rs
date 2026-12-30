//! Finding every `P2pqkh` address of a wallet: the addresses it lacks are derived from its seed
//! and looked at with a balance pass, again and again, until a pass leaves none missing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::address_sync::AddressProvider;
use dpp::identity::KeyType;
use tokio::sync::Mutex;
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::PlatformAddressWallet;
use crate::WalletResult;

/// The most balance passes one search for a wallet's `P2pqkh` addresses runs
/// ([`P2pqkhDiscoveryEnd::PassLimit`]). A pass that finds a further address used lets the search
/// derive up to [`P2PQKH_GAP_LIMIT`](super::P2PQKH_GAP_LIMIT) more addresses of the account, so
/// one search reaches about a thousand used addresses that lie close together.
pub const P2PQKH_DISCOVERY_PASS_LIMIT: u32 = 50;

/// How many passes in a row may find no further address used and still leave the state of an
/// address unknown before the search ends as [`P2pqkhDiscoveryEnd::Unresolved`]. A node that
/// lags or does not answer leaves a state unknown, and the next pass asks another.
const UNRESOLVED_PASSES_IN_A_ROW: u32 = 3;

/// How long a search waits before it asks again for a turn another balance pass has.
const TURN_WAIT: Duration = Duration::from_millis(50);

/// How long a search waits in all for a turn other balance passes keep, before it fails.
const TURN_WAIT_LIMIT: Duration = Duration::from_secs(120);

/// Produces the wallet's BIP39 seed on demand, for a search for its `P2pqkh` addresses to derive
/// the ones the wallet lacks. A search asks at most once, the first time it has an address to
/// derive, and a search with nothing to derive never asks: a host that reads the seed from a
/// keychain reads it only then. The search keeps the seed until it ends, and the seed is wiped
/// when it is dropped.
pub type P2pqkhSeedResolver<'a> = &'a (dyn Fn() -> WalletResult<Zeroizing<[u8; 64]>> + Send + Sync);

/// How a search for a wallet's `P2pqkh` addresses ended. Only [`Self::Complete`] says that the
/// wallet holds every address it should and knows what each holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pqkhDiscoveryEnd {
    /// The wallet holds every address up to the gap limit past the highest used one in each
    /// account, and what it holds for each of them is current up to its sync cursor: a balance
    /// pass of this session looked at every one.
    Complete,
    /// The network does not have the address type yet. The addresses the wallet lacked were
    /// derived and stored, no pass looked at them, and the first balance pass after the network
    /// has the type does.
    NetworkWithoutAddressType,
    /// Several passes in a row ended well, found no further address used, and still left the
    /// state of an address unknown: a node did not answer for it, or a state came into the
    /// wallet while the pass ran. A further address may be used. The next balance pass scans
    /// again.
    Unresolved,
    /// The search ran [`P2PQKH_DISCOVERY_PASS_LIMIT`] passes and was not done. The same call
    /// continues from where this one ended.
    PassLimit,
    /// The search was asked to stop
    /// ([`PlatformAddressWallet::stop_p2pqkh_discovery`]).
    Stopped,
    /// The wallet manager's balance sync takes no pass: its state is being reset, or the manager
    /// is shutting down.
    SyncClosed,
}

/// What a search for a wallet's `P2pqkh` addresses did and how it ended.
///
/// Whatever the end, the wallet keeps and has stored what the search derived and what its passes
/// found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhDiscovery {
    /// How the search ended.
    pub end: P2pqkhDiscoveryEnd,
    /// How many addresses the search derived and stored.
    pub derived: usize,
    /// How many balance passes the search ran.
    pub passes: u32,
}

impl P2pqkhDiscovery {
    /// Whether the wallet holds every address it should and a pass has looked at each
    /// ([`P2pqkhDiscoveryEnd::Complete`]).
    pub fn is_complete(&self) -> bool {
        self.end == P2pqkhDiscoveryEnd::Complete
    }
}

/// What became of a balance pass a search asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum P2pqkhDiscoveryPass {
    /// The pass ran and ended well.
    Ran,
    /// Another pass has the turn. Nothing ran.
    Busy,
    /// No pass is taken: a reset or a shutdown is under way. Nothing ran.
    Closed,
}

/// What a search has left to do.
enum SearchStep {
    /// The wallet lacks an address: a pass that ended meanwhile found a further one used.
    Derive,
    /// The wallet lacks no address, and a pass has to look at the ones it holds.
    Pass,
    /// The wallet lacks no address, and the next balance pass would follow balance changes for
    /// the ones it holds instead of scanning for them: a pass of this session looked at every
    /// one, up to the cursor the wallet holds.
    Done,
}

/// What the searches of one wallet share: one runs at a time, and all of them can be told to
/// stop.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhDiscoveryControl {
    running: Mutex<()>,
    stops: AtomicU64,
}

impl PlatformAddressWallet {
    /// Stops the search for this wallet's `P2pqkh` addresses that is running, and any that
    /// waits behind it: each ends as [`P2pqkhDiscoveryEnd::Stopped`] before its next step. A
    /// balance pass under way is finished first, and what the search derived and found so far
    /// stays. A search started after this call is not stopped, and with no search running the
    /// call does nothing.
    pub fn stop_p2pqkh_discovery(&self) {
        self.p2pqkh_discovery.stops.fetch_add(1, Ordering::AcqRel);
    }

    /// What a search for the addresses of `key_type` has left to do.
    ///
    /// Whether an address is lacking and whether the states are current are read under one
    /// hold of the provider lock and one of the address book. A pass records what it found
    /// under the provider lock, so none ends between the two, and no address can come into the
    /// book between them either. Waits for a pass under way.
    ///
    /// The provider lock is taken after the wallet-manager lock was given back, and only the
    /// address book's lock, which is always the last, is taken under it.
    async fn p2pqkh_search_step(&self, key_type: KeyType) -> WalletResult<SearchStep> {
        let (_, accounts) = self.platform_payment_accounts().await?;
        let branches = self.p2pqkh_branches(key_type, &accounts);
        let provider = self.provider.read().await;
        let cursor_height = provider.as_ref().map(AddressProvider::last_sync_height);
        let book = self.p2pqkh_book();
        let lacks_an_address = branches
            .iter()
            .any(|branch| !book.missing_indexes(*branch).is_empty());
        Ok(if lacks_an_address {
            SearchStep::Derive
        } else if cursor_height.is_some_and(|height| book.is_current_up_to(height)) {
            SearchStep::Done
        } else {
            SearchStep::Pass
        })
    }

    /// The search behind `PlatformAddressSyncManager::discover_p2pqkh_addresses`, which says
    /// what it does. `pass` asks for one balance pass over the wallet, and the search runs at
    /// most `pass_limit` of them.
    pub(crate) async fn discover_p2pqkh_addresses_with(
        &self,
        key_type: KeyType,
        seed: P2pqkhSeedResolver<'_>,
        pass_limit: u32,
        mut pass: impl AsyncFnMut() -> WalletResult<P2pqkhDiscoveryPass>,
    ) -> WalletResult<P2pqkhDiscovery> {
        let control = Arc::clone(&self.p2pqkh_discovery);
        // Read before the wait below, so a stop also ends a search that waits its turn.
        let stops = control.stops.load(Ordering::Acquire);
        let stopped = || control.stops.load(Ordering::Acquire) != stops;
        let _running = control.running.lock().await;

        let mut held_seed: Option<Zeroizing<[u8; 64]>> = None;
        let mut derived = 0;
        let mut passes = 0;
        // The passes of this search that ran since it last derived an address: none of them
        // found a further address used.
        let mut passes_that_found_none = 0;
        let mut waiting_for_a_turn_since: Option<Instant> = None;
        let mut on_network = false;
        let end = loop {
            if stopped() {
                break P2pqkhDiscoveryEnd::Stopped;
            }
            if self.p2pqkh_addresses_to_derive(key_type).await? > 0 {
                let seed = match &held_seed {
                    Some(seed) => seed,
                    None => held_seed.insert(seed()?),
                };
                let found = self.derive_p2pqkh_addresses(seed, key_type).await?.len();
                derived += found;
                if found > 0 {
                    passes_that_found_none = 0;
                }
            }
            // After the addresses are derived: a wallet may hold them ahead of the network. A
            // network that has the address type keeps it, so it is asked until it says so.
            if !on_network {
                on_network = self.p2pqkh_addresses_on_network().await?;
            }
            if !on_network {
                break P2pqkhDiscoveryEnd::NetworkWithoutAddressType;
            }
            match self.p2pqkh_search_step(key_type).await? {
                SearchStep::Done => break P2pqkhDiscoveryEnd::Complete,
                SearchStep::Derive => continue,
                SearchStep::Pass => {}
            }
            if passes_that_found_none >= UNRESOLVED_PASSES_IN_A_ROW {
                break P2pqkhDiscoveryEnd::Unresolved;
            }
            if passes >= pass_limit {
                break P2pqkhDiscoveryEnd::PassLimit;
            }
            // Asked while the addresses were derived: no pass is begun for it.
            if stopped() {
                break P2pqkhDiscoveryEnd::Stopped;
            }
            match pass().await? {
                P2pqkhDiscoveryPass::Ran => {
                    passes += 1;
                    passes_that_found_none += 1;
                    waiting_for_a_turn_since = None;
                }
                // The pass that has the turn may be the one this search needs, so the wallet
                // is looked at again before a turn is asked for again.
                P2pqkhDiscoveryPass::Busy => {
                    let since = *waiting_for_a_turn_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= TURN_WAIT_LIMIT {
                        return Err(PlatformWalletError::AddressSync(format!(
                            "other platform address sync passes kept the turn for {} seconds; \
                             the search for P2PQKH addresses kept what it found and can be \
                             started again",
                            TURN_WAIT_LIMIT.as_secs()
                        )));
                    }
                    tokio::time::sleep(TURN_WAIT).await;
                }
                P2pqkhDiscoveryPass::Closed => break P2pqkhDiscoveryEnd::SyncClosed,
            }
        };
        Ok(P2pqkhDiscovery {
            end,
            derived,
            passes,
        })
    }
}
