//! The search for a wallet's `P2pqkh` addresses, against the model of the chain: it derives what
//! the wallet lacks and runs passes until a pass leaves nothing missing.

use std::sync::atomic::AtomicUsize;
use std::sync::LazyLock;
use std::time::Duration;

use tokio::sync::Notify;
use zeroize::Zeroizing;

use super::*;
use crate::wallet::platform_addresses::p2pqkh::{
    P2pqkhDiscovery, P2pqkhDiscoveryEnd, P2pqkhDiscoveryEnds, P2pqkhDiscoveryPass,
    P2pqkhDiscoveryStop, P2PQKH_DISCOVERY_PASS_LIMIT, P2PQKH_GAP_LIMIT,
};
use crate::WalletResult;

const KEY_TYPE: KeyType = DEFAULT_P2PQKH_KEY_TYPE;
const GAP: usize = P2PQKH_GAP_LIMIT as usize;
const CREDITS: u64 = 1_000;

/// The key types an address may use that a wallet does not derive for itself.
const OTHER_KEY_TYPES: [KeyType; 2] = [KeyType::SLH_DSA_SHA2_128S, KeyType::ML_DSA_65_ECDSA_P384];

fn address_at(address_index: u32) -> P2pqkhAddressHash {
    address_of(KEY_TYPE, address_index)
}

fn address_of(key_type: KeyType, address_index: u32) -> P2pqkhAddressHash {
    let branch = P2pqkhAddressBranch::new(0, key_type);
    derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, branch.slot(address_index)).unwrap()
}

/// A chain on which the first `used` addresses of account 0 were each paid [`CREDITS`].
fn chain_with_used(used: u32) -> Chain {
    let mut chain = Chain {
        tip: 10,
        ..Default::default()
    };
    for address_index in 0..used {
        pay(&mut chain, address_at(address_index), CREDITS);
    }
    chain
}

/// One balance pass over `wallet`, answered by `chain` as `plan` says.
async fn pass(
    wallet: &PlatformWallet,
    chain: &Chain,
    plan: Plan,
) -> WalletResult<P2pqkhDiscoveryPass> {
    wallet
        .platform()
        .run_pass(None, async |provider, config, last_scan| {
            pass_over(chain, NOW, plan, provider, config, last_scan).await
        })
        .await?;
    Ok(P2pqkhDiscoveryPass::Ran)
}

/// A resolver of the wallet's seed that counts how often it is asked.
fn counting_seed(asked: &AtomicUsize) -> impl Fn() -> WalletResult<Zeroizing<[u8; 64]>> + '_ {
    move || {
        asked.fetch_add(1, Ordering::SeqCst);
        Ok(Zeroizing::new(seed()))
    }
}

/// A wallet that looked at the key types it does not hold and found them unused, as after its
/// first search: most tests here are about what a search does apart from that look.
async fn wallet_that_looked() -> (Arc<PlatformWallet>, Arc<ModelStore>) {
    let (_, wallet, store) = wallet_that_looked_and_manager().await;
    (wallet, store)
}

async fn wallet_that_looked_and_manager() -> (
    Arc<PlatformWalletManager<ModelStore>>,
    Arc<PlatformWallet>,
    Arc<ModelStore>,
) {
    let (manager, wallet, store) = registered_wallet_and_manager().await;
    let platform = wallet.platform();
    let watched: Vec<P2pqkhAddressEntry> = OTHER_KEY_TYPES
        .into_iter()
        .map(|key_type| P2pqkhAddressEntry {
            wallet_id: wallet.wallet_id(),
            slot: P2pqkhAddressBranch::new(0, key_type).slot(0),
            hash: address_of(key_type, 0),
            funds: None,
            used: false,
        })
        .collect();
    assert_eq!(platform.apply_p2pqkh_entries(&watched), 0);
    let stored = PlatformAddressChangeSet {
        p2pqkh_addresses: watched,
        ..Default::default()
    };
    store.store(wallet.wallet_id(), stored.into()).unwrap();
    (manager, wallet, store)
}

fn no_seed() -> WalletResult<Zeroizing<[u8; 64]>> {
    panic!("the search has no address to derive and must not ask for the seed")
}

/// A stop nobody calls.
fn no_stop() -> P2pqkhDiscoveryStop {
    P2pqkhDiscoveryStop::new()
}

/// What ends a search in these tests: `stop`, and a manager that never shuts down.
fn ends(stop: &P2pqkhDiscoveryStop) -> P2pqkhDiscoveryEnds<'_> {
    static NEVER_CLOSED: LazyLock<P2pqkhDiscoveryStop> = LazyLock::new(P2pqkhDiscoveryStop::new);
    P2pqkhDiscoveryEnds {
        stop,
        closed: &NEVER_CLOSED,
    }
}

async fn no_pass() -> WalletResult<P2pqkhDiscoveryPass> {
    panic!("the search must not ask for a balance pass")
}

/// A search over `chain` in which every pass goes as `plan` says.
async fn search(
    wallet: &PlatformWallet,
    chain: &Chain,
    plan: Plan,
    seed: &(dyn Fn() -> WalletResult<Zeroizing<[u8; 64]>> + Send + Sync),
) -> WalletResult<P2pqkhDiscovery> {
    wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || pass(wallet, chain, plan).await,
        )
        .await
}

fn used_addresses(wallet: &PlatformWallet) -> usize {
    let addresses = wallet.platform().p2pqkh_addresses();
    addresses.iter().filter(|record| record.used).count()
}

/// The case found in QA: a wallet restored from its phrase starts with 20 addresses, and 32 of
/// its addresses were paid. One search finds them all.
#[tokio::test]
async fn should_find_every_used_address_of_a_restored_wallet_in_one_search() {
    let (wallet, store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    assert_eq!(platform.p2pqkh_addresses().len(), GAP);

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");

    // 20 more past index 19, then 12 more past index 31; the third pass finds none used.
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 32,
            passes: 3,
        }
    );
    assert!(found.is_complete());
    assert!(!found.may_miss_credits());
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the seed is read once");
    assert_eq!(platform.p2pqkh_addresses().len(), 32 + GAP);
    assert_eq!(used_addresses(&wallet), 32);
    let balance = platform.p2pqkh_balance();
    assert_eq!(balance.proven, 32 * CREDITS);
    assert!(balance.is_complete());
    assert_eq!(
        platform.p2pqkh_addresses_to_derive(KEY_TYPE).await.unwrap(),
        0
    );
    assert!(follows_changes(&wallet).await);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

#[tokio::test]
async fn should_go_on_for_as_long_as_each_pass_finds_a_further_address_used() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(70);

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    // Three passes each let it derive 20 more, the fourth 10 more, and the fifth finds none.
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 70,
            passes: 5,
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(platform.p2pqkh_balance().proven, 70 * CREDITS);
}

#[tokio::test]
async fn should_ask_for_no_seed_and_no_pass_once_nothing_is_missing() {
    let (wallet, _store) = wallet_that_looked().await;
    let chain = chain_with_used(0);

    // No address is used: one pass looks at the first 20, and no seed is needed.
    let first = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!(
        first,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 0,
            passes: 1,
        }
    );

    // The states are current and nothing is missing: the next search asks nothing at all.
    let again = wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        again,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 0,
            passes: 0,
        }
    );
}

#[tokio::test]
async fn should_keep_what_it_found_when_a_later_pass_fails_and_go_on_from_there() {
    let (wallet, store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    let passes = AtomicUsize::new(0);
    let failed = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                let plan = Plan {
                    fails: passes.fetch_add(1, Ordering::SeqCst) == 1,
                    ..Default::default()
                };
                pass(&wallet, &chain, plan).await
            },
        )
        .await;
    assert!(failed.is_err(), "the second pass failed: {failed:?}");

    // The first pass's finds and the addresses derived after it are held and stored.
    assert_eq!(platform.p2pqkh_addresses().len(), 2 * GAP);
    assert_eq!(used_addresses(&wallet), GAP);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
    assert!(
        !platform.p2pqkh_balance().is_complete(),
        "the addresses no pass looked at do not read as empty"
    );

    let found = search(&wallet, &chain, Plan::default(), &seed)
        .await
        .expect("the search ends well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 12,
            passes: 2,
        }
    );
    assert_eq!(platform.p2pqkh_balance().proven, 32 * CREDITS);
}

#[tokio::test]
async fn should_end_as_unresolved_when_passes_keep_leaving_a_state_unknown() {
    let (wallet, _store) = wallet_that_looked().await;
    let chain = chain_with_used(0);
    let unresolved = Plan {
        unresolved: Some(0),
        ..Default::default()
    };

    let found = search(&wallet, &chain, unresolved, &no_seed)
        .await
        .expect("the passes end well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Unresolved,
            derived: 0,
            passes: 3,
        }
    );
    assert!(!found.is_complete());
    assert!(found.may_miss_credits());
    assert!(!follows_changes(&wallet).await);
}

/// A state the wallet read from its store says what an address held when it was written, not
/// what it holds now: a pass that leaves such an address unresolved has not looked at it.
#[tokio::test]
async fn should_not_read_as_complete_while_a_stored_state_was_not_looked_at_again() {
    let (wallet, _store) = wallet_that_looked().await;
    let chain = chain_with_used(0);
    let found = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);

    // The wallet starts again and holds a state for every address, from its store.
    let stored = held_by(&wallet).await;
    restart(&wallet, &stored).await;
    assert!(wallet.platform().p2pqkh_balance().is_complete());

    let unresolved = Plan {
        unresolved: Some(0),
        ..Default::default()
    };
    let found = search(&wallet, &chain, unresolved, &no_seed)
        .await
        .expect("the passes end well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Unresolved);
    assert_eq!(found.passes, 3);
}

#[tokio::test]
async fn should_finish_when_a_later_pass_resolves_what_an_earlier_one_left_unknown() {
    let (wallet, _store) = wallet_that_looked().await;
    let chain = chain_with_used(0);

    let passes = AtomicUsize::new(0);
    let found = wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                let first = passes.fetch_add(1, Ordering::SeqCst) == 0;
                let plan = Plan {
                    unresolved: first.then_some(0),
                    ..Default::default()
                };
                pass(&wallet, &chain, plan).await
            },
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 0,
            passes: 2,
        }
    );
}

#[tokio::test]
async fn should_stop_at_the_pass_limit_and_not_read_as_complete() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    let found = platform
        .discover_p2pqkh_addresses_with(KEY_TYPE, &seed, ends(&no_stop()), 1, async || {
            pass(&wallet, &chain, Plan::default()).await
        })
        .await
        .expect("the search ends well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::PassLimit,
            derived: GAP,
            passes: 1,
        }
    );
    assert!(!found.is_complete());
    assert!(!platform.p2pqkh_balance().is_complete());

    let rest = search(&wallet, &chain, Plan::default(), &seed)
        .await
        .expect("the search ends well");
    assert_eq!(rest.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(platform.p2pqkh_balance().proven, 32 * CREDITS);
}

#[tokio::test]
async fn should_stop_before_its_next_step_when_asked_and_keep_what_it_found() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    // A stop of another search stops none but that one.
    no_stop().stop();

    let stop = P2pqkhDiscoveryStop::new();
    let stopped = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &seed,
            ends(&stop),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                let ran = pass(&wallet, &chain, Plan::default()).await;
                stop.stop();
                ran
            },
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        stopped,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Stopped,
            derived: 0,
            passes: 1,
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(
        used_addresses(&wallet),
        GAP,
        "the pass under way was recorded"
    );

    let found = search(&wallet, &chain, Plan::default(), &seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(found.derived, 32);
}

/// A host stops a search from another thread than the one that started it, and cannot see
/// whether the search has begun. A stop that comes first still ends it.
#[tokio::test]
async fn should_not_begin_when_it_was_stopped_before_its_first_step() {
    let (wallet, _store) = wallet_that_looked().await;
    let stop = P2pqkhDiscoveryStop::new();
    stop.stop();
    assert!(stop.is_stopped());

    let stopped = wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&stop.clone()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        stopped,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Stopped,
            derived: 0,
            passes: 0,
        }
    );
}

#[tokio::test]
async fn should_begin_no_pass_once_asked_to_stop_while_it_derived() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    // A wallet that holds none of its addresses yet, so the search starts by deriving.
    *platform.p2pqkh_book_mut() = P2pqkhAddressBook::default();

    let stop = P2pqkhDiscoveryStop::new();
    let stop_then_give_the_seed = || {
        stop.stop();
        Ok(Zeroizing::new(seed()))
    };
    let stopped = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &stop_then_give_the_seed,
            ends(&stop),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        stopped,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Stopped,
            derived: GAP,
            passes: 0,
        }
    );
    // What it derived before it stopped is held and stored.
    assert_eq!(platform.p2pqkh_addresses().len(), GAP);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

#[tokio::test]
async fn should_run_one_search_at_a_time_and_stop_the_one_that_waits_without_the_other() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(0);

    let release = Notify::new();
    let stop_of_the_first = P2pqkhDiscoveryStop::new();
    let stop_of_the_second = P2pqkhDiscoveryStop::new();
    let passes_of_the_second = AtomicUsize::new(0);
    let first = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop_of_the_first),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            release.notified().await;
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let second = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop_of_the_second),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            passes_of_the_second.fetch_add(1, Ordering::SeqCst);
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let stop_then_release = async {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            passes_of_the_second.load(Ordering::SeqCst),
            0,
            "the second search waits for the first"
        );
        stop_of_the_second.stop();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        release.notify_one();
    };

    let (first, second, ()) = tokio::join!(first, second, stop_then_release);
    let (first, second) = (first.unwrap(), second.unwrap());
    // The one that waited its turn ended while it waited; the one that ran was not stopped.
    assert_eq!(second.end, P2pqkhDiscoveryEnd::Stopped);
    assert_eq!(second.passes, 0);
    assert_eq!(passes_of_the_second.load(Ordering::SeqCst), 0);
    assert_eq!(first.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(first.passes, 1);
}

#[tokio::test]
async fn should_end_with_wallet_not_found_when_the_wallet_is_removed_while_it_runs() {
    let (manager, wallet, store) = wallet_that_looked_and_manager().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);

    let passes = AtomicUsize::new(0);
    let ended = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                passes.fetch_add(1, Ordering::SeqCst);
                let ran = pass(&wallet, &chain, Plan::default()).await;
                manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
                ran
            },
        )
        .await;
    assert!(
        matches!(ended, Err(PlatformWalletError::WalletNotFound(_))),
        "{ended:?}"
    );
    assert_eq!(passes.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.stored().rows.len(),
        GAP + OTHER_KEY_TYPES.len(),
        "nothing is derived or stored for a removed wallet"
    );
}

#[tokio::test]
async fn should_wait_for_a_turn_another_pass_has_and_end_when_no_pass_is_taken() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(0);

    let asked_for_a_turn = AtomicUsize::new(0);
    let found = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                if asked_for_a_turn.fetch_add(1, Ordering::SeqCst) < 2 {
                    return Ok(P2pqkhDiscoveryPass::Busy);
                }
                pass(&wallet, &chain, Plan::default()).await
            },
        )
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(found.passes, 1, "a turn it did not get is no pass");
    assert_eq!(asked_for_a_turn.load(Ordering::SeqCst), 3);

    let (wallet, _store) = wallet_that_looked().await;
    let closed = wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || Ok(P2pqkhDiscoveryPass::Closed),
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        closed,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 0,
        }
    );
}

/// Another pass, the background loop's, may run between two steps of a search and find what
/// the search was looking for. The search takes it: it derives past the address that pass
/// found used, and ends once nothing is missing.
#[tokio::test]
async fn should_take_what_a_pass_of_another_caller_found_while_it_waited() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    let found = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                // The turn is another's, whose pass runs over the wallet meanwhile.
                pass(&wallet, &chain, Plan::default()).await?;
                Ok(P2pqkhDiscoveryPass::Busy)
            },
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 32,
            passes: 0,
        }
    );
    assert_eq!(platform.p2pqkh_balance().proven, 32 * CREDITS);
}

#[tokio::test(start_paused = true)]
async fn should_fail_when_other_passes_keep_the_turn() {
    let (wallet, _store) = wallet_that_looked().await;
    let began = tokio::time::Instant::now();

    let refused = wallet
        .platform()
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || Ok(P2pqkhDiscoveryPass::Busy),
        )
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::AddressSync(_))),
        "{refused:?}"
    );
    assert!(began.elapsed() >= Duration::from_secs(120));
}

#[tokio::test]
async fn should_refuse_a_seed_of_another_wallet_and_the_failure_of_the_seed_s_source() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(1);

    let unreadable = || {
        Err(PlatformWalletError::KeyDerivation(
            "the keychain is locked".to_string(),
        ))
    };
    let refused = search(&wallet, &chain, Plan::default(), &unreadable).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::KeyDerivation(_))),
        "{refused:?}"
    );

    let foreign = || Ok(Zeroizing::new([7u8; 64]));
    let refused = search(&wallet, &chain, Plan::default(), &foreign).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::SeedMismatch { .. })),
        "{refused:?}"
    );
    assert_eq!(
        platform.p2pqkh_addresses().len(),
        GAP,
        "nothing was derived"
    );
    assert_eq!(
        platform.p2pqkh_addresses_to_derive(KEY_TYPE).await.unwrap(),
        1,
        "the pass before the refusal marked the address used, and the wallet says it lacks one"
    );
}

#[tokio::test]
async fn should_derive_and_run_no_pass_on_a_network_without_the_address_type() {
    let since = PlatformAddress::P2pqkh(Default::default()).initial_protocol_version();
    let (_, wallet, _store) =
        registered_wallet_and_manager_on(cold_mock_sdk_on_network_at(since - 1)).await;
    let platform = wallet.platform();

    // The wallet holds the addresses it derived when it was registered: nothing to do.
    let dormant = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        dormant,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::NetworkWithoutAddressType,
            derived: 0,
            passes: 0,
        }
    );
    assert!(!dormant.is_complete());
    assert!(
        !dormant.may_miss_credits(),
        "no credit can be at such an address on this network"
    );

    // A wallet that holds none, as one registered on a host that did not store them yet, is
    // handed them ahead of the network.
    *platform.p2pqkh_book_mut() = P2pqkhAddressBook::default();
    let asked = AtomicUsize::new(0);
    let derived = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &counting_seed(&asked),
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(
        derived,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::NetworkWithoutAddressType,
            derived: GAP,
            passes: 0,
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(platform.p2pqkh_addresses().len(), GAP);
}

#[tokio::test]
async fn should_take_the_manager_s_turn_for_a_pass_and_run_none_while_the_sync_is_closed() {
    let (manager, wallet, _store) = wallet_that_looked_and_manager().await;
    let sync = manager.platform_address_sync();

    let unknown = sync
        .discover_p2pqkh_addresses(&[9u8; 32], KEY_TYPE, &no_seed, &no_stop())
        .await;
    assert!(
        matches!(unknown, Err(PlatformWalletError::WalletNotFound(_))),
        "{unknown:?}"
    );

    let quiesced = sync.quiesce_held().await.expect("no pass is in flight");
    let closed = sync
        .discover_p2pqkh_addresses(&wallet.wallet_id(), KEY_TYPE, &no_seed, &no_stop())
        .await
        .expect("the search ends well");
    assert_eq!(
        closed,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 0,
        }
    );
    assert!(!sync.is_syncing(), "the turn was given back");
    drop(quiesced);
}

/// With the turn free the manager's search runs a real balance pass. The mock SDK of this
/// fixture answers none of its requests, so the pass fails: the search returns that error and
/// gives the turn back.
#[tokio::test]
async fn should_return_the_error_of_the_manager_s_pass_and_give_the_turn_back() {
    let (manager, wallet, _store) = wallet_that_looked_and_manager().await;
    let sync = manager.platform_address_sync();

    let failed = sync
        .discover_p2pqkh_addresses(&wallet.wallet_id(), KEY_TYPE, &no_seed, &no_stop())
        .await;
    assert!(failed.is_err(), "{failed:?}");
    assert!(!sync.is_syncing(), "the turn was given back");
}

#[tokio::test(start_paused = true)]
async fn should_wait_for_the_manager_s_turn_while_another_pass_has_it() {
    let (manager, wallet, _store) = wallet_that_looked_and_manager().await;
    let sync = manager.platform_address_sync();
    assert!(sync.wedge_sync_slot_for_test());

    let refused = sync
        .discover_p2pqkh_addresses(&wallet.wallet_id(), KEY_TYPE, &no_seed, &no_stop())
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::AddressSync(_))),
        "{refused:?}"
    );
    assert!(sync.is_syncing(), "the other pass still has the turn");
    sync.release_sync_slot_for_test();

    // A stop ends the wait for the turn.
    assert!(sync.wedge_sync_slot_for_test());
    let stop = P2pqkhDiscoveryStop::new();
    let wallet_id = wallet.wallet_id();
    let (stopped, ()) = tokio::join!(
        sync.discover_p2pqkh_addresses(&wallet_id, KEY_TYPE, &no_seed, &stop),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            stop.stop();
        }
    );
    assert_eq!(
        stopped.expect("the search ends well").end,
        P2pqkhDiscoveryEnd::Stopped
    );
    sync.release_sync_slot_for_test();
}

/// Addresses of a key type the search was not asked for are the wallet's too: a branch that
/// holds a used address is completed, whichever key type the search names.
#[tokio::test]
async fn should_complete_a_branch_of_another_key_type_the_wallet_holds_addresses_of() {
    let (wallet, _store) = registered_wallet().await;
    let platform = wallet.platform();
    let other = KeyType::ML_DSA_65_ECDSA_P384;
    let branch = P2pqkhAddressBranch::new(0, other);
    let mut chain = Chain {
        tip: 10,
        ..Default::default()
    };
    for address_index in 0..25 {
        let hash =
            derive_p2pqkh_address_from_seed(&seed(), Network::Testnet, branch.slot(address_index))
                .unwrap();
        pay(&mut chain, hash, CREDITS);
    }
    // Another caller derived the first addresses of that key type.
    assert_eq!(
        platform
            .derive_p2pqkh_addresses(&seed(), other)
            .await
            .unwrap()
            .len(),
        GAP
    );

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    // The first pass finds 20 of them used and the search derives 20 more, the second finds
    // the other 5 and it derives up to index 44, and the third finds none.
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 25,
            passes: 3,
        }
    );
    assert_eq!(platform.p2pqkh_balance().proven, 25 * CREDITS);
    assert_eq!(platform.p2pqkh_addresses_to_derive(other).await.unwrap(), 0);
}

/// A wallet restored from its phrase holds addresses of the default key type. Another app with
/// the same phrase received at the other two: one search finds those credits too, and the
/// wallet uses the key types from then on.
#[tokio::test]
async fn should_find_credits_at_every_key_type_of_a_restored_wallet() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    let [slh_dsa, composite] = OTHER_KEY_TYPES;
    let mut chain = chain_with_used(1);
    pay(&mut chain, address_of(slh_dsa, 3), CREDITS);
    for address_index in 0..25 {
        pay(&mut chain, address_of(composite, address_index), CREDITS);
    }

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert!(!found.may_miss_credits());
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the seed is read once");
    assert_eq!(platform.p2pqkh_balance().proven, 27 * CREDITS);
    assert_eq!(used_addresses(&wallet), 27);
    for key_type in [KEY_TYPE, slh_dsa, composite] {
        assert_eq!(
            platform.p2pqkh_addresses_to_derive(key_type).await.unwrap(),
            0,
            "{key_type}"
        );
        assert!(platform.p2pqkh_receive_address(0, key_type).await.is_ok());
    }
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

/// What a pass proves of a key type it finds in use is the wallet's at once: a search that ends
/// there, and a restart, lose none of the credits.
#[tokio::test]
async fn should_keep_and_store_what_the_look_found_when_the_search_stops_after_it() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    let [slh_dsa, _] = OTHER_KEY_TYPES;
    let mut chain = chain_with_used(0);
    pay(&mut chain, address_of(slh_dsa, 3), CREDITS);

    let stop = P2pqkhDiscoveryStop::new();
    let found = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &|| Ok(Zeroizing::new(seed())),
            ends(&stop),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                let ran = pass(&wallet, &chain, Plan::default()).await;
                stop.stop();
                ran
            },
        )
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Stopped);
    assert_eq!(platform.p2pqkh_balance().proven, CREDITS);
    assert_eq!(platform.p2pqkh_addresses().len(), 2 * GAP);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);

    restart(&wallet, &store.stored()).await;
    pay(&mut chain, address_of(slh_dsa, 4), CREDITS);
    pass(&wallet, &chain, Plan::default())
        .await
        .expect("a pass with no search and no seed");
    assert_eq!(platform.p2pqkh_balance().proven, 2 * CREDITS);
}

/// Addresses the store did not take are not the wallet's: it offers none of them, and the next
/// pass looks again.
#[tokio::test]
async fn should_look_again_when_the_store_refused_what_the_look_found() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    let [slh_dsa, _] = OTHER_KEY_TYPES;
    let mut chain = chain_with_used(0);
    pay(&mut chain, address_of(slh_dsa, 0), CREDITS);
    let branches = OTHER_KEY_TYPES.map(|key_type| P2pqkhAddressBranch::new(0, key_type));
    platform
        .look_at_p2pqkh_branches(&seed(), &branches)
        .await
        .expect("the look");
    // While the store has the write, and could still refuse it, the wallet holds none of them.
    let during = {
        let wallet = Arc::clone(&wallet);
        move || assert_eq!(wallet.platform().p2pqkh_book().len(), GAP)
    };
    *store.during_next_write.lock().unwrap() = Some(Box::new(during));
    store.refuse_next_write.store(true, Ordering::SeqCst);
    pass(&wallet, &chain, Plan::default())
        .await
        .expect("the pass");
    assert!(store.during_next_write.lock().unwrap().is_none());
    assert_eq!(platform.p2pqkh_book().len(), GAP);
    assert_eq!(platform.p2pqkh_addresses_awaiting_storage().len(), GAP);
    assert!(platform.p2pqkh_receive_address(0, slh_dsa).await.is_err());

    // A search says so, instead of blaming the network.
    let refused = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                store.refuse_next_write.store(true, Ordering::SeqCst);
                pass(&wallet, &chain, Plan::default()).await
            },
        )
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::Persistence(_))),
        "{refused:?}"
    );

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(platform.p2pqkh_balance().proven, CREDITS);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

/// Key types nobody used cost the wallet one look: it keeps the first address of each, which it
/// neither lists nor counts nor offers, and reads no seed for them again, also after a restart.
#[tokio::test]
async fn should_look_at_unused_key_types_once_and_keep_only_their_first_address() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    let chain = chain_with_used(0);

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    assert_eq!(
        found,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::Complete,
            derived: 0,
            passes: 1,
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(platform.p2pqkh_addresses().len(), GAP);
    assert!(platform.p2pqkh_balance().is_complete());
    assert_eq!(platform.p2pqkh_book().len(), GAP + OTHER_KEY_TYPES.len());
    for key_type in OTHER_KEY_TYPES {
        assert!(platform
            .p2pqkh_book()
            .contains(&PlatformAddress::P2pqkh(address_of(key_type, 0))));
        let offered = platform.p2pqkh_receive_address(0, key_type).await;
        assert!(
            matches!(offered, Err(PlatformWalletError::AddressNotFound(_))),
            "{offered:?}"
        );
    }

    restart(&wallet, &store.stored()).await;
    let found = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
}

/// Another app takes a key type into use after the wallet looked at it. A pass sees the first
/// address used, and the next search finds the others.
#[tokio::test]
async fn should_notice_when_an_unused_key_type_comes_into_use_later() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let mut chain = chain_with_used(0);
    let found = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);

    let [_, composite] = OTHER_KEY_TYPES;
    pay(&mut chain, address_of(composite, 0), CREDITS);
    pay(&mut chain, address_of(composite, 1), CREDITS);
    pass(&wallet, &chain, Plan::default())
        .await
        .expect("the pass");
    assert_eq!(platform.p2pqkh_balance().proven, CREDITS);

    let asked = AtomicUsize::new(0);
    let found = search(&wallet, &chain, Plan::default(), &counting_seed(&asked))
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(platform.p2pqkh_balance().proven, 2 * CREDITS);
}

/// A pass that could not say what an address holds, or did not read the changes since its scan,
/// has not shown a key type unused: nothing is kept of the look and the search is not complete.
#[tokio::test]
async fn should_not_count_a_look_a_pass_did_not_settle() {
    for plan in [
        Plan {
            // The place of an address of another key type, past the 20 of the default one.
            unresolved: Some(5),
            ..Default::default()
        },
        Plan {
            catch_up_fails: true,
            ..Default::default()
        },
    ] {
        let (wallet, store) = registered_wallet().await;
        let chain = chain_with_used(0);
        let found = search(&wallet, &chain, plan, &|| Ok(Zeroizing::new(seed())))
            .await
            .expect("the passes end well");
        assert_eq!(found.end, P2pqkhDiscoveryEnd::Unresolved);
        assert!(found.may_miss_credits());
        assert_eq!(store.stored().rows.len(), GAP);

        // The addresses to look at are still at hand: the next good pass settles them.
        let found = search(&wallet, &chain, Plan::default(), &no_seed)
            .await
            .expect("the search ends well");
        assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
        assert_eq!(store.stored().rows.len(), GAP + OTHER_KEY_TYPES.len());
    }
}

/// A pass that was under way when the wallet took up the addresses to look at did not ask about
/// them. It says nothing of them, however well it ended.
#[tokio::test]
async fn should_not_count_a_pass_that_began_before_the_look() {
    let (wallet, store) = registered_wallet().await;
    let platform = wallet.platform();
    let chain = chain_with_used(0);
    let branches = OTHER_KEY_TYPES.map(|key_type| P2pqkhAddressBranch::new(0, key_type));
    platform
        .run_pass(None, async |provider, config, last_scan| {
            platform
                .look_at_p2pqkh_branches(&seed(), &branches)
                .await
                .expect("the look");
            pass_over(&chain, NOW, Plan::default(), provider, config, last_scan).await
        })
        .await
        .expect("the pass");
    assert!(platform.p2pqkh_book().is_looking());
    assert_eq!(store.stored().rows.len(), GAP);

    let found = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!((found.end, found.passes), (P2pqkhDiscoveryEnd::Complete, 1));
    assert_eq!(store.stored().rows.len(), GAP + OTHER_KEY_TYPES.len());
}

/// A pass records what it found in the wallet also when the store refuses it. The search then
/// must not say that everything is found and kept.
#[tokio::test]
async fn should_not_read_as_complete_while_the_store_did_not_take_what_a_pass_found() {
    let (wallet, store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(1);
    // The addresses past the used one are derived before the store starts to refuse.
    assert_eq!(derive(&wallet).await, 0);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    let passes = AtomicUsize::new(0);
    let refused = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                // The store refuses what the second pass, the last one, found.
                if passes.fetch_add(1, Ordering::SeqCst) == 1 {
                    store.refuse_next_write.store(true, Ordering::SeqCst);
                }
                pass(&wallet, &chain, Plan::default()).await
            },
        )
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::Persistence(_))),
        "{refused:?}"
    );
    assert!(!nothing_awaits_storage(&wallet));

    // The next balance pass, anyone's, writes the rows again.
    pass(&wallet, &chain, Plan::default()).await.unwrap();
    assert!(nothing_awaits_storage(&wallet));
    let found = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

/// A pass of another caller that makes the search wait counts against the same limit as a turn
/// it does not get, and what the search finds meanwhile starts the limit again.
#[tokio::test(start_paused = true)]
async fn should_limit_the_wait_without_progress_and_not_the_wait_in_all() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    // Another caller's passes each take 100 seconds, and each lets the search derive more.
    let found = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            async || {
                tokio::time::sleep(Duration::from_secs(100)).await;
                pass(&wallet, &chain, Plan::default()).await?;
                Ok(P2pqkhDiscoveryPass::Busy)
            },
        )
        .await
        .expect("three waits of 100 seconds, each with something found");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(found.derived, 32);

    // A pass of another caller that holds the wallet for longer than the limit.
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let another_pass = platform.provider.write().await;
    let began = tokio::time::Instant::now();
    let refused = platform
        .discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends(&no_stop()),
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        )
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::AddressSync(_))),
        "{refused:?}"
    );
    let waited = began.elapsed();
    assert!(
        (Duration::from_secs(120)..Duration::from_secs(121)).contains(&waited),
        "{waited:?}"
    );
    drop(another_pass);
}

/// A shutdown gives a search a few seconds to end, so it must end a wait for a pass that holds
/// the wallet, and not only be seen between two steps.
#[tokio::test(start_paused = true)]
async fn should_end_a_search_that_waits_for_the_wallet_when_the_manager_shuts_down() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let another_pass = platform.provider.write().await;
    let (stop, closed) = (no_stop(), no_stop());
    let ends = P2pqkhDiscoveryEnds {
        stop: &stop,
        closed: &closed,
    };
    let began = tokio::time::Instant::now();
    let (ended, ()) = tokio::join!(
        platform.discover_p2pqkh_addresses_with(
            KEY_TYPE,
            &no_seed,
            ends,
            P2PQKH_DISCOVERY_PASS_LIMIT,
            no_pass,
        ),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            closed.stop();
        }
    );
    assert_eq!(
        ended.expect("the search ends well").end,
        P2pqkhDiscoveryEnd::SyncClosed
    );
    let waited = began.elapsed();
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    drop(another_pass);
}

/// A manager that shuts down ends the search it has under way.
#[tokio::test(start_paused = true)]
async fn should_end_a_search_when_the_manager_shuts_its_sync_down() {
    let (manager, wallet, _store) = wallet_that_looked_and_manager().await;
    let sync = manager.platform_address_sync();
    // Another pass has the turn, so the search waits and is between two of its steps.
    assert!(sync.wedge_sync_slot_for_test());

    let wallet_id = wallet.wallet_id();
    let stop = no_stop();
    let (ended, drained) = tokio::join!(
        sync.discover_p2pqkh_addresses(&wallet_id, KEY_TYPE, &no_seed, &stop),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            sync.quiesce_sealed_within(Duration::from_secs(2)).await
        }
    );
    assert_eq!(
        ended.expect("the search ends well").end,
        P2pqkhDiscoveryEnd::SyncClosed
    );
    assert!(!drained, "the other pass never gave its turn back");
    sync.release_sync_slot_for_test();

    // No search starts afterwards, for a wallet that would need its seed either.
    *wallet.platform().p2pqkh_book_mut() = P2pqkhAddressBook::default();
    let refused = sync
        .discover_p2pqkh_addresses(&wallet_id, KEY_TYPE, &no_seed, &stop)
        .await
        .expect("the search ends well");
    assert_eq!(
        refused,
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 0,
        }
    );
    assert!(wallet.platform().p2pqkh_addresses().is_empty());
}

/// Lets the other futures of a `join!` run until they wait for something.
async fn let_the_others_run() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// A reset leaves the wallet without balances until its host asks for a sync. A search that
/// was in a pass when the reset was asked for ends before the reset clears anything, and
/// writes nothing after it.
#[tokio::test]
async fn should_end_before_a_reset_of_the_sync_state_clears_and_write_nothing_after_it() {
    let (wallet, store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);
    let asked = AtomicUsize::new(0);
    let seed = counting_seed(&asked);

    let in_a_pass = Notify::new();
    let passes = AtomicUsize::new(0);
    let stop = no_stop();
    let search_under_way = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &seed,
        ends(&stop),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            passes.fetch_add(1, Ordering::SeqCst);
            in_a_pass.notify_one();
            // The reset is asked for while this pass runs.
            let_the_others_run().await;
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let reset = async {
        in_a_pass.notified().await;
        platform.reset_sync_state().await
    };

    let (ended, reset) = tokio::join!(search_under_way, reset);
    reset.expect("the reset");
    assert_eq!(
        ended.expect("the search ends well"),
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 1,
        }
    );
    assert_eq!(passes.load(Ordering::SeqCst), 1);
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "nothing is derived after it"
    );
    assert_eq!(platform.p2pqkh_balance().proven, 0, "the reset stands");
    assert_eq!(platform.p2pqkh_addresses().len(), GAP);
    assert!(store.stored().rows.values().all(|row| row.funds.is_none()));

    // A search started after the reset returned runs.
    let found = search(&wallet, &chain, Plan::default(), &seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);
    assert_eq!(platform.p2pqkh_balance().proven, 32 * CREDITS);
}

/// The case the review found: a reset while one search runs and another waits its turn. The
/// one that waited must not sync the balances in again after the reset.
#[tokio::test]
async fn should_end_a_search_that_waited_its_turn_while_the_sync_state_was_reset() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);

    let in_a_pass = Notify::new();
    let passes_of_the_second = AtomicUsize::new(0);
    let stop_of_the_first = no_stop();
    let stop_of_the_second = no_stop();
    let first = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop_of_the_first),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            in_a_pass.notify_one();
            // The second search and the reset both wait for this one by the time it ends.
            let_the_others_run().await;
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let second = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop_of_the_second),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            passes_of_the_second.fetch_add(1, Ordering::SeqCst);
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let reset = async {
        in_a_pass.notified().await;
        platform.reset_sync_state().await
    };

    let (first, second, reset) = tokio::join!(first, second, reset);
    reset.expect("the reset");
    assert_eq!(first.unwrap().end, P2pqkhDiscoveryEnd::SyncClosed);
    assert_eq!(
        second.unwrap(),
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 0,
        }
    );
    assert_eq!(passes_of_the_second.load(Ordering::SeqCst), 0);
    assert_eq!(platform.p2pqkh_balance().proven, 0, "the reset stands");
}

/// A search started while a reset clears waits for it, and ends too: its host asked for it
/// before the reset returned.
#[tokio::test]
async fn should_end_a_search_started_while_a_reset_of_the_sync_state_runs() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();

    let reset_under_way = platform
        .hold_p2pqkh_discoveries_for_a_reset()
        .await
        .expect("no search runs");
    let stop = no_stop();
    let started_meanwhile = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        no_pass,
    );
    let (ended, ()) = tokio::join!(started_meanwhile, async {
        let_the_others_run().await;
        drop(reset_under_way);
    });
    assert_eq!(
        ended.expect("the search ends well"),
        P2pqkhDiscovery {
            end: P2pqkhDiscoveryEnd::SyncClosed,
            derived: 0,
            passes: 0,
        }
    );
}

/// A reset that begins while a search waits for the pass under way ends it, also when that pass
/// left nothing to do: the wallet is about to hold none of what the search would vouch for.
#[tokio::test]
async fn should_not_read_as_complete_when_a_reset_began_while_it_looked_at_the_wallet() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(0);
    let found = search(&wallet, &chain, Plan::default(), &no_seed)
        .await
        .expect("the search ends well");
    assert_eq!(found.end, P2pqkhDiscoveryEnd::Complete);

    let pass_under_way = platform.provider.write().await;
    let stop = no_stop();
    let looks_again = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        no_pass,
    );
    let (ended, reset, ()) = tokio::join!(
        looks_again,
        async {
            let_the_others_run().await;
            platform.reset_sync_state().await
        },
        async {
            // Both wait by now: the search for this lock, the reset for the search.
            let_the_others_run().await;
            let_the_others_run().await;
            drop(pass_under_way);
        },
    );
    reset.expect("the reset");
    assert_eq!(
        ended.expect("the search ends well").end,
        P2pqkhDiscoveryEnd::SyncClosed
    );
}

/// A search in a step that takes long does not hold a reset up for good: the reset gives up,
/// says the state is busy and resets nothing, and the search still ends.
#[tokio::test(start_paused = true)]
async fn should_refuse_a_reset_as_busy_when_the_search_does_not_end_in_time() {
    let (wallet, _store) = wallet_that_looked().await;
    let platform = wallet.platform();
    let chain = chain_with_used(1);

    let in_a_pass = Notify::new();
    let stop = no_stop();
    let slow_search = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            in_a_pass.notify_one();
            // A pass on a slow network.
            tokio::time::sleep(Duration::from_secs(300)).await;
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let reset = async {
        in_a_pass.notified().await;
        platform.reset_sync_state().await
    };

    let (ended, reset) = tokio::join!(slow_search, reset);
    assert!(
        matches!(reset, Err(PlatformWalletError::PlatformAddressStateBusy)),
        "{reset:?}"
    );
    assert_eq!(
        ended.expect("the search ends well").end,
        P2pqkhDiscoveryEnd::SyncClosed
    );
    assert_eq!(
        platform.p2pqkh_balance().proven,
        CREDITS,
        "nothing was reset, and the pass under way was recorded"
    );
    // With no search in its way the reset runs.
    platform.reset_sync_state().await.expect("the reset");
    assert_eq!(platform.p2pqkh_balance().proven, 0);
}

/// The manager's reset ends a search of the wallet through the wallet's own reset.
#[tokio::test]
async fn should_end_a_search_when_the_manager_resets_the_sync_state() {
    let (manager, wallet, _store) = wallet_that_looked_and_manager().await;
    let platform = wallet.platform();
    let chain = chain_with_used(32);

    let in_a_pass = Notify::new();
    let stop = no_stop();
    let search_under_way = platform.discover_p2pqkh_addresses_with(
        KEY_TYPE,
        &no_seed,
        ends(&stop),
        P2PQKH_DISCOVERY_PASS_LIMIT,
        async || {
            in_a_pass.notify_one();
            let_the_others_run().await;
            pass(&wallet, &chain, Plan::default()).await
        },
    );
    let reset = async {
        in_a_pass.notified().await;
        manager.reset_platform_address_sync_state().await
    };

    let (ended, reset) = tokio::join!(search_under_way, reset);
    reset.expect("the reset");
    let ended = ended.expect("the search ends well");
    assert_eq!(ended.end, P2pqkhDiscoveryEnd::SyncClosed);
    assert_eq!(ended.passes, 1);
    assert_eq!(platform.p2pqkh_balance().proven, 0, "the reset stands");
}
