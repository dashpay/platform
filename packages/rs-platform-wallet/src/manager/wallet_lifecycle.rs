//! Wallet creation, registration, and removal on [`PlatformWalletManager`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_spv::chain::CheckpointManager;
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Network;

#[cfg(any(feature = "bls", feature = "eddsa"))]
use crate::changeset::ProviderKeyExtendedPubKey;
use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, ClientWalletStartState, CoreChangeSet,
    PersistenceCapabilities, PlatformAddressChangeSet, PlatformWalletChangeSet,
    PlatformWalletPersistence, PrivateContactRequestsPosition, ProviderKeyAccountEntry,
    WalletMetadataEntry,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::mnemonic::parse_mnemonic_any_language;
use crate::wallet::platform_addresses::P2pqkhAddressBook;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

use super::PlatformWalletManager;

/// The error a registration of an already-registered wallet returns.
///
/// Built from the upstream variant `insert_wallet` would have produced, so the
/// pre-read check and the insert itself are indistinguishable to the caller —
/// which of the two answers first is an ordering detail, not a contract.
fn already_registered(wallet_id: WalletId) -> PlatformWalletError {
    PlatformWalletError::WalletAlreadyExists(
        key_wallet_manager::WalletError::WalletExists(wallet_id).to_string(),
    )
}

/// Test-only rendezvous fired inside [`PlatformWalletManager::remove_wallet_with_teardown`],
/// between the inner-manager removal and the public-map removal.
///
/// That window is exactly where a concurrent same-id `register_wallet` can
/// publish a NEW generation into both maps — the id is free in the inner
/// manager from the moment the removal above completes, and nothing gates
/// registration. Reproducing it deterministically from outside is not possible:
/// the window is bounded by two *different* synchronization domains — the
/// inner manager's lock and the public map's `ArcSwap` publication — and a
/// test holds no lock that could park the remover between them without also
/// stalling the registration's own publish. A rendezvous is therefore the
/// only way to pin this ordering without a sleep or a completion-order race.
///
/// Compiled under `cfg(test)` only: neither this static nor its call site
/// exists in a production build, and it is not part of any public API.
#[cfg(test)]
pub(crate) type RemoveWalletMidpointHook = Box<
    dyn Fn(
            &WalletId,
            &Arc<WalletGeneration>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

#[cfg(test)]
pub(crate) static REMOVE_WALLET_MIDPOINT_HOOK: std::sync::Mutex<Option<RemoveWalletMidpointHook>> =
    std::sync::Mutex::new(None);

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Create a PlatformWallet from a BIP39 mnemonic phrase and the wallet's
    /// optional BIP-39 passphrase (the "25th word"; `""` for none).
    ///
    /// The mnemonic's language is auto-detected by trying each
    /// supported BIP-39 wordlist in turn (see
    /// [`parse_mnemonic_any_language`]). The passphrase is part of the seed,
    /// so the same phrase with another passphrase is another wallet with
    /// another id, and `""` is the wallet, and the id, this method created
    /// before it took a passphrase. For out-of-band seed material use
    /// [`Self::create_wallet_from_seed_bytes`].
    ///
    /// The passphrase is not kept: the wallet holds no key material once it is
    /// registered, and everything derived later comes from what the host's
    /// mnemonic resolver returns. A host that creates a wallet with a
    /// passphrase must return the same passphrase from its resolver, or the
    /// wallet derives the keys of another wallet.
    ///
    /// `birth_height_override` controls SPV's compact-filter scan
    /// window for the new wallet. `None` (the default for fresh
    /// wallets) resolves the birth height from SPV's current
    /// confirmed header tip, so the scan window is `[H_now, ∞)` and
    /// anything funded before init is invisible — **but** when SPV is
    /// not running yet or header state is unavailable (e.g. wallet
    /// created before the SPV client is started), it falls back to
    /// the latest network checkpoint height, keeping the scan near
    /// the chain head instead of rescanning from genesis. `Some(0)`
    /// always requests a full historical scan from genesis (use
    /// sparingly — expensive on long-lived chains, but required when
    /// an address may have received funds before the wallet was first
    /// registered). `Some(h)` pins the scan start to a specific block
    /// height, useful when a known funding block is on record.
    pub async fn create_wallet_from_mnemonic(
        &self,
        mnemonic_phrase: &str,
        passphrase: &str,
        network: Network,
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        // Built from the seed, not with `Wallet::from_mnemonic`: key-wallet's
        // mnemonic wallet always derives without a passphrase. Both read the
        // same root key off the same seed, so `""` keeps its id and accounts.
        //
        // The seed is wiped here, before registration: nothing after this
        // block needs it, and registration awaits.
        let wallet = {
            let seed = parse_mnemonic_any_language(mnemonic_phrase)
                .map_err(|e| {
                    PlatformWalletError::WalletCreation(format!("Invalid mnemonic: {}", e))
                })?
                .to_seed(passphrase);
            Wallet::from_seed_bytes(*seed, network, accounts).map_err(|e| {
                PlatformWalletError::WalletCreation(format!(
                    "Failed to create wallet from mnemonic: {}",
                    e
                ))
            })?
        };
        self.register_wallet(wallet, birth_height_override).await
    }

    /// Create a PlatformWallet from raw seed bytes, initialize persisted
    /// state, register it with the manager and return an `Arc` handle.
    ///
    /// See [`Self::create_wallet_from_mnemonic`] for the
    /// `birth_height_override` semantics. `None` scans from the
    /// current SPV tip forward when SPV is running, otherwise from
    /// the latest network checkpoint; `Some(h)` is for callers that need to see funding
    /// deposited before the wallet was registered (e.g. a long-lived
    /// bank address pre-funded with testnet duffs).
    pub async fn create_wallet_from_seed_bytes(
        &self,
        network: Network,
        // By reference: the named stack copy we hold of the master secret is
        // wrapped in `Zeroizing` and scrubbed on drop. (`[u8; 64]` is `Copy`,
        // so a transient by-value copy still
        // crosses into key-wallet's `from_seed_bytes`, which consumes it into
        // its own zeroizing `Seed`; fully eliminating that residual copy
        // needs `from_seed_bytes` to take `&[u8; 64]` upstream in key-wallet.)
        seed_bytes: &[u8; 64],
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let seed = zeroize::Zeroizing::new(*seed_bytes);
        let wallet = Wallet::from_seed_bytes(*seed, network, accounts).map_err(|e| {
            PlatformWalletError::WalletCreation(format!(
                "Failed to create wallet from seed bytes: {}",
                e
            ))
        })?;
        self.register_wallet(wallet, birth_height_override).await
    }

    /// Register a pre-built `Wallet` with the manager: insert into the
    /// `WalletManager`, build a `PlatformWallet` handle, load persisted
    /// state, and return an `Arc` to the managed wallet.
    ///
    /// `birth_height_override` flows through to both the in-memory
    /// `ManagedWalletInfo` sync checkpoint and the persisted
    /// `WalletMetadataEntry` so the SPV scan window is consistent
    /// across restarts. See [`Self::create_wallet_from_mnemonic`] for
    /// the contract.
    #[allow(clippy::type_complexity)]
    async fn register_wallet(
        &self,
        mut wallet: Wallet,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        // NOTE: the wallet id is NETWORK-SCOPED by construction.
        // `Wallet::from_mnemonic` / `from_seed_bytes` now stamp a
        // network-scoped id (key-wallet folds a domain-tagged,
        // wire-stable network byte into the digest), so the same
        // mnemonic yields a DISTINCT id per network. That makes every
        // downstream `walletId`-keyed structure network-correct by
        // construction — no per-network disambiguation needed in the
        // persistence layer, and network-blind child tables (UTXOs,
        // asset locks, platform addresses) cannot cross-feed
        // between a mnemonic's per-network wallets. The watch-only
        // restore path (`Wallet::new_external_signable`) reuses the
        // persisted id verbatim, so it stays self-consistent across
        // launches.

        // Birth height resolution: explicit override wins; otherwise fall back
        // to SPV's confirmed header tip (default for fresh wallets — they only
        // need to see funding from now on). Before SPV has synced any headers
        // the tip is 0, so a brand-new wallet created at startup would otherwise
        // anchor at genesis and rescan the whole chain. Fall back to the latest
        // hardcoded checkpoint instead, keeping the scan near the chain head.
        let birth_height: u32 = match birth_height_override {
            Some(h) => h,
            None => {
                let tip = self
                    .spv_manager
                    .sync_progress()
                    .await
                    .and_then(|p| p.headers().ok().map(|h| h.tip_height()))
                    .unwrap_or(0);
                if tip > 0 {
                    tip
                } else {
                    CheckpointManager::for_network(self.sdk.network)
                        .checkpoints()
                        .last()
                        .map(|checkpoint| checkpoint.height())
                        .unwrap_or(0)
                }
            }
        };

        // `mut` so the platform-node (Ed25519) pool can be populated in
        // place below, BEFORE the address-pool snapshot is taken.
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, birth_height);

        // The id this wallet is about to occupy. Computed HERE — before
        // `downgrade_to_external_signable` below flips the wallet type, and
        // before `wallet` is moved into `insert_wallet` — because the
        // generation must be born already holding this wallet's fence map.
        //
        // A registration under an id a previous generation held is exactly the
        // remove-and-recreate case: that generation's pending-spend fences
        // protect signed transactions that are still valid and still relayable,
        // so the replacement inherits them rather than starting clean. A first
        // registration finds no entry and gets an empty map.
        let registration_wallet_id = wallet.compute_wallet_id();
        let generation = Arc::new(WalletGeneration::with_fences(
            self.in_broadcast_fences_for(&registration_wallet_id),
        ));

        // Snapshot per-account xpubs and address-pool entries BEFORE
        // the wallet / managed-info are moved into insert_wallet. The
        // persister sees everything needed to rebuild the wallet
        // external-signable (via `Wallet::new_external_signable`) plus populate
        // SwiftData's address table on next launch.
        let account_specs: Vec<(
            key_wallet::account::AccountType,
            key_wallet::bip32::ExtendedPubKey,
        )> = wallet
            .accounts
            .all_accounts()
            .iter()
            .map(|a| (a.account_type, a.account_xpub))
            .collect();
        // Provider key-material accounts (BLS operator keys / EdDSA
        // platform-node keys) live in dedicated `Option` fields on the
        // `AccountCollection` that `all_accounts()` deliberately
        // excludes, so snapshot them separately. They carry a
        // non-secp256k1 extended public key; the persister bincode-
        // encodes it and the restore path rebuilds them watch-only.
        #[allow(unused_mut)]
        let mut provider_key_account_registrations: Vec<ProviderKeyAccountEntry> = Vec::new();
        #[cfg(feature = "bls")]
        if let Some(bls) = wallet
            .accounts
            .bls_account_of_type(key_wallet::account::AccountType::ProviderOperatorKeys)
        {
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: key_wallet::account::AccountType::ProviderOperatorKeys,
                extended_public_key: ProviderKeyExtendedPubKey::Bls(bls.bls_public_key.clone()),
            });
        }
        #[cfg(feature = "eddsa")]
        if let Some(eddsa) = wallet
            .accounts
            .eddsa_account_of_type(key_wallet::account::AccountType::ProviderPlatformKeys)
        {
            // Pre-derive a fixed batch of platform-node public keys while
            // the wallet is still seed-bearing (`downgrade_to_external_signable`
            // hasn't run yet). Ed25519/SLIP-10 is hardened-only, so this
            // pool can never be extended later from the watch-only restore —
            // populating the managed pool now lets those keys ride the
            // normal typed-address persistence pipeline (persisted as
            // `PublicKeyType::EdDSA` core-address rows, rehydrated on load
            // by `restore_core_address_pools`) so the Node Keys screen lists
            // them from persistence with no keychain prompt. A derivation
            // failure here is non-fatal: fall back to an empty batch (the UI
            // then uses its resolver-based "Load Keys" path) rather than
            // aborting the whole wallet registration.
            let derived_platform_node_keys =
                crate::wallet::provider_key_at_index::derive_platform_node_public_keys(
                    &wallet,
                    wallet.network,
                    crate::wallet::provider_key_at_index::PLATFORM_NODE_KEY_PREDERIVE_COUNT,
                )
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        error = %e,
                        "failed to pre-derive platform-node keys at registration; \
                         the Node Keys screen will fall back to the resolver path"
                    );
                    Vec::new()
                });
            // Populate the managed platform-node pool in place, BEFORE the
            // address-pool snapshot below reads `all_managed_accounts()`, so
            // the EdDSA keys are captured as typed core-address rows. A
            // population failure is non-fatal for the same reason the
            // derivation failure above is.
            if let Err(e) = crate::wallet::provider_key_at_index::populate_platform_node_pool(
                &mut wallet_info,
                &derived_platform_node_keys,
                wallet.network,
            ) {
                tracing::warn!(
                    error = %e,
                    "failed to populate the managed platform-node pool at registration; \
                     the Node Keys screen will fall back to the resolver path"
                );
            }
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: key_wallet::account::AccountType::ProviderPlatformKeys,
                extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
                    eddsa.ed25519_public_key.clone(),
                ),
            });
        }
        // Snapshot core (BIP44/CoinJoin/identity/provider/DashPay)
        // address pools. PlatformPayment accounts live in a separate
        // collection on `ManagedWalletInfo` and are handled below.
        let mut address_snapshots: Vec<(
            key_wallet::account::AccountType,
            Vec<(
                key_wallet::managed_account::address_pool::AddressPoolType,
                Vec<key_wallet::AddressInfo>,
            )>,
        )> = wallet_info
            .all_managed_accounts()
            .iter()
            .map(|managed| {
                // `all_managed_accounts()` returns `ManagedAccountRef`;
                // the upstream split made `managed_account_type` a
                // delegating method (it was a field on the pre-split
                // unified `ManagedCoreAccount`).
                let account_type = managed.managed_account_type().to_account_type();
                let pools = managed
                    .managed_account_type()
                    .address_pools()
                    .iter()
                    .map(|pool| {
                        let infos: Vec<key_wallet::AddressInfo> =
                            pool.addresses().values().cloned().collect();
                        (pool.pool_type(), infos)
                    })
                    .collect();
                (account_type, pools)
            })
            .collect();

        // Platform payment (DIP-17) accounts sit in their own
        // collection and each owns a single `AddressPool`. Snapshot
        // them here so the Storage Explorer can show them under the
        // PlatformPayment account row alongside core pools.
        for managed in wallet_info.all_platform_payment_managed_accounts() {
            let account_type = key_wallet::account::AccountType::PlatformPayment {
                account: managed.account,
                key_class: managed.key_class,
            };
            let pool = &managed.addresses;
            let infos: Vec<key_wallet::AddressInfo> = pool.addresses().values().cloned().collect();
            address_snapshots.push((account_type, vec![(pool.pool_type(), infos)]));
        }

        // Network-INDEPENDENT group id, snapshotted BEFORE `wallet` is
        // moved into `insert_wallet` below. The per-network `wallet_id`
        // differs per network for the same seed (see the scoping note
        // above); this digest deliberately omits the network byte
        // (`None`), so every network's wallet for one seed shares it and
        // the persister can group a seed's sibling-network rows by it.
        // Watch-only / external-signable wallets carry no root key, so
        // there's nothing to hash — fall back to the scoped `wallet_id`
        // (a group of one).
        let wallet_group_id = wallet
            .root_extended_pub_key_cow()
            .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
            .unwrap_or(wallet.wallet_id);

        let mut platform_info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: wallet_info,
            generation: Arc::clone(&generation),
            identity_manager: crate::wallet::identity::IdentityManager::new(),
            tracked_asset_locks: std::collections::BTreeMap::new(),
            dpns_name_states: std::collections::BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        // A tracked masternode's collateral may reach this wallet as it syncs:
        // track it now so it is locked when it arrives. Any lock made here is
        // stored with the registration below.
        let registration_locks = platform_info.lock_known_masternode_collaterals(
            &self.tracked_masternodes_service().known_collaterals(),
        );

        // The wallet's `P2pqkh` platform addresses derive from its seed alone
        // (every level of their path is hardened), so the first of them are
        // derived here, the last point at which the wallet holds the seed.
        // They are handed to the wallet and stored with the registration
        // below. A failure is not fatal: the wallet then holds none until it
        // is handed its seed again (`derive_p2pqkh_addresses`).
        //
        // Only on a backend that stores and restores them
        // (`PLATFORM_P2PQKH_ADDRESSES`). On any other the wallet holds none:
        // an address it showed would be one it no longer watches after a
        // restart.
        let stores_p2pqkh_addresses = self
            .persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES);
        let p2pqkh_addresses = if stores_p2pqkh_addresses {
            P2pqkhAddressBook::derive_for_wallet(&wallet).unwrap_or_else(|e| {
                tracing::warn!(
                    error = %e,
                    "failed to derive the wallet's first P2PQKH addresses at registration; \
                     it derives them when it is handed its seed"
                );
                Default::default()
            })
        } else {
            P2pqkhAddressBook::default()
        };

        wallet.downgrade_to_external_signable();

        // Answer a duplicate registration before the read below, not after.
        // Re-registering an existing wallet is a benign no-op the FFI / Swift
        // call sites rely on, and it must stay one: a busy backend would
        // otherwise turn it into a persister error that invites the caller to
        // retry an operation that had nothing to do. `insert_wallet` stays the
        // authority — this only decides which answer the caller gets first, so
        // a wallet registered between the two checks still collides there.
        {
            let wm = self.wallet_manager.read().await;
            if wm.get_wallet_info(&registration_wallet_id).is_some() {
                return Err(already_registered(registration_wallet_id));
            }
        }

        // Read the persisted state BEFORE the wallet exists anywhere the
        // wallet-event producer can see it.
        //
        // The ordering is load-bearing, and the write it protects against is
        // not one this function makes. An exhausted transient read reports
        // `PersisterLoad(Transient)`, which tells the caller nothing was
        // mutated and the registration is safe to re-issue. But
        // `insert_wallet` publishes the wallet into the shared
        // `WalletManager`, and the SPV filter loop scans under that same lock:
        // a wallet whose `synced_height` is behind the chain is picked up by
        // the next batch, whose matches and watermark advance travel the
        // lossless channel to the wallet-event adapter and land in `store()`.
        // Registering first therefore lets a durable write precede the promise
        // that none happened — and the exhausting read is the slow case, so
        // the producer has the most time to commit exactly when the promise is
        // about to be made. Reading first leaves nothing for it to write.
        //
        // The caller owns retry policy for both this read and the `store`
        // further down.
        //
        // The whole per-wallet map is carried across `insert_wallet` rather
        // than sliced here: the authoritative id is the one that call returns,
        // and it is deliberately not assumed equal to `registration_wallet_id`
        // (see the divergence branch below).
        //
        // The same read also yields what the host holds for every persisted
        // wallet: a registration that recreates a wallet the host already has
        // must measure durable writes against the host's cursor, not the one
        // it just built, and keeps the host's DashPay backfill record for the
        // receival accounts it holds (see the seed below).
        //
        // And the private contact request scan state records the host kept
        // marked for this id, its wallet's identities' or those kept after the
        // wallet's removal: a private payment one stands for may still
        // execute, while the identity is added afresh, with no reservation or
        // record of it. Each such identity is held as it is added, before it
        // can send or accept, in every build.
        let load_persister: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        let (mut persisted_platform_addresses, mut host_wallets, retained_markers) =
            match super::run_blocking_load(move || load_persister.load()).await {
                Ok(crate::changeset::ClientStartState {
                    platform_addresses,
                    wallets,
                    retained_private_contact_scan_states,
                    ..
                }) => {
                    let retained_markers = retained_private_payment_markers(
                        registration_wallet_id,
                        &wallets,
                        &retained_private_contact_scan_states,
                    );
                    (
                        platform_addresses,
                        wallets
                            .into_iter()
                            .map(|(id, state)| {
                                (
                                    id,
                                    (
                                        state.wallet_info.metadata.synced_height,
                                        state.dashpay_backfill,
                                    ),
                                )
                            })
                            .collect::<std::collections::BTreeMap<
                                WalletId,
                                (u32, crate::changeset::DashPayBackfillRecord),
                            >>(),
                        retained_markers,
                    )
                }
                Err(e) => {
                    tracing::error!(
                        wallet_id = %hex::encode(registration_wallet_id),
                        transient = e.is_transient(),
                        error = %e,
                        "failed to load persisted wallet state; \
                         registration aborted before the wallet was registered"
                    );
                    return Err(PlatformWalletError::from_load_failure(e));
                }
            };

        // Insert into WalletManager. A duplicate (same network-scoped
        // wallet id already registered) surfaces as the typed
        // `WalletAlreadyExists` so the create FFI / Swift call sites can
        // treat re-registering an existing wallet as a benign no-op
        // instead of substring-matching the error text. Everything else
        // stays `WalletCreation`.
        //
        // The durable cursor is seeded in the same scope as the insert, under
        // the cursor lock taken first (its order: cursor lock, then manager).
        // The insert makes the wallet visible to the scanner and the event
        // adapter; seeding after it would let an adapter commit or a
        // reconcile record a newer durable height first, only for the seed to
        // overwrite it with the creation one.
        //
        // A registration can recreate a wallet the host already holds (the
        // same seed added again on a fresh manager). The host keeps that
        // row's cursor — registration writes no core cursor, and a host
        // preserves `syncedHeight` on the metadata upsert — so the seed is
        // the host's cursor, not the freshly built one. The snapshot above
        // was read before this lock, and a same-id predecessor still
        // registered then may have had a commit accepted since — or a whole
        // same-id registration may have come and gone, creating the row the
        // snapshot did not see. The entry those writes left in
        // `DurableCursors` is what the host holds now, so it wins over the
        // snapshot, row or no row. When the built cursor is lower than the
        // host's, the wallet is in effect reset in memory only: that reset is
        // owed to the host like any other, in this wallet's inherited epoch,
        // and the next DashPay backfill record round carries it, so coverage
        // never reaches disk beside the host's higher cursor
        // (dashpay/platform#4302 review).
        //
        // The host's record is kept only for the receival accounts the
        // recreated wallet actually holds — none, when it is built from the
        // seed. Coverage for an account that is absent while this wallet
        // scans is not coverage: the scan does not watch the account's
        // scripts, and the account-generation guard only stops batches still
        // in flight, not an advance already committed. The host still holds
        // the old record and the account rows, and would restore both beside
        // this wallet's advanced cursor after a crash — so the filtered
        // record is stored BEFORE the wallet is published to the scanner.
        // Those accounts re-arm when they are registered, at the cost of one
        // more backfill.
        //
        // Whether the snapshot held anything to prune is not the whole test,
        // because the snapshot is older than the lock: a same-id registration
        // can have been published after it, established a receival account,
        // stored that account's coverage and been removed again, all before
        // this one publishes. Nothing in this snapshot shows that coverage.
        // An entry in `DurableCursors` is what tells: every publication leaves
        // one and removal keeps it. So with an entry present the host's
        // record is replaced with the one this wallet carries, whatever the
        // snapshot showed (`settle_published_backfill`). The duplicate check
        // runs first, so a wallet still registered under this id never has
        // its record overwritten; every publisher holds the cursor lock, so
        // none can appear between that check and the insert.
        platform_info
            .identity_manager
            .retain_private_payment_markers(retained_markers);
        let created_cursor = platform_info.core_wallet.metadata.synced_height;
        let (snapshot_cursor, mut host_backfill) =
            match host_wallets.remove(&registration_wallet_id) {
                Some((cursor, record)) => (Some(cursor), record),
                None => (None, Default::default()),
            };
        let dropped = super::retain_coverage_for_held_accounts(
            &mut host_backfill,
            &platform_info.core_wallet,
        );
        let wallet_id = {
            let mut durable_cursors = self.durable_cursors.lock().await;
            if self
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&registration_wallet_id)
                .is_some()
            {
                return Err(already_registered(registration_wallet_id));
            }
            let host_backfill = self.settle_published_backfill(
                &mut durable_cursors,
                registration_wallet_id,
                host_backfill,
                dropped,
                created_cursor,
                snapshot_cursor.unwrap_or(created_cursor),
            )?;
            let mut wm = self.wallet_manager.write().await;
            let wallet_id = wm
                .insert_wallet(wallet, platform_info)
                .map_err(|e| match e {
                    key_wallet_manager::WalletError::WalletExists(id) => already_registered(id),
                    other => PlatformWalletError::WalletCreation(format!(
                        "Failed to register wallet in WalletManager: {}",
                        other
                    )),
                })?;
            let host_cursor = durable_cursors
                .get(&wallet_id)
                .map(|entry| entry.height)
                .or(snapshot_cursor)
                .unwrap_or(created_cursor);
            self.inherit_rewind_barrier(&mut wm, &wallet_id);
            if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
                info.dashpay_backfill = host_backfill;
                if created_cursor < host_cursor {
                    let epoch = info.rewind_barrier.epoch();
                    info.dashpay_backfill.owe_cursor(created_cursor, epoch);
                }
            }
            durable_cursors
                .entry(wallet_id)
                .or_insert(crate::changeset::DurableCursor::at(host_cursor));
            wallet_id
        };

        // `insert_wallet` recomputes the id from the (now external-signable)
        // wallet. The two agree by construction — the downgrade flips only the
        // wallet TYPE, and the type's own branch returns the same stamped
        // network-scoped digest — but the fence map is safety state, so a
        // divergence must not silently key it under an id nothing will look up.
        // Alias the same `Arc` under the authoritative id instead: one map,
        // reachable either way.
        debug_assert_eq!(
            wallet_id, registration_wallet_id,
            "the registered wallet id must match the id the fence map was keyed by"
        );
        if wallet_id != registration_wallet_id {
            tracing::error!(
                registered = %hex::encode(wallet_id),
                fenced_as = %hex::encode(registration_wallet_id),
                "wallet id changed across registration; aliasing the in-broadcast \
                 fence map under both"
            );
            let fences = self.in_broadcast_fences_for(&registration_wallet_id);
            self.in_broadcast_fences
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(wallet_id, fences);
        }

        // Now that the authoritative id is known, take this wallet's slice of
        // the snapshot read above and drop the rest.
        let persisted_platform_addresses = persisted_platform_addresses.remove(&wallet_id);

        // Emit metadata + per-account xpubs + per-pool address
        // snapshots to the persister so the watch-only restore path
        // has everything it needs on next launch. The whole
        // registration round travels as a single
        // [`PlatformWalletChangeSet`] through the canonical `store`
        // entry point — backends (FFI, SQLite, in-memory) see one
        // atomic round rather than three side-channel calls.
        //
        // This round is the only record a wallet can be rebuilt
        // watch-only from on next launch, so it is load-bearing: a
        // `store` error rolls back the in-memory insert and aborts
        // registration — same shape as the `load_persisted` /
        // `initialize_from_persisted` failure paths below.

        // `birth_height` was resolved at the top of `register_wallet`
        // and seeded into `ManagedWalletInfo`; reuse it here so the
        // persisted `WalletMetadataEntry` agrees with the in-memory
        // sync checkpoint.
        let mut registration_changeset = PlatformWalletChangeSet {
            wallet_metadata: Some(WalletMetadataEntry {
                network: self.sdk.network,
                wallet_group_id,
                birth_height,
            }),
            account_registrations: account_specs
                .iter()
                .map(|(account_type, account_xpub)| AccountRegistrationEntry {
                    account_type: *account_type,
                    account_xpub: *account_xpub,
                })
                .collect(),
            provider_key_account_registrations,
            core: (!registration_locks.is_empty()).then(|| CoreChangeSet {
                outpoint_locks: registration_locks
                    .into_iter()
                    .map(|outpoint| (outpoint, true))
                    .collect(),
                ..CoreChangeSet::default()
            }),
            platform_addresses: (!p2pqkh_addresses.is_empty()).then(|| PlatformAddressChangeSet {
                p2pqkh_addresses: p2pqkh_addresses.entries(wallet_id),
                ..Default::default()
            }),
            ..Default::default()
        };

        // Every account type contributes at least one pool (external,
        // or a single `Absent` pool for degenerate types); Standard
        // accounts contribute two. Ordering within a pool is by
        // derivation index via `BTreeMap::values`. Empty pools are
        // dropped here so the FFI receiver can match the previous
        // "skip empty pools" semantics without re-deciding it.
        for (account_type, pools) in &address_snapshots {
            for (pool_type, infos) in pools {
                if infos.is_empty() {
                    continue;
                }
                registration_changeset
                    .account_address_pools
                    .push(AccountAddressPoolEntry {
                        account_type: *account_type,
                        pool_type: *pool_type,
                        addresses: infos.clone(),
                    });
            }
        }

        // `store` is not retried here: the caller receives the typed,
        // kind-classified `PersistenceError` and decides.
        if let Err(e) = self.persister.store(wallet_id, registration_changeset) {
            tracing::error!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "failed to persist wallet registration changeset"
            );
            let mut wm = self.wallet_manager.write().await;
            if let Err(remove_err) = self.remove_from_wallet_manager(&mut wm, &wallet_id) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %remove_err,
                    "rollback: remove_wallet failed while unwinding a failed wallet registration"
                );
            }
            return Err(PlatformWalletError::from_store_failure(&*self.persister, e));
        }

        // Build the PlatformWallet handle.
        let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(Arc::clone(
            &self.spv_manager,
        )));

        let persister_dyn: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        let platform_wallet = PlatformWallet::new(
            Arc::clone(&self.sdk),
            wallet_id,
            Arc::clone(&self.wallet_manager),
            generation,
            Arc::clone(&self.lock_notify),
            persister_dyn,
            broadcaster,
            Arc::clone(&self.sync_fault),
            Arc::clone(&self.durable_cursors),
            #[cfg(feature = "shielded")]
            Arc::clone(&self.shielded_coordinator),
        );

        // Before any restore: what the store holds for these addresses is
        // then added to them.
        platform_wallet
            .platform()
            .hold_p2pqkh_addresses(&p2pqkh_addresses);

        // Restore the platform-address provider from the slice read above —
        // the only area wired up today. `from_persisted` skips the live
        // `AddressPool` scan `initialize` would otherwise do. Per-wallet
        // UTXOs / unused asset locks ship in the snapshot but don't have an
        // active restore path yet.
        //
        // A bare `?` here would leave the wallet half-registered exactly as on
        // the read path above, so this too rolls the insert back before
        // bailing. Unlike that path, the registration write has already
        // landed: `PersisterRestore` says so, and promises no re-issue.
        if let Some(persisted) = persisted_platform_addresses {
            if let Err(e) = platform_wallet
                .platform()
                .initialize_from_persisted(persisted)
                .await
            {
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "failed to restore persisted platform-address state"
                );
                let mut wm = self.wallet_manager.write().await;
                if let Err(remove_err) = self.remove_from_wallet_manager(&mut wm, &wallet_id) {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %remove_err,
                        "rollback: remove_wallet failed while unwinding a failed wallet setup"
                    );
                }
                // Wrap the already-typed error rather than stringify it, so
                // its concrete variant and source chain survive.
                return Err(PlatformWalletError::from_restore_failure(e));
            }
        } else {
            platform_wallet.platform().initialize().await;
        }

        let platform_wallet = Arc::new(platform_wallet);

        // Before the wallet is published: hold or restore its private
        // payments (`PlatformWalletManager::hold_or_restore_private_payments`).
        #[cfg(feature = "shielded")]
        self.hold_or_restore_private_payments(&platform_wallet)
            .await;

        // Register the PlatformWallet handle. `rcu` publishes a new map
        // snapshot; the closure can rerun under a concurrent-writer
        // retry, so it must stay pure map manipulation.
        self.wallets.rcu(|wallets| {
            let mut wallets = std::collections::BTreeMap::clone(wallets);
            wallets.insert(wallet_id, Arc::clone(&platform_wallet));
            wallets
        });
        // A store configured since the check above restored the wallets it
        // found published, which this one was not yet.
        #[cfg(feature = "shielded")]
        self.restore_private_payments_configured_since(&platform_wallet)
            .await;

        // Re-seed the lock-free balance atomic from the wallet's inner
        // balance now that the wallet is in `self.wallets`.
        //
        // A wallet added while SPV is already synced (e.g. importing an
        // existing mnemonic with `birth_height = 0`) has its historical
        // funds backfilled by an SPV rescan. `insert_wallet` does not
        // request that rescan — it only publishes the wallet into the shared
        // `WalletManager`; the SPV filter loop reads that same map, finds a
        // wallet whose `synced_height` is behind the chain, and scans it on
        // its next batch. That backfill can therefore complete — emitting the
        // `BlockProcessed` event that carries the post-backfill balance —
        // *before* this wallet lands in `self.wallets`, so
        // `BalanceUpdateHandler` drops those events (the wallet isn't in
        // the map yet) and the atomic stays at zero even though the inner
        // `ManagedWalletInfo` balance is correct. Mirror the inner balance
        // into the atomic here (as `manager::load` does for restored
        // wallets); any later block events are applied normally now that
        // the wallet is mapped.
        //
        // Last writer wins between this seed and the handler: if SPV
        // processes another block between the read below and the `set`, the
        // atomic briefly goes back to the older totals. The next
        // balance-bearing event corrects it, and during the rescan this
        // exists for those arrive continuously.
        {
            let wm = self.wallet_manager.read().await;
            if let Some(info) = wm.get_wallet_info(&wallet_id) {
                let b = &info.core_wallet.balance;
                platform_wallet.balance().set(
                    b.confirmed(),
                    b.unconfirmed(),
                    b.immature(),
                    b.locked(),
                );
            }
        }

        // Registration deliberately runs no identity discovery. The wallet
        // was downgraded to external-signable above, so the resident-key
        // scan (`identity().discover(..)`) cannot derive its first auth key and
        // fails before ever reaching Platform — all it did here was wait on
        // the wallet-manager lock twice, spend one host persistence round
        // and leave a spurious "scan incomplete at index 0" verdict behind
        // (on a host whose persister commit was in flight, that wait
        // stretched a wallet import to minutes). Discovery belongs to the
        // host's startup sequence (`start_wallet_subsystems`: budgeted,
        // master key resolved on demand) or to an explicit
        // `identity().discover_from_seed(..)`.
        Ok(platform_wallet)
    }

    /// Remove a wallet from the manager.
    ///
    /// Runs under the removed generation's lifecycle gate — see
    /// [`remove_wallet_with_teardown`](Self::remove_wallet_with_teardown), of
    /// which this is the no-extra-teardown case.
    pub async fn remove_wallet(
        &self,
        wallet_id: &WalletId,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        self.remove_wallet_with_teardown(wallet_id, |_| {}).await
    }

    /// Remove a wallet from the manager and run `tear_down` on the removed
    /// wallet — both under that generation's exclusive lifecycle gate, as one
    /// linearization point.
    ///
    /// # Why the gate lives here rather than in the caller
    ///
    /// Removing the generation and tearing down the deferred state that names it
    /// (the [`SignedPaymentRegistry`](crate::SignedPaymentRegistry) tokens and
    /// the FFI's finalized-transaction handles) must be indivisible. If they are
    /// two steps, a retained handle can broadcast in the gap: the removal's own
    /// `.await`s (shielded-coordinator and identity-sync unregistration) sit
    /// inside it, `CoreWallet::is_same_generation` passes for a removed
    /// generation (a removed generation matches itself), and the reservation age
    /// guard is disabled once `last_processed_height` returns `None`. So a
    /// payment for a wallet the host already deleted reaches the network.
    ///
    /// Taking the gate *inside* this method rather than leaving it to the caller
    /// is deliberate: `PlatformWalletManager` is public and `SignedPaymentRegistry`
    /// is re-exported, so a direct Rust embedder that never goes through the FFI
    /// would otherwise remove wallets with no exclusion at all, and could
    /// interleave between a payment operation's liveness check and its register
    /// or network action. `tear_down` is the hook that lets the FFI layer sweep
    /// its own process-global handle storages inside the same critical section
    /// without the gate ever being optional.
    ///
    /// `tear_down` is synchronous by design — it runs while the gate is held, and
    /// every sweep it needs (`remove_entries_for_wallet`,
    /// `HandleStorage::remove_matching`) is a synchronous map retain.
    ///
    /// ## Lock ordering
    ///
    /// The generation gate is always taken BEFORE the manager locks. The lookup
    /// that finds the gate takes `wallets` briefly and **drops it before**
    /// awaiting the gate, so no manager lock is ever held across a gate
    /// acquisition; payment operations likewise take the gate and only then await
    /// the manager. The order is total, so the two cannot deadlock.
    ///
    /// ## Removal is by generation identity, not by key
    ///
    /// The gate excludes *payment operations on this generation*. It does not
    /// exclude a fresh **registration** under the same `wallet_id`:
    /// [`register_wallet`](Self::register_wallet) mints its own
    /// [`WalletGeneration`] and takes no gate at all, by design — a create must
    /// never queue behind an unrelated wallet's teardown.
    ///
    /// So once this method has removed generation G1 from the inner
    /// `wallet_manager`, the id is free and a concurrent registration can publish
    /// a *different* generation G2 into both maps before this method reaches its
    /// own `self.wallets` removal — the two removals are separately synchronized, with
    /// no happens-before edge between them and the registration. Removing by key
    /// there would take G2 out of the public map (leaving it registered in the
    /// inner manager, invisible and unremovable) and hand G2 to `tear_down`,
    /// which would sweep G2's registry tokens and V2 handles while holding only
    /// G1's gate — i.e. with G2's payment operations *not* excluded, which is the
    /// exact property this gate exists to provide.
    ///
    /// The `Arc<PlatformWallet>` validated under the gate is therefore retained,
    /// and the public-map entry is removed only while it still names that same
    /// generation. Both maps, the returned handle and the `tear_down` argument
    /// then all name that one generation. The one remaining id-keyed step is
    /// the shielded coordinator detach below, which has no generation concept
    /// at all; a generation that has just been registered has not run
    /// `bind_shielded` yet, so it holds no coordinator entry to detach.
    ///
    /// The inner-manager removal needs no such check: G1 can only leave
    /// `wallet_manager` through this method (which requires G1's gate, held here)
    /// or through a registration/load rollback for an insert that could not have
    /// happened while G1 occupied the id — so while the gate is held and before
    /// the removal below, the inner entry is still G1 by construction.
    pub async fn remove_wallet_with_teardown<F>(
        &self,
        wallet_id: &WalletId,
        tear_down: F,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError>
    where
        F: FnOnce(&Arc<PlatformWallet>),
    {
        // Find the generation registered under `wallet_id` and take ITS gate.
        // Re-validated after acquisition because the wallet could have been
        // removed and re-created under the same id while we waited: in that case
        // we hold the OLD generation's gate, which excludes nothing relevant to
        // the new one, so retry against the generation that is actually current.
        //
        // The validated handle is carried out of the loop: it is both what this
        // call returns and tears down, and the identity every mutation below is
        // matched against.
        let (removed, _teardown) = loop {
            let candidate = {
                let wallets = self.wallets.load();
                match wallets.get(wallet_id) {
                    None => {
                        return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))
                    }
                    Some(wallet) => Arc::clone(wallet),
                }
            };
            let guard = candidate.generation().teardown_guard().await;
            let still_current = {
                let wallets = self.wallets.load();
                wallets
                    .get(wallet_id)
                    .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), candidate.generation()))
            };
            if still_current {
                break (candidate, guard);
            }
            // Drop this generation's guard and re-resolve.
            drop(guard);
        };
        let generation = Arc::clone(removed.generation());

        // Every ID-keyed side-registry teardown below runs BEFORE the inner
        // wallet-manager removal frees `wallet_id`. The side registries
        // (shielded coordinator, identity-sync rows) are keyed by wallet /
        // identity id, not by generation, so an unregister that ran after the
        // id was freed could delete state a concurrent same-id registration
        // (G2) had just installed. The inner manager's `insert_wallet` is the
        // create path's commit point — a same-id create fails with
        // `WalletAlreadyExists` until the removal below — so completing all
        // id-keyed cleanup first makes the window unreachable rather than
        // merely narrow.
        let owned_identity_ids: Vec<dpp::prelude::Identifier> = {
            let wm = self.wallet_manager.read().await;
            match wm.get_wallet_info(wallet_id) {
                Some(info) => info
                    .identity_manager
                    .wallet_identities
                    .get(wallet_id)
                    .map(|inner| {
                        use dpp::identity::accessors::IdentityGettersV0;
                        inner
                            .values()
                            .map(|managed| managed.identity.id())
                            .collect()
                    })
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };

        // Detach the wallet's shielded state from the network
        // coordinator. After the Phase-2b refactor the coordinator
        // owns the per-`SubwalletId` viewing-key registry and the
        // per-wallet `WalletPersister`; without this call a deleted
        // wallet's shielded notes keep getting fetched,
        // trial-decrypted, and re-persisted through the stale
        // persister on the next `coordinator.sync()` pass —
        // resurrecting private shielded history on disk after the
        // host believed the wallet was gone. Drops the registry +
        // persister entries and the per-subwallet store state.
        //
        // The handle is marked detached first: a caller that resolved
        // this wallet before the removal can still be inside a bind
        // (the seed-backed path resolves a mnemonic through the host,
        // so it may take arbitrarily long), and its registration would
        // otherwise land after the unregister below and resurrect
        // exactly the state this call exists to drop. The flag is read
        // inside the coordinator's install transaction, which the
        // unregister also takes, so the two cannot interleave.
        // Unconditional: a removal with no coordinator yet has nothing
        // to unregister, but the handle must still be barred from
        // binding onto one a later `configure_shielded` installs.
        //
        // Inside the shielded admission protocol, in its lock order after
        // the generation gate: the wallet's `shield_guard`, then a shared
        // admission, both held to the end of the removal. Every shielded
        // persist path of the handle checks the detached flag under those
        // same locks before it writes, so each write either lands before
        // this returns (and the host's deletion after it removes it) or is
        // refused. The admission is the removal one, granted while a host
        // wipe is pending: deleting a wallet is not what a pending wipe
        // guards against.
        #[cfg(feature = "shielded")]
        let _shield_guard = Arc::clone(&removed.shield_guard).lock_owned().await;
        #[cfg(feature = "shielded")]
        let coordinator = self.shielded_coordinator().await;
        #[cfg(feature = "shielded")]
        let _admission = match coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.admit_removal().await),
            None => None,
        };
        #[cfg(feature = "shielded")]
        removed.mark_shielded_detached();
        #[cfg(feature = "shielded")]
        if let Some(coordinator) = coordinator.as_ref() {
            coordinator.unregister_wallet(*wallet_id).await;
        }

        for identity_id in &owned_identity_ids {
            self.identity_sync_manager
                .unregister_identity(identity_id)
                .await;
        }

        // Only now free the id in the inner manager — the LAST id-keyed step.
        // An identity registered on this wallet after the snapshot above (a
        // host racing an identity add against its own removal) is left as a
        // stale sync row rather than unregistered post-removal, because a
        // post-removal unregister-by-id would reopen the very window this
        // ordering closes for a same-id recreation's rows. Surface it instead.
        {
            let mut wm = self.wallet_manager.write().await;
            let late_identity_count = wm
                .get_wallet_info(wallet_id)
                .and_then(|info| info.identity_manager.wallet_identities.get(wallet_id))
                .map(|inner| inner.len())
                .unwrap_or(0)
                .saturating_sub(owned_identity_ids.len());
            if late_identity_count > 0 {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    late_identity_count,
                    "remove_wallet: identities were added while the wallet was being removed; \
                     their identity-sync rows are left for the next launch to reconcile"
                );
            }
            // The reconcile schedule is keyed by id too: forget it while this
            // generation still holds the id, so a same-id wallet added later
            // is reconciled at once rather than waiting out this one's
            // cadence, and no successor's checkpoint or claim is touched. A
            // run in flight is marked forgotten and records nothing; one
            // claimed from here on finds the wallet gone at its gate.
            self.forget_txo_reconcile(wallet_id);
            if let Err(e) = self.remove_from_wallet_manager(&mut wm, wallet_id) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "remove_wallet: inner wallet-manager removal failed (state may be inconsistent)"
                );
            }
        }

        // Test-only rendezvous: the window a concurrent same-id registration can
        // publish a new generation into. Sits AFTER every id-keyed unregister,
        // so state a midpoint recreation installs is never torn down by this
        // removal. See `REMOVE_WALLET_MIDPOINT_HOOK`.
        #[cfg(test)]
        {
            let pending = REMOVE_WALLET_MIDPOINT_HOOK
                .lock()
                .expect("remove-wallet midpoint hook mutex")
                .as_ref()
                .map(|hook| hook(wallet_id, &generation));
            if let Some(rendezvous) = pending {
                rendezvous.await;
            }
        }

        // Remove the public-map entry only while it still names the generation
        // validated under the gate. A concurrent same-id registration could have
        // published a NEW generation here in the window since the inner removal
        // above freed the id (see the "Removal is by generation identity" note on
        // this method); removing by key would evict that live wallet and hand it
        // to `tear_down` under the wrong gate.
        {
            // `rcu` keeps the generation check and the removal atomic: the
            // closure sees the map the CAS will replace, and a concurrent
            // publication retries the whole closure against the new map.
            // The `Cell` therefore ends up holding the verdict of the
            // attempt that actually committed.
            let entry_is_ours = std::cell::Cell::new(false);
            self.wallets.rcu(|wallets| {
                let ours = wallets
                    .get(wallet_id)
                    .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), &generation));
                entry_is_ours.set(ours);
                if ours {
                    let mut next = std::collections::BTreeMap::clone(wallets);
                    next.remove(wallet_id);
                    Arc::new(next)
                } else {
                    // Not ours: publish the map unchanged.
                    Arc::clone(wallets)
                }
            });
            if !entry_is_ours.get() {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "remove_wallet: a new generation was registered under this id while the \
                     previous one was being removed; leaving the new registration in place"
                );
            }
        }

        // Still under the generation's teardown gate: any deferred state naming
        // this generation is dropped in the same critical section as the removal
        // itself, so no payment operation can observe the wallet as live and then
        // act on it after this returns.
        tear_down(&removed);

        Ok(removed)
    }
}

/// The identities of `wallet_id` whose private contact request scan state
/// record the host kept marked
/// (`PrivateContactRequestsPosition::private_payments_unresolved`): those of
/// its own identities, when the host still holds the wallet, and those it kept
/// after the wallet's removal
/// (`ClientStartState::retained_private_contact_scan_states`).
pub(super) fn retained_private_payment_markers(
    wallet_id: WalletId,
    wallets: &BTreeMap<WalletId, ClientWalletStartState>,
    retained: &BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
) -> BTreeSet<Identifier> {
    let held = wallets
        .get(&wallet_id)
        .into_iter()
        .flat_map(|state| state.identity_manager.wallet_identities.values())
        .flat_map(|identities| identities.values())
        .filter(|managed| managed.dashpay().private_payments_unresolved())
        .map(|managed| managed.id());
    let kept = retained
        .get(&wallet_id)
        .into_iter()
        .flat_map(|records| records.iter())
        .filter(|(_, record)| record.private_payments_unresolved)
        .map(|(owner, _)| *owner);
    held.chain(kept).collect()
}

#[cfg(test)]
mod scoped_wallet_id_tests {
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;

    // Canonical all-`abandon` BIP-39 test vector. Deterministic, so the
    // ids below are reproducible across runs.
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn wallet_id_for(network: Network) -> [u8; 32] {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let wallet =
            Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
                .expect("wallet construction");
        // This is the id the manager keys on (insert_wallet returns it,
        // the create FFI hands it to Swift) — exercises the same
        // construction path `create_wallet_from_mnemonic` uses.
        wallet.wallet_id
    }

    /// The network-INDEPENDENT group id `register_wallet` computes and
    /// persists onto every per-network row, so the iOS Wallet Info
    /// "Networks" section can group a seed's sibling-network wallets.
    /// Mirrors the `register_wallet` derivation exactly.
    fn wallet_group_id_for(network: Network) -> [u8; 32] {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let wallet =
            Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
                .expect("wallet construction");
        wallet
            .root_extended_pub_key_cow()
            .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
            .unwrap_or(wallet.wallet_id)
    }

    /// The same mnemonic must yield a DISTINCT wallet id on each network.
    /// This is the property the whole per-network persistence model now
    /// relies on (rust-dashcore #793: network-scoped id by default).
    #[test]
    fn same_mnemonic_yields_distinct_ids_per_network() {
        let mainnet = wallet_id_for(Network::Mainnet);
        let testnet = wallet_id_for(Network::Testnet);
        let devnet = wallet_id_for(Network::Devnet);
        let regtest = wallet_id_for(Network::Regtest);

        let all = [mainnet, testnet, devnet, regtest];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    all[i], all[j],
                    "wallet ids for two different networks must differ \
                     (index {i} vs {j}) — scoped-id regression"
                );
            }
        }
    }

    /// Re-deriving the same (mnemonic, network) must be stable, otherwise
    /// the watch-only restore path (which reuses the persisted id) would
    /// drift across launches.
    #[test]
    fn same_mnemonic_same_network_is_stable() {
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Devnet,
            Network::Regtest,
        ] {
            assert_eq!(
                wallet_id_for(network),
                wallet_id_for(network),
                "wallet id must be stable across re-derivation for {network:?}"
            );
        }
    }

    /// The group id must be network-INDEPENDENT: the same seed yields
    /// the SAME group id on every network (this is what lets the Wallet
    /// Info "Networks" section discover a seed's sibling-network rows
    /// now that the scoped `walletId` differs per network). It must also
    /// differ from the scoped id, or grouping would collapse back into
    /// the per-network id and find nothing.
    #[test]
    fn group_id_is_network_independent_and_differs_from_scoped_id() {
        let g_main = wallet_group_id_for(Network::Mainnet);
        let g_test = wallet_group_id_for(Network::Testnet);
        let g_dev = wallet_group_id_for(Network::Devnet);
        let g_reg = wallet_group_id_for(Network::Regtest);

        // Same seed → identical group id across every network.
        assert_eq!(g_main, g_test, "group id must not depend on network");
        assert_eq!(g_main, g_dev, "group id must not depend on network");
        assert_eq!(g_main, g_reg, "group id must not depend on network");

        // …but the group id is NOT the scoped id (else grouping siblings
        // by it would degenerate to the per-network id and miss them).
        assert_ne!(
            g_main,
            wallet_id_for(Network::Mainnet),
            "group id must differ from the network-scoped id"
        );
    }
}

#[cfg(test)]
mod register_wallet_duplicate_tests;

#[cfg(test)]
mod persister_error_tests;

/// Removal versus a same-id re-registration that lands *during* the removal.
///
/// The invariant: `remove_wallet_with_teardown` removes, returns and tears down
/// exactly the wallet generation it validated under that generation's lifecycle
/// gate — never a different generation that appeared under the same
/// `wallet_id` while the removal was in progress.
#[cfg(test)]
mod remove_versus_recreate_tests;
