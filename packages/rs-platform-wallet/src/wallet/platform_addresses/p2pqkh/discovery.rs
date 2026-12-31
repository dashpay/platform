//! Finding every `P2pqkh` address of a wallet: the addresses it lacks are derived from its seed
//! and looked at with a balance pass, again and again, until a pass leaves none missing.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::address_sync::AddressProvider;
use dpp::identity::KeyType;
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::{sleep, timeout, timeout_at, Instant};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::derivation::P2pqkhAddressBranch;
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

/// How long a search waits for other balance passes, for the turn they keep and for one that
/// runs over this wallet, without finding anything new meanwhile, before it fails.
const TURN_WAIT_LIMIT: Duration = Duration::from_secs(120);

/// How long a reset of a wallet's platform address sync state waits for the search that runs to
/// end. The search is told first and ends before its next step, so the wait is for one step: a
/// derivation, a question to the network, or the balance pass it is in.
const RESET_WAIT_FOR_A_SEARCH: Duration = Duration::from_secs(30);

/// How many times in a row the wallet may lack an address and a derivation add none before the
/// search fails. Another caller's derivation can come first once; more than that would be a
/// search that goes round without getting anywhere.
const DERIVATIONS_OF_NOTHING_IN_A_ROW: u32 = 3;

/// What a host stops a search for a wallet's `P2pqkh` addresses with. The host makes one before
/// it starts the search and hands the search a reference, so a [`stop`](Self::stop) at any time
/// after that ends the search, also one that has not begun its first step yet. Clones stop the
/// same search.
#[derive(Debug, Clone, Default)]
pub struct P2pqkhDiscoveryStop(CancellationToken);

impl P2pqkhDiscoveryStop {
    /// A stop no search was stopped with yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ends every search that was handed this stop: each ends as
    /// [`P2pqkhDiscoveryEnd::Stopped`] before its next step. A balance pass under way is
    /// finished first, and what the search derived and found so far stays. A search handed this
    /// stop later ends at once.
    pub fn stop(&self) {
        self.0.cancel();
    }

    /// Whether [`stop`](Self::stop) was called.
    pub fn is_stopped(&self) -> bool {
        self.0.is_cancelled()
    }

    async fn stopped(&self) {
        self.0.cancelled().await;
    }
}

/// What ends a search from outside: its host's stop, and the close of the manager whose passes
/// it runs.
#[derive(Clone, Copy)]
pub(crate) struct P2pqkhDiscoveryEnds<'a> {
    /// The host's stop.
    pub(crate) stop: &'a P2pqkhDiscoveryStop,
    /// Stopped when the manager shuts down: it takes no pass again.
    pub(crate) closed: &'a P2pqkhDiscoveryStop,
}

impl P2pqkhDiscoveryEnds<'_> {
    /// How the search ends, when one of the two asked it to.
    fn ended(&self) -> Option<P2pqkhDiscoveryEnd> {
        if self.closed.is_stopped() {
            Some(P2pqkhDiscoveryEnd::SyncClosed)
        } else if self.stop.is_stopped() {
            Some(P2pqkhDiscoveryEnd::Stopped)
        } else {
            None
        }
    }

    /// `what`, or how the search ends when it is asked to end before `what` does. Only for a
    /// wait that can be given up with nothing lost.
    async fn unless_ended<T>(
        &self,
        what: impl Future<Output = T>,
    ) -> Result<T, P2pqkhDiscoveryEnd> {
        tokio::select! {
            biased;
            () = self.closed.stopped() => Err(P2pqkhDiscoveryEnd::SyncClosed),
            () = self.stop.stopped() => Err(P2pqkhDiscoveryEnd::Stopped),
            ended = what => Ok(ended),
        }
    }
}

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
    /// pass of this session looked at every one. Of a key type it holds no address of, a pass
    /// looked at the first addresses of each account, now or in an earlier search, and found
    /// none used.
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
    /// The search was asked to stop ([`P2pqkhDiscoveryStop::stop`]).
    Stopped,
    /// The wallet's platform address sync state was reset after the search was started, or the
    /// wallet manager's balance sync takes no pass: a reset is under way, or the manager is
    /// shutting down. A reset leaves the wallet without balances until its host asks for a sync,
    /// so the search runs no pass after one.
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
    /// How many addresses the search derived and stored to complete the key types the wallet
    /// uses. The first ones of a key type it found in use, or keeps to watch, are not counted.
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

    /// Whether the credits the wallet shows for its `P2pqkh` addresses may be less than it
    /// owns, because an address that holds some was not found or not looked at. For a host to
    /// decide whether to tell its user so.
    ///
    /// `false` after a complete search, and on a network that does not have the address type
    /// yet ([`P2pqkhDiscoveryEnd::NetworkWithoutAddressType`]): no credit can be at such an
    /// address there. `true` for every other end.
    ///
    /// It speaks for every key type an address may use. One the wallet holds no address of is
    /// looked at once, and from then on the balance passes watch its first address in each
    /// account. When another app with the same recovery phrase starts to use the key type, that
    /// address shows it and the next search finds the others. Only an app that skips the first
    /// address can receive credits this does not notice.
    pub fn may_miss_credits(&self) -> bool {
        !matches!(
            self.end,
            P2pqkhDiscoveryEnd::Complete | P2pqkhDiscoveryEnd::NetworkWithoutAddressType
        )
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
    /// The wallet lacks no address, and holds none of these branches and has not looked at
    /// them: the next pass has to look at their first addresses too.
    LookAt(Vec<P2pqkhAddressBranch>),
    /// The wallet lacks no address, and a pass has to look at the ones it holds, or at the ones
    /// of a key type it does not hold.
    Pass,
    /// The wallet lacks no address, and the next balance pass would follow balance changes for
    /// the ones it holds instead of scanning for them: a pass of this session looked at every
    /// one, up to the cursor the wallet holds.
    Done,
    /// As [`Self::Done`], but the store did not take what a pass found for some address. The
    /// wallet holds it until it restarts, and the next balance pass writes it again.
    NotStored,
}

/// What the searches of one wallet and the resets of its platform address sync state share.
///
/// One of them runs at a time: a search holds `running` from before its first step to its end,
/// and a reset holds it while it clears. So a reset never clears between two steps of a search,
/// and a search never derives, stores or syncs while a reset clears. `running` is taken before
/// the provider lock and the wallet-manager lock, by both.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhDiscoveryControl {
    running: Mutex<()>,
    /// Counted up when a reset begins and again when it ends, and never down. A search reads
    /// it when it is started and ends once it reads another number: that ends the search that
    /// runs so the reset need not wait long, and every search started before or during the
    /// reset, the ones that waited for `running` included.
    resets: AtomicU64,
}

/// A reset of the wallet's platform address sync state under way: no search for the wallet's
/// `P2pqkh` addresses runs while this is held, and every search started before it is dropped
/// ends as [`P2pqkhDiscoveryEnd::SyncClosed`].
pub(crate) struct P2pqkhResetHold<'a> {
    control: &'a P2pqkhDiscoveryControl,
    _no_search_runs: Option<MutexGuard<'a, ()>>,
}

impl Drop for P2pqkhResetHold<'_> {
    fn drop(&mut self) {
        // Before the lock is given back, so the search that takes it next reads the new count.
        self.control.resets.fetch_add(1, Ordering::AcqRel);
    }
}

impl PlatformAddressWallet {
    /// Begins a reset of the wallet's platform address sync state as far as the searches for
    /// its `P2pqkh` addresses go: tells the search that runs, and the ones that wait, to end as
    /// [`P2pqkhDiscoveryEnd::SyncClosed`], waits for the one that runs, and keeps every other
    /// from running until the returned hold is dropped. Called before the reset takes the
    /// provider lock.
    ///
    /// # Errors
    /// [`PlatformWalletError::PlatformAddressStateBusy`] when the search that runs did not end
    /// in time: it is in a step that takes long, a balance pass on a slow network or a wait for
    /// the host to read the seed. Nothing was reset, the search still ends, and the reset can
    /// be made again.
    pub(crate) async fn hold_p2pqkh_discoveries_for_a_reset(
        &self,
    ) -> WalletResult<P2pqkhResetHold<'_>> {
        let control: &P2pqkhDiscoveryControl = &self.p2pqkh_discovery;
        control.resets.fetch_add(1, Ordering::AcqRel);
        let mut hold = P2pqkhResetHold {
            control,
            _no_search_runs: None,
        };
        let no_search_runs = timeout(RESET_WAIT_FOR_A_SEARCH, control.running.lock())
            .await
            .map_err(|_| PlatformWalletError::PlatformAddressStateBusy)?;
        hold._no_search_runs = Some(no_search_runs);
        Ok(hold)
    }

    /// How many times a reset of the wallet's platform address sync state began or ended. A
    /// search reads it when it is started and ends once it reads another number.
    fn p2pqkh_discovery_resets(&self) -> u64 {
        self.p2pqkh_discovery.resets.load(Ordering::Acquire)
    }

    /// What a search for the addresses of `key_type` has left to do.
    ///
    /// Which branches the wallet holds, whether one lacks an address and whether the states
    /// are current are all read under one hold of the provider lock and one of the address
    /// book. A pass records what it found under the provider lock, so none ends between them,
    /// and no address or branch can come into the book between them either. Waits for a pass
    /// under way.
    ///
    /// The provider lock is taken after the wallet-manager lock was given back, and only the
    /// address book's lock, which is always the last, is taken under it.
    async fn p2pqkh_search_step(&self, key_type: KeyType) -> WalletResult<SearchStep> {
        let (_, accounts) = self.platform_payment_accounts().await?;
        let provider = self.provider.read().await;
        let cursor_height = provider.as_ref().map(AddressProvider::last_sync_height);
        let book = self.p2pqkh_book();
        let lacks_an_address = Self::p2pqkh_branches_of(&book, key_type, &accounts)
            .iter()
            .any(|branch| !book.missing_indexes(*branch).is_empty());
        let to_look_at = book.branches_to_look_at(accounts.iter().map(|(index, _)| *index));
        Ok(if lacks_an_address {
            SearchStep::Derive
        } else if !to_look_at.is_empty() {
            SearchStep::LookAt(to_look_at)
        } else if book.is_looking()
            || !cursor_height.is_some_and(|height| book.is_current_up_to(height))
        {
            SearchStep::Pass
        } else if self.p2pqkh_unstored().is_empty() {
            SearchStep::Done
        } else {
            SearchStep::NotStored
        })
    }

    /// The search behind `PlatformAddressSyncManager::discover_p2pqkh_addresses`, which says
    /// what it does. `pass` asks for one balance pass over the wallet, and the search runs at
    /// most `pass_limit` of them.
    pub(crate) async fn discover_p2pqkh_addresses_with(
        &self,
        key_type: KeyType,
        seed: P2pqkhSeedResolver<'_>,
        ends: P2pqkhDiscoveryEnds<'_>,
        pass_limit: u32,
        mut pass: impl AsyncFnMut() -> WalletResult<P2pqkhDiscoveryPass>,
    ) -> WalletResult<P2pqkhDiscovery> {
        // Read before anything is awaited, so a reset that begins at any time after the search
        // was started ends it.
        let resets = self.p2pqkh_discovery_resets();
        let mut found = P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Stopped,
            derived: 0,
            passes: 0,
        };
        // Refuses a wallet that takes no seed for these addresses, before anything else.
        self.p2pqkh_addresses_to_derive(key_type).await?;
        let control = Arc::clone(&self.p2pqkh_discovery);
        let _running = match ends.unless_ended(control.running.lock()).await {
            Ok(running) => running,
            Err(end) => {
                found.end = end;
                return Ok(found);
            }
        };

        let mut held_seed: Option<Zeroizing<[u8; 64]>> = None;
        // The passes of this search that ran since it last derived an address: none of them
        // found a further address used.
        let mut passes_that_found_none = 0;
        let mut derivations_of_nothing = 0;
        // When the search last got somewhere: it derived an address or a pass of its own ran.
        let mut last_progress = Instant::now();
        let waited_too_long = || {
            PlatformWalletError::AddressSync(format!(
                "other platform address sync passes kept the search for P2PQKH addresses \
                 waiting for {} seconds; it kept what it found and can be started again",
                TURN_WAIT_LIMIT.as_secs()
            ))
        };
        let mut on_network = false;
        found.end = loop {
            // Waits for a pass under way over this wallet, another caller's included.
            let step = timeout_at(
                last_progress + TURN_WAIT_LIMIT,
                ends.unless_ended(self.p2pqkh_search_step(key_type)),
            );
            let step = match step.await {
                Ok(Ok(step)) => step?,
                Ok(Err(end)) => break end,
                Err(_) => return Err(waited_too_long()),
            };
            // A reset began: it waits for this search to end before it clears anything. Or one
            // ran while this search waited for another. Asked after the wait above, which a
            // reset can begin in: what was read then is not what the wallet will hold.
            if self.p2pqkh_discovery_resets() != resets {
                break P2pqkhDiscoveryEnd::SyncClosed;
            }
            let to_look_at = match step {
                SearchStep::Done => break P2pqkhDiscoveryEnd::Complete,
                SearchStep::NotStored => {
                    return Err(PlatformWalletError::Persistence(
                        "every P2PQKH address of the wallet was found, and what Platform \
                         holds for some of them was recorded in the wallet but could not be \
                         stored; the next platform address sync pass stores it"
                            .to_string(),
                    ));
                }
                SearchStep::Derive => {
                    let seed = match &held_seed {
                        Some(seed) => seed,
                        None => held_seed.insert(seed()?),
                    };
                    let added = self.derive_p2pqkh_addresses(seed, key_type).await?.len();
                    found.derived += added;
                    if added > 0 {
                        passes_that_found_none = 0;
                        derivations_of_nothing = 0;
                        last_progress = Instant::now();
                        continue;
                    }
                    derivations_of_nothing += 1;
                    if derivations_of_nothing >= DERIVATIONS_OF_NOTHING_IN_A_ROW {
                        return Err(PlatformWalletError::AddressOperation(
                            "the wallet still lacks P2PQKH addresses after deriving them; the \
                             search for them kept what it found"
                                .to_string(),
                        ));
                    }
                    continue;
                }
                SearchStep::LookAt(branches) => Some(branches),
                SearchStep::Pass => None,
            };
            // After the addresses are derived: a wallet may hold them ahead of the network. A
            // network that has the address type keeps it, so it is asked until it says so.
            if !on_network {
                on_network = self.p2pqkh_addresses_on_network().await?;
            }
            if !on_network {
                break P2pqkhDiscoveryEnd::NetworkWithoutAddressType;
            }
            if let Some(branches) = to_look_at {
                if let Some(end) = ends.ended() {
                    break end;
                }
                let seed = match &held_seed {
                    Some(seed) => seed,
                    None => held_seed.insert(seed()?),
                };
                self.look_at_p2pqkh_branches(seed, &branches).await?;
                last_progress = Instant::now();
                continue;
            }
            if passes_that_found_none >= UNRESOLVED_PASSES_IN_A_ROW {
                break P2pqkhDiscoveryEnd::Unresolved;
            }
            if found.passes >= pass_limit {
                break P2pqkhDiscoveryEnd::PassLimit;
            }
            // Asked while the network's version was: no pass is begun for it.
            if let Some(end) = ends.ended() {
                break end;
            }
            if self.p2pqkh_discovery_resets() != resets {
                break P2pqkhDiscoveryEnd::SyncClosed;
            }
            match pass().await? {
                P2pqkhDiscoveryPass::Ran => {
                    found.passes += 1;
                    passes_that_found_none += 1;
                    last_progress = Instant::now();
                    if self.p2pqkh_book().is_look_unstored() {
                        return Err(PlatformWalletError::Persistence(
                            "a balance pass settled whether P2PQKH addresses of another key \
                             type are in use, and the addresses to keep could not be stored; \
                             the wallet does not hold them, and the next pass looks again"
                                .to_string(),
                        ));
                    }
                }
                // The pass that has the turn may be the one this search needs, so the wallet
                // is looked at again before a turn is asked for again.
                P2pqkhDiscoveryPass::Busy => {
                    if last_progress.elapsed() >= TURN_WAIT_LIMIT {
                        return Err(waited_too_long());
                    }
                    if let Err(end) = ends.unless_ended(sleep(TURN_WAIT)).await {
                        break end;
                    }
                }
                P2pqkhDiscoveryPass::Closed => break P2pqkhDiscoveryEnd::SyncClosed,
            }
        };
        Ok(found)
    }
}
