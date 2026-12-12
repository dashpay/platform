//! Shared unit-test scaffolding: mock broadcasters, a seed-backed signer,
//! and a funded in-memory wallet manager.
//!
//! Used by the broadcast-failure regression tests in `wallet::core::broadcast`
//! and `wallet::asset_lock::build`.

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use async_trait::async_trait;
use dashcore::blockdata::script::Builder;
use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSignature};
use dashcore::ecdsa::EcdsaSecretKey;
use dashcore::BlockHash;
#[cfg(test)]
use dashcore::PubkeyHash;
use dashcore::PublicKey as AddressPublicKey;
#[cfg(test)]
use dashcore::Txid;
use dashcore::{Address, Network, ScriptBuf, Transaction, TxOut};
#[cfg(all(test, feature = "shielded"))]
use dpp::shielded::builder::OrchardProver;
#[cfg(all(test, feature = "shielded"))]
use grovedb_commitment_tree::ProvingKey;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::managed_account::transaction_record::TransactionRecord;
// Only the `#[cfg(test)]` CoinJoin fixture needs the trait (for
// `next_address_with_info` on a non-standard account); gate it to match so a
// `test-utils`-only build does not flag it unused.
#[cfg(test)]
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{ExtendedPubKeySigner, Signer, SignerMethod};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::WalletTransactionChecker;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::{DerivationPath, Wallet};
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

#[cfg(test)]
use dash_sdk::sdk::min_protocol_version;
#[cfg(test)]
use dash_sdk::SdkBuilder;
#[cfg(test)]
use tokio::sync::Notify;

#[cfg(test)]
use crate::broadcaster::SpvBroadcaster;
#[cfg(test)]
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::changeset::fold_same_txid_records;
#[cfg(test)]
use crate::changeset::{
    ClientStartState, DurableCursors, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence, StoreAndCommitError,
};
#[cfg(test)]
use crate::events::PlatformEventManager;
#[cfg(test)]
use crate::spv::SpvRuntime;
#[cfg(test)]
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
#[cfg(test)]
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
#[cfg(test)]
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(test)]
use crate::wallet::PlatformAddressWallet;
#[cfg(test)]
use crate::PlatformWalletManager;

/// Broadcaster whose first call fails with a definitive pre-send rejection
/// and which succeeds afterwards, to model a transient broadcast error
/// followed by a user retry.
///
/// Only consumed by this crate's own `#[cfg(test)]` unit tests (never via
/// the `test-utils` feature alone), so it's gated on `cfg(test)` directly —
/// otherwise `--all-features` builds without `--tests` compile this with no
/// consumer and clippy flags it as dead code.
#[cfg(test)]
pub(crate) struct RejectFirstBroadcaster {
    failed_once: AtomicBool,
}

#[cfg(test)]
impl RejectFirstBroadcaster {
    pub(crate) fn new() -> Self {
        Self {
            failed_once: AtomicBool::new(false),
        }
    }
}

#[cfg(test)]
#[async_trait]
impl TransactionBroadcaster for RejectFirstBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        if self.failed_once.swap(true, Ordering::SeqCst) {
            Ok(transaction.txid())
        } else {
            Err(BroadcastError::Rejected {
                reason: "simulated pre-send rejection".to_string(),
            })
        }
    }
}

/// Broadcaster that always succeeds, for flows that must run past the
/// broadcast step (e.g. the broadcast half of the funded asset-lock flow).
#[cfg(test)]
pub(crate) struct AlwaysOkBroadcaster;

#[cfg(test)]
#[async_trait]
impl TransactionBroadcaster for AlwaysOkBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        Ok(transaction.txid())
    }
}

/// Broadcaster that always fails with a definitive pre-send rejection.
#[cfg(test)]
pub(crate) struct AlwaysRejectedBroadcaster;

#[cfg(test)]
#[async_trait]
impl TransactionBroadcaster for AlwaysRejectedBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        Err(BroadcastError::Rejected {
            reason: "simulated pre-send rejection".to_string(),
        })
    }
}

/// Broadcaster that always fails with an *ambiguous* result — the network
/// may already have accepted the transaction — so its inputs must NOT be
/// released on failure.
#[cfg(test)]
pub(crate) struct AlwaysMaybeSentBroadcaster;

#[cfg(test)]
#[async_trait]
impl TransactionBroadcaster for AlwaysMaybeSentBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        Err(BroadcastError::MaybeSent {
            reason: "simulated ambiguous broadcast".to_string(),
        })
    }
}

/// Soft signer that derives keys straight from a test wallet's seed. Stands
/// in for the FFI keychain-backed signer used in production.
#[derive(Clone)]
pub struct WalletSigner {
    wallet: Wallet,
}

#[cfg(test)]
impl WalletSigner {
    /// A signer over `wallet`'s seed.
    pub(crate) fn for_wallet(wallet: Wallet) -> Self {
        Self { wallet }
    }
}

#[async_trait]
impl Signer for WalletSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        let key = self
            .wallet
            .derive_private_key(path)
            .map_err(|e| e.to_string())?;
        // Match message-signing vectors without low-R nonce grinding.
        Ok((
            key.sign_recoverable(&sighash)
                .signature()
                .map_err(|e| e.to_string())?,
            key.public_key(),
        ))
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        let key = self
            .wallet
            .derive_private_key(path)
            .map_err(|e| e.to_string())?;
        Ok(key.public_key())
    }
}

#[async_trait]
impl ExtendedPubKeySigner for WalletSigner {
    async fn extended_public_key(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, Self::Error> {
        // The test wallet is full-signable, so it can derive an extended
        // public key at a hardened path from its root xpriv — mirroring
        // what `MnemonicResolverCoreSigner` does via the Keychain mnemonic
        // in production.
        self.wallet
            .derive_extended_public_key(path)
            .map_err(|e| e.to_string())
    }
}

/// Runs the live projection's per-txid fold and wallet-level accounting
/// over upstream per-account records, so downstream crates can pin their
/// own accounting (the SQLite repair) against the live path.
pub fn fold_wallet_records(records: &mut Vec<TransactionRecord>) {
    fold_same_txid_records(records);
}

/// Core transaction and wallet fixtures shared by the history tests of this
/// crate and of `platform-wallet-storage`.
pub mod core_fixtures {
    use dashcore::address::Payload;
    use dashcore::{
        Address, BlockHash, Network, OutPoint, PubkeyHash, Transaction, TxIn, TxOut, Txid,
    };
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::TransactionRecord;
    use key_wallet::transaction_checking::{
        BlockInfo, TransactionCheckResult, TransactionContext, WalletTransactionChecker,
    };
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::ManagedWalletInfo;
    use key_wallet::{Utxo, Wallet};

    /// A version-1 transaction spending `inputs` into `outputs`.
    pub fn spend_of(inputs: &[OutPoint], outputs: Vec<TxOut>) -> Transaction {
        let input = inputs.iter().map(|&previous_output| TxIn {
            previous_output,
            ..Default::default()
        });
        Transaction {
            version: 1,
            lock_time: 0,
            input: input.collect(),
            output: outputs,
            special_transaction_payload: None,
        }
    }

    /// An output paying `value` to `address`.
    pub fn pay(value: u64, address: &Address) -> TxOut {
        TxOut {
            value,
            script_pubkey: address.script_pubkey(),
        }
    }

    /// Output 0 of a transaction outside the wallet, named by `byte`.
    pub fn outside(byte: u8) -> OutPoint {
        OutPoint::new(Txid::from_byte_array([byte; 32]), 0)
    }

    /// A testnet P2PKH address no test wallet derives.
    pub fn foreign_address(marker: u8) -> Address {
        let hash = PubkeyHash::from_byte_array([marker; 20]);
        Address::new(Network::Testnet, Payload::PubkeyHash(hash))
    }

    /// A block at `height`, hashed `[height as u8; 32]`.
    pub fn block(height: u32) -> TransactionContext {
        let hash = BlockHash::from_byte_array([height as u8; 32]);
        TransactionContext::InBlock(BlockInfo::new(height, hash, height))
    }

    /// Output `vout` of `tx` as a sync stores it: confirmed at height 100.
    pub fn stored_utxo(tx: &Transaction, vout: u32, address: Address) -> Utxo {
        let (outpoint, output) = (
            OutPoint::new(tx.txid(), vout),
            tx.output[vout as usize].clone(),
        );
        let mut utxo = Utxo::new(outpoint, output, address, 100, false);
        utxo.is_confirmed = true;
        utxo
    }

    /// A fresh random testnet wallet and its first BIP44 receive address.
    pub fn wallet_with_receive_address() -> (Wallet, ManagedWalletInfo, Address) {
        let wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let account = info
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        let address = account.next_receive_address(Some(&xpub)).unwrap();
        (wallet, info, address)
    }

    /// What the live checker reports for `tx` in `context`, state updated.
    pub async fn check(
        info: &mut ManagedWalletInfo,
        wallet: &mut Wallet,
        tx: &Transaction,
        context: TransactionContext,
    ) -> TransactionCheckResult {
        info.check_core_transaction(tx, context, wallet, true, true)
            .await
    }

    /// The records the live checker produces for `tx` in `context`.
    pub async fn records_of(
        info: &mut ManagedWalletInfo,
        wallet: &mut Wallet,
        tx: &Transaction,
        context: TransactionContext,
    ) -> Vec<TransactionRecord> {
        check(info, wallet, tx, context).await.new_records
    }
}

/// Builds a testnet wallet manager whose `account_type`/index-0 account
/// holds a single spendable UTXO (10_000_000 duffs) — the whole balance
/// rides on that one input, so a leaked reservation strands it. Returns
/// the manager, the wallet id, the shared balance handle, and a soft
/// signer over the wallet's seed.
pub async fn funded_wallet_manager(
    account_type: StandardAccountType,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    funded_wallet_manager_with_outputs(account_type, &[10_000_000]).await
}

/// Like [`funded_wallet_manager`] but with caller-chosen funding outputs —
/// multiple outputs yield multiple spendable UTXOs, letting tests run
/// concurrent asset-lock builds that each need their own input.
pub async fn funded_wallet_manager_with_outputs(
    account_type: StandardAccountType,
    outputs: &[u64],
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    funded_wallet_manager_of(TestWalletContext::new_random(), account_type, outputs).await
}

/// [`funded_wallet_manager`] for the wallet of `seed`, for tests that bind its
/// shielded side: a bind takes only the seed the wallet was created from.
#[cfg(all(test, feature = "shielded"))]
pub(crate) async fn funded_wallet_manager_from_seed(
    seed: [u8; 64],
    account_type: StandardAccountType,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    let wallet = Wallet::from_seed_bytes(
        seed,
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("a wallet from the seed");
    let mut managed_wallet =
        ManagedWalletInfo::from_wallet_with_name(&wallet, "Test".to_string(), 0);
    let xpub = wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .expect("bip44 account")
        .account_xpub;
    let receive_address = managed_wallet
        .first_bip44_managed_account_mut()
        .expect("bip44 managed account")
        .next_receive_address(Some(&xpub))
        .expect("bip44 receive address");
    let ctx = TestWalletContext {
        managed_wallet,
        wallet,
        receive_address,
        xpub,
    };
    funded_wallet_manager_of(ctx, account_type, &[10_000_000]).await
}

/// The wallet manager [`funded_wallet_manager_with_outputs`] builds, for the wallet of
/// `ctx`.
async fn funded_wallet_manager_of(
    mut ctx: TestWalletContext,
    account_type: StandardAccountType,
    outputs: &[u64],
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    // `new_random()` already derives a BIP44 receive address; only the
    // BIP32 arm needs a hand-rolled derivation.
    let receive_address = match account_type {
        StandardAccountType::BIP44Account => ctx.receive_address.clone(),
        StandardAccountType::BIP32Account => {
            let xpub = ctx
                .wallet
                .accounts
                .standard_bip32_accounts
                .get(&ChildIndex::ZERO)
                .expect("bip32 account")
                .account_xpub;
            ctx.managed_wallet
                .first_bip32_managed_account_mut()
                .expect("bip32 managed account")
                .next_receive_address(Some(&xpub))
                .expect("bip32 receive address")
        }
    };

    credit_chain_locked(
        &mut ctx.managed_wallet,
        &mut ctx.wallet,
        &receive_address,
        outputs,
    )
    .await;

    let signer = WalletSigner {
        wallet: ctx.wallet.clone(),
    };

    let generation = Arc::new(WalletGeneration::new());
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::clone(&generation),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");

    (Arc::new(RwLock::new(wm)), wallet_id, generation, signer)
}

/// 1,000 DASH in duffs: the collateral of a regular masternode.
#[cfg(test)]
pub(crate) const MASTERNODE_COLLATERAL_DUFFS: u64 = 100_000_000_000;

/// A masternode registration (ProRegTx) naming `collateral`, with no inputs
/// or outputs of its own and keys that belong to no test wallet: the shape
/// of a registration funded and signed elsewhere, which touches a wallet
/// only through the collateral it names.
#[cfg(test)]
pub(crate) fn masternode_registration(collateral: dashcore::OutPoint) -> Transaction {
    let mut registration = Transaction::dummy_provider_registration(
        collateral,
        PubkeyHash::from_byte_array([0x71; 20]),
        Vec::new(),
        0,
    );
    registration.input.clear();
    registration
}

/// The outpoint of the coin worth `value` in the wallet's `account_type`
/// index-0 account.
#[cfg(test)]
pub(crate) async fn coin_worth(
    manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    account_type: StandardAccountType,
    value: u64,
) -> dashcore::OutPoint {
    let wm = manager.read().await;
    let info = wm.get_wallet_info(wallet_id).expect("wallet present");
    let account = match account_type {
        StandardAccountType::BIP44Account => info.core_wallet.first_bip44_managed_account(),
        StandardAccountType::BIP32Account => info.core_wallet.first_bip32_managed_account(),
    }
    .expect("funded account");
    account
        .utxos
        .values()
        .find(|utxo| utxo.value() == value)
        .map(|utxo| utxo.outpoint)
        .expect("a coin of that value")
}

/// Like [`funded_wallet_manager_with_outputs`], with the account holding a
/// 1,000 DASH masternode collateral and one `spare` coin, and the wallet
/// having processed the ProRegTx that registers the collateral, through the
/// same `check_transaction_in_all_wallets` path block processing takes. The
/// ProRegTx is otherwise irrelevant to the wallet. Returns the manager
/// fixture plus the collateral and spare outpoints.
#[cfg(test)]
pub(crate) async fn wallet_manager_with_registered_collateral(
    account_type: StandardAccountType,
    spare: u64,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
    dashcore::OutPoint,
    dashcore::OutPoint,
) {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(account_type, &[MASTERNODE_COLLATERAL_DUFFS, spare])
            .await;
    let collateral = coin_worth(
        &manager,
        &wallet_id,
        account_type,
        MASTERNODE_COLLATERAL_DUFFS,
    )
    .await;
    let spare = coin_worth(&manager, &wallet_id, account_type, spare).await;
    {
        let mut wm = manager.write().await;
        wm.check_transaction_in_all_wallets(
            &masternode_registration(collateral),
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                2,
                BlockHash::all_zeros(),
                1_700_000_100,
            )),
            true,
            true,
        )
        .await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet present");
        assert!(
            info.core_wallet.is_outpoint_locked(&collateral),
            "processing the registration locks its collateral"
        );
    }
    (manager, wallet_id, generation, signer, collateral, spare)
}

/// The `WalletEvent` the wallet emits when it first observes `tx` spending
/// its outpoints — the real shape the spend-observation seam
/// ([`SpendObservationHandler`](crate::wallet::core::SpendObservationHandler))
/// consumes off the event fan-out.
///
/// `input_details` claims EVERY input as ours, which is what upstream
/// populates for inputs that spent this wallet's outpoints — and the only
/// part of the record either the in-broadcast fence or
/// `CoreChangeSet::spent_utxos` reads.
///
/// Shared between the broadcast-fence release tests
/// (`wallet::core::broadcast`) and the manager-level fan-out wiring test
/// (`manager::tests`), so the two cannot drift onto different event shapes.
#[cfg(test)]
pub(crate) fn observed_spend_event(
    wallet_id: WalletId,
    tx: &Transaction,
) -> key_wallet_manager::WalletEvent {
    use dashcore::Address as DashAddress;
    use key_wallet::managed_account::transaction_record::{InputDetail, TransactionDirection};
    use key_wallet::transaction_checking::transaction_router::TransactionType;

    let record = TransactionRecord::new(
        tx.clone(),
        key_wallet::account::AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::InBlock(BlockInfo::new(
            1_000,
            dashcore::BlockHash::from([7u8; 32]),
            1_234_567_890,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        tx.input
            .iter()
            .enumerate()
            .map(|(index, _)| InputDetail {
                index: index as u32,
                value: 0,
                address: DashAddress::dummy(Network::Testnet, 1),
            })
            .collect(),
        Vec::new(),
        0,
    );
    key_wallet_manager::WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(record),
        balance: key_wallet::WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

/// Funds BOTH standard families — BIP44 account 0 and BIP32 account 0 — each
/// with its own chain-locked UTXO set, for the pooled-send tests: a spend
/// larger than either family's balance must draw from both.
///
/// `cfg(test)`-gated like [`RejectFirstBroadcaster`]: only this crate's own
/// unit tests consume it, so a `test-utils`-only build would flag it unused.
#[cfg(test)]
pub(crate) async fn funded_wallet_manager_dual_standard(
    bip44_outputs: &[u64],
    bip32_outputs: &[u64],
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    let mut ctx = TestWalletContext::new_random();

    let bip44_address = ctx.receive_address.clone();
    let bip32_address = {
        let xpub = ctx
            .wallet
            .accounts
            .standard_bip32_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip32 account")
            .account_xpub;
        ctx.managed_wallet
            .first_bip32_managed_account_mut()
            .expect("bip32 managed account")
            .next_receive_address(Some(&xpub))
            .expect("bip32 receive address")
    };

    for (address, outputs, tag) in [
        (&bip44_address, bip44_outputs, 0..1),
        (&bip32_address, bip32_outputs, 1..2),
    ] {
        let funding_tx = Transaction::dummy(address, tag, outputs);
        let result = ctx
            .check_transaction(
                &funding_tx,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    1,
                    BlockHash::all_zeros(),
                    1_700_000_000,
                )),
            )
            .await;
        assert!(result.is_relevant, "funding tx should be relevant");
    }

    let signer = WalletSigner {
        wallet: ctx.wallet.clone(),
    };
    let generation = Arc::new(WalletGeneration::new());
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::clone(&generation),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
    (Arc::new(RwLock::new(wm)), wallet_id, generation, signer)
}

/// Funds BIP44 account 0 and a real `DashpayReceivingFunds` contact account,
/// so the pooled-send tests can prove that contact funds are actually SPENT —
/// the point of pulling `AllDashpayReceivingFunds` into `SEND_FUNDING_SOURCES`.
///
/// The contact account is built exactly as `DashPayView::register_contact_account`
/// builds it (DIP-15 xpub, `Account` in the key collection, funds-bearing managed
/// account in the managed collection) minus the persistence round, which needs a
/// full manager the fixture does not have. Returns the contact's `AccountType`
/// so the test can assert on the recorded funding accounts by identity.
#[cfg(test)]
pub(crate) async fn funded_wallet_manager_with_contact(
    bip44_outputs: &[u64],
    contact_outputs: &[u64],
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
    key_wallet::account::AccountType,
) {
    use dpp::identifier::Identifier;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::ManagedCoreFundsAccount;

    let mut ctx = TestWalletContext::new_random();
    let bip44_address = ctx.receive_address.clone();

    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let account_type = AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let account_xpub = crate::wallet::identity::crypto::dip14::derive_contact_xpub(
        &ctx.wallet,
        Network::Testnet,
        0,
        &owner,
        &contact,
    )
    .expect("derive contact xpub")
    .xpub;

    let mut managed = ManagedCoreFundsAccount::from_account(&key_wallet::Account {
        parent_wallet_id: Some(ctx.wallet.wallet_id),
        account_type,
        network: Network::Testnet,
        account_xpub,
        is_watch_only: false,
    })
    .expect("managed contact account");
    // DashPay accounts are non-standard: one external pool via
    // `next_address_with_info`, not the standard receive/change split.
    let contact_address = managed
        .next_address_with_info(Some(&account_xpub))
        .expect("contact receive address")
        .address;
    ctx.wallet
        .add_account(account_type, Some(account_xpub))
        .expect("add contact account to key collection");
    ctx.managed_wallet
        .accounts
        .insert_funds_bearing_account(managed)
        .expect("insert managed contact account");

    for (address, outputs, tag) in [
        (&bip44_address, bip44_outputs, 0..1),
        (&contact_address, contact_outputs, 1..2),
    ] {
        let funding_tx = Transaction::dummy(address, tag, outputs);
        let result = ctx
            .check_transaction(
                &funding_tx,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    1,
                    BlockHash::all_zeros(),
                    1_700_000_000,
                )),
            )
            .await;
        assert!(
            result.is_relevant,
            "funding tx should be relevant (the contact account's pool must be monitored)"
        );
    }

    let signer = WalletSigner {
        wallet: ctx.wallet.clone(),
    };
    let generation = Arc::new(WalletGeneration::new());
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::clone(&generation),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
    (
        Arc::new(RwLock::new(wm)),
        wallet_id,
        generation,
        signer,
        account_type,
    )
}

/// Like [`funded_wallet_manager`] but funds the wallet's CoinJoin account 0
/// (created by `WalletAccountCreationOptions::Default`) with a single spendable
/// UTXO. Lets the deferred-payment tests exercise a CoinJoin-funded reservation,
/// which has no `StandardAccountType` yet must still be released immediately on
/// rejection/abandon rather than stranded until the TTL backstop.
///
/// Only the crate's own `#[cfg(test)]` unit tests consume it, so it is gated on
/// `cfg(test)` directly — under the `test-utils` feature alone (the FFI crate's
/// build) it would compile with no user and trip `dead_code`.
#[cfg(test)]
pub(crate) async fn funded_coinjoin_wallet_manager() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    let mut ctx = TestWalletContext::new_random();

    let coinjoin_xpub = ctx
        .wallet
        .accounts
        .coinjoin_accounts
        .get(&ChildIndex::ZERO)
        .expect("default wallet has CoinJoin account 0")
        .account_xpub;
    // CoinJoin is a non-standard account type: its addresses come from the
    // single external pool via `next_address_with_info`, not the standard
    // receive/change split that `next_receive_address` serves.
    let receive_address = ctx
        .managed_wallet
        .first_coinjoin_managed_account_mut()
        .expect("coinjoin managed account")
        .next_address_with_info(Some(&coinjoin_xpub))
        .expect("coinjoin receive address")
        .address;

    credit_chain_locked(
        &mut ctx.managed_wallet,
        &mut ctx.wallet,
        &receive_address,
        &[10_000_000],
    )
    .await;

    let signer = WalletSigner {
        wallet: ctx.wallet.clone(),
    };

    let generation = Arc::new(WalletGeneration::new());
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::clone(&generation),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");

    (Arc::new(RwLock::new(wm)), wallet_id, generation, signer)
}

/// Credits `outputs` to `address` in a chain-locked block, the funding every
/// asset-lock fixture uses. Chain-locked, not `Mempool`: asset-lock builders
/// only select final (confirmed / InstantSend-locked) inputs since
/// rust-dashcore#836, so a mempool-funded fixture leaves no eligible UTXO.
async fn credit_chain_locked(
    managed_wallet: &mut ManagedWalletInfo,
    wallet: &mut Wallet,
    address: &dashcore::Address,
    outputs: &[u64],
) {
    let funding_tx = Transaction::dummy(address, 0..1, outputs);
    let result = managed_wallet
        .check_core_transaction(
            &funding_tx,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1,
                BlockHash::all_zeros(),
                1_700_000_000,
            )),
            wallet,
            true,
            true,
        )
        .await;
    assert!(
        result.is_relevant,
        "funding tx should be relevant to {address}"
    );
    assert!(result.is_new_transaction);
}

/// Credits one chain-locked coin of `value` duffs to the first BIP44 account of
/// the wallet [`test_platform_wallet_manager`] created, and returns a signer
/// over that wallet's seed. The manager keeps the wallet without private
/// keys, so the signer is built from the same mnemonic.
///
/// `#[cfg(test)]` for the same reason as [`funded_coinjoin_wallet_manager`].
#[cfg(test)]
pub(crate) async fn fund_test_platform_wallet(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    value: u64,
) -> WalletSigner {
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    let mut wm = wallet_manager.write().await;
    let (wallet, info) = wm
        .get_wallet_mut_and_info_mut(wallet_id)
        .expect("wallet is registered");
    let xpub = wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .expect("bip44 account")
        .account_xpub;
    let receive_address = info
        .core_wallet
        .first_bip44_managed_account_mut()
        .expect("bip44 managed account")
        .next_receive_address(Some(&xpub))
        .expect("bip44 receive address");
    credit_chain_locked(&mut info.core_wallet, wallet, &receive_address, &[value]).await;

    let mnemonic = Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC).expect("valid mnemonic");
    WalletSigner {
        wallet: Wallet::from_mnemonic(
            mnemonic,
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet from the test mnemonic"),
    }
}

/// Funded SPV-backed Core wallet for downstream FFI lifecycle tests. The SPV
/// runtime is intentionally not started; abandon/free only need wallet state.
pub async fn funded_spv_core_wallet(
    account_type: StandardAccountType,
) -> (
    crate::CoreWallet<crate::broadcaster::SpvBroadcaster>,
    WalletSigner,
) {
    let (manager, wallet_id, generation, signer) = funded_wallet_manager(account_type).await;
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(spv));
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    (
        crate::CoreWallet::new(sdk, manager, wallet_id, broadcaster, generation),
        signer,
    )
}

/// Advance `core`'s `last_processed_height` to just past the reservation age
/// guard bound ([`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS))
/// but below key-wallet's `ReservationSet` TTL, so a handle finalized at the
/// current height ages enough to trip the software guard while its underlying
/// reservation is provably still held (no key-wallet sweep yet). Returns the new
/// height.
///
/// FFI lifecycle tests use this to exercise aged owner-guarded cleanup — the
/// deinit/GC backstop and the broadcast/abandon failure paths that route their
/// cleanup through `abandon_transaction`, which releases owner-guarded at any
/// age (only a token-less build skips its by-outpoint release).
pub async fn age_core_past_reservation_guard<B>(core: &crate::CoreWallet<B>) -> u32
where
    B: crate::broadcaster::TransactionBroadcaster + ?Sized,
{
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let stamped = core
        .last_processed_height()
        .await
        .expect("wallet present in manager");
    let target = stamped + crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS + 2;
    {
        let mut wm = core.wallet_manager.write().await;
        let (_, info) = wm
            .get_wallet_and_info_mut(&core.wallet_id())
            .expect("wallet present in manager");
        info.core_wallet.update_last_processed_height(target);
    }
    target
}

pub mod persistence_conformance;
pub mod persisters;

pub use persisters::{Gate, GatedPersister, RecordingPersister, RecordingStore};

#[cfg(test)]
macro_rules! noop_persistence {
    (store) => {
        fn store(
            &self,
            _: $crate::wallet::platform_wallet::WalletId,
            _: $crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), $crate::changeset::PersistenceError> {
            Ok(())
        }
    };
    (flush) => {
        fn flush(
            &self,
            _: $crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), $crate::changeset::PersistenceError> {
            Ok(())
        }
    };
    (load) => {
        fn load(
            &self,
        ) -> Result<$crate::changeset::ClientStartState, $crate::changeset::PersistenceError> {
            Ok(Default::default())
        }
    };
    ($first:ident, $($rest:ident),+) => {
        noop_persistence!($first);
        noop_persistence!($($rest),+);
    };
}

#[cfg(test)]
pub(crate) use noop_persistence;

/// No-op persister satisfying [`PlatformWalletManager`] construction for tests
/// that need a full [`PlatformWallet`] but no real persistence pipeline.
pub struct NoopTestPersister;

impl crate::changeset::PlatformWalletPersistence for NoopTestPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        Ok(crate::changeset::ClientStartState::default())
    }
}

/// As [`NoopTestPersister`], but declares that it stores the wallet's `P2pqkh` platform
/// addresses, so a wallet registered on it holds them. For tests that need a wallet which
/// owns such addresses and never read a store back.
pub struct P2pqkhStoringTestPersister;

impl crate::changeset::PlatformWalletPersistence for P2pqkhStoringTestPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        Ok(crate::changeset::ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        crate::changeset::PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
    }
}

/// What a [`DurabilityTestPersister`] answers a flush with.
#[cfg(test)]
#[derive(Clone, Copy, Default)]
pub(crate) enum FlushAnswer {
    /// The flush succeeds.
    #[default]
    Commits,
    /// The flush fails with this kind.
    Fails(PersistenceErrorKind),
    /// The flush succeeds over a buffer another drain of the backend emptied
    /// and dropped, which the backend reports
    /// ([`PlatformWalletPersistence::buffered_writes_dropped`]).
    FindsTheBufferDropped,
}

/// A backend for tests of a write that has to be durable: it buffers or
/// commits a store inline as it is built, answers every flush as it was last
/// told to, and counts its stores and flushes.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct DurabilityTestPersister {
    commits_inline: bool,
    commits_in_one_step: bool,
    refuses_before_staging: Mutex<Option<PersistenceErrorKind>>,
    capabilities: PersistenceCapabilities,
    flush_answer: Mutex<FlushAnswer>,
    pub(crate) stored: Mutex<Vec<PlatformWalletChangeSet>>,
    pub(crate) flushes: AtomicUsize,
    dropped: AtomicU64,
}

#[cfg(test)]
impl DurabilityTestPersister {
    /// One that buffers what is stored until a flush.
    pub(crate) fn buffered(capabilities: PersistenceCapabilities) -> Self {
        Self {
            capabilities,
            ..Self::default()
        }
    }

    /// One whose store is the commit.
    pub(crate) fn inline(capabilities: PersistenceCapabilities) -> Self {
        Self {
            commits_inline: true,
            capabilities,
            ..Self::default()
        }
    }

    /// One that stores and commits a changeset in one step
    /// ([`PlatformWalletPersistence::store_and_commit`]).
    pub(crate) fn one_step(capabilities: PersistenceCapabilities) -> Self {
        Self {
            commits_in_one_step: true,
            capabilities,
            ..Self::default()
        }
    }

    /// Refuse every one-step store from now on before staging it, with
    /// `kind`.
    pub(crate) fn refuse_before_staging_with(&self, kind: PersistenceErrorKind) {
        *self.refuses_before_staging.lock().expect("refusal") = Some(kind);
    }

    /// Answer every flush from now on with `answer`.
    pub(crate) fn answer_flushes_with(&self, answer: FlushAnswer) {
        *self.flush_answer.lock().expect("flush answer") = answer;
    }

    pub(crate) fn flush_count(&self) -> usize {
        self.flushes.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
impl PlatformWalletPersistence for DurabilityTestPersister {
    fn store_commits_inline(&self) -> bool {
        self.commits_inline
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored.lock().expect("stored").push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flushes.fetch_add(1, Ordering::SeqCst);
        let answer = *self.flush_answer.lock().expect("flush answer");
        match answer {
            FlushAnswer::Commits => Ok(()),
            FlushAnswer::Fails(kind) => Err(PersistenceError::backend_with_kind(
                kind,
                "injected flush failure",
            )),
            FlushAnswer::FindsTheBufferDropped => {
                self.dropped.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    fn offers_store_and_commit(&self) -> bool {
        self.commits_in_one_step
    }

    fn store_and_commit(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        if let Some(kind) = *self.refuses_before_staging.lock().expect("refusal") {
            return Err(StoreAndCommitError::NotStaged(
                PersistenceError::backend_with_kind(kind, "injected refusal before staging"),
            ));
        }
        self.stored.lock().expect("stored").push(changeset);
        Ok(())
    }

    fn buffered_writes_dropped(&self, _wallet_id: WalletId) -> Option<u64> {
        Some(self.dropped.load(Ordering::SeqCst))
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Event handler that ignores every event.
pub(crate) struct NoopTestEventHandler;
impl crate::events::EventHandler for NoopTestEventHandler {}
impl crate::events::PlatformEventHandler for NoopTestEventHandler {}

#[cfg(all(test, feature = "shielded"))]
pub(crate) struct UnreachableProver;

#[cfg(all(test, feature = "shielded"))]
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

#[cfg(test)]
pub(crate) fn empty_manager() -> Arc<PlatformWalletManager<NoopTestPersister>> {
    let sdk = Arc::new(SdkBuilder::new_mock().build().expect("mock sdk"));
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NoopTestPersister),
        Arc::new(NoopTestEventHandler),
    ))
}

#[cfg(test)]
pub(crate) fn empty_address_wallet() -> PlatformAddressWallet {
    let sdk = Arc::new(SdkBuilder::new_mock().build().expect("mock sdk"));
    let manager = WalletManager::new(sdk.network);
    platform_address_wallet_in(sdk, Arc::new(RwLock::new(manager)), [0; 32])
}

/// Build a full [`PlatformWallet`] over a mock SDK and a no-op persister, wired
/// through a real [`PlatformWalletManager`] so its `wallet_manager` `Arc` and
/// `wallet_id` are production-shaped. Returns the manager (which the caller must
/// keep alive — it owns the wallet-event adapter task and the registered
/// `Arc<PlatformWallet>`) alongside the wallet id.
///
/// Used by FFI-layer tests that need genuine `PlatformWallet` aliases, e.g. the
/// `platform_wallet_destroy` regression asserting that destroying wrapper
/// aliases never sweeps an independently-owned deferred-payment token.
pub async fn test_platform_wallet_manager() -> (
    Arc<crate::PlatformWalletManager<NoopTestPersister>>,
    WalletId,
) {
    test_platform_wallet_manager_with(Arc::new(NoopTestPersister)).await
}

/// Mnemonic of the wallet [`test_platform_wallet_manager`] creates: the
/// canonical all-`abandon` BIP-39 test vector.
pub const TEST_PLATFORM_WALLET_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// A French BIP-39 test phrase, for checks that every language is accepted.
pub const TEST_FRENCH_MNEMONIC: &str =
    "abaisser agréable inductif agréable éligible achat bolide boucle amateur exister dérober bloquer";

/// A phrase in no BIP-39 wordlist.
pub const TEST_INVALID_MNEMONIC: &str = "definitely not a bip39 phrase at all zz";

/// The public key of the fixed secret `0x42…` that [`p2pkh_spend_tx`] spends
/// from.
pub fn test_pubkey() -> AddressPublicKey {
    let sk = EcdsaSecretKey::from_bytes(&[0x42u8; 32]).expect("valid secret key");
    AddressPublicKey::new(sk.public_key())
}

/// A testnet transaction paying 151072 duffs to a P2PKH output, with
/// `script_sig` on its one input.
pub fn tx_with_script_sig(script_sig: ScriptBuf) -> Transaction {
    let addr = Address::dummy(Network::Testnet, 1);
    let mut tx = Transaction::dummy(&addr, 1..2, &[151_072]);
    tx.input[0].script_sig = script_sig;
    tx
}

/// One P2PKH-shaped input, one P2PKH output of 151072 duffs and one
/// OP_RETURN output, plus the address the input claims.
pub fn p2pkh_spend_tx() -> (Transaction, Address) {
    let pubkey = test_pubkey();
    let addr = Address::p2pkh(&pubkey, Network::Testnet);
    let mut tx = tx_with_script_sig(
        Builder::new()
            .push_slice([0x30u8; 71])
            .push_key(&pubkey)
            .into_script(),
    );
    tx.output.push(TxOut {
        value: 0,
        script_pubkey: ScriptBuf::new_op_return(&[0xAAu8; 4]),
    });
    (tx, addr)
}

/// [`test_platform_wallet_manager`] over a caller-supplied persister, for tests
/// whose behaviour depends on what the backend attests.
pub async fn test_platform_wallet_manager_with<P>(
    persister: Arc<P>,
) -> (Arc<crate::PlatformWalletManager<P>>, WalletId)
where
    P: crate::changeset::PlatformWalletPersistence + 'static,
{
    test_platform_wallet_manager_on(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
        persister,
    )
    .await
}

/// [`test_platform_wallet_manager_with`] on a caller-built SDK, for tests whose behaviour
/// depends on the protocol version the SDK builds at.
pub async fn test_platform_wallet_manager_on<P>(
    sdk: dash_sdk::Sdk,
    persister: Arc<P>,
) -> (Arc<crate::PlatformWalletManager<P>>, WalletId)
where
    P: crate::changeset::PlatformWalletPersistence + 'static,
{
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    let sdk = Arc::new(sdk);
    let event_handler: Arc<dyn crate::events::PlatformEventHandler> =
        Arc::new(NoopTestEventHandler);
    let manager = Arc::new(crate::PlatformWalletManager::new(
        sdk,
        persister,
        event_handler,
    ));

    let mnemonic =
        Mnemonic::from_phrase(TEST_PLATFORM_WALLET_MNEMONIC).expect("valid test mnemonic");
    let seed_bytes = mnemonic.to_seed("");
    // `Some(0)` skips the SPV birth-height lookup so the create never hits the
    // network.
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create test wallet");
    let wallet_id = wallet.wallet_id();
    (manager, wallet_id)
}

/// Synchronous wrapper over [`test_platform_wallet_manager`] for blocking
/// tests: builds the manager on its own runtime, resolves the wallet handle
/// outside it, and leaks the manager so the registered `Arc<PlatformWallet>`
/// stays alive — the same threading shape the FFI worker gives these calls.
#[cfg(test)]
pub(crate) fn sync_test_platform_wallet() -> Arc<crate::wallet::platform_wallet::PlatformWallet> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let (manager, wallet_id) = runtime.block_on(test_platform_wallet_manager());
    let wallet = manager
        .get_wallet_blocking(&wallet_id)
        .expect("test wallet");
    std::mem::forget(manager);
    wallet
}

/// Canonical all-`abandon` BIP-39 test vector. Fixed (not
/// `TestWalletContext::new_random`) so every key it derives is a stable golden —
/// which is what lets the signed-message tests pin an RFC6979-deterministic
/// signature and cross-check it against dashj.
#[cfg(test)]
pub(crate) const MESSAGE_SIGNING_TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// Builds a testnet wallet manager from a KNOWN mnemonic with one derived BIP44
/// external address, and NO funding.
///
/// The unfunded counterpart of [`funded_wallet_manager`], for operations that
/// prove key ownership rather than move value — signing a message needs a
/// derivation path and a signer, never a UTXO. Returns the manager, the wallet
/// id, a soft signer over the wallet's seed, and that first receive address.
///
/// `#[cfg(test)]` rather than `test-utils`-gated: only this crate's own unit
/// tests consume it, so under the FFI crate's `test-utils` build it would
/// compile with no user and trip `dead_code`.
#[cfg(test)]
pub(crate) async fn mnemonic_wallet_manager(
    phrase: &str,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    WalletSigner,
    dashcore::Address,
) {
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Mnemonic;

    let mnemonic = Mnemonic::from_phrase(phrase).expect("valid test mnemonic");
    let wallet = Wallet::from_mnemonic(
        mnemonic,
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("wallet construction from a known mnemonic");
    let mut managed_wallet =
        ManagedWalletInfo::from_wallet_with_name(&wallet, "SignMessage".to_string(), 0);

    let xpub = wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .expect("default options create BIP44 account 0")
        .account_xpub;
    // `true` registers the address in the external pool, which is what makes it
    // findable by `address_derivation_path` — an unregistered gap-limit address
    // is deliberately not signable.
    let receive_address = managed_wallet
        .first_bip44_managed_account_mut()
        .expect("managed BIP44 account 0")
        .next_receive_address(Some(&xpub))
        .expect("first BIP44 receive address");

    let signer = WalletSigner {
        wallet: wallet.clone(),
    };
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };

    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm.insert_wallet(wallet, info).expect("insert wallet");

    (
        Arc::new(RwLock::new(wm)),
        wallet_id,
        signer,
        receive_address,
    )
}

/// A `PlatformWallet` over the wallet `wallet_id` that `wallet_manager` holds.
#[cfg(test)]
pub(crate) async fn platform_wallet_in(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> PlatformWallet {
    let (network, generation) = {
        let manager = wallet_manager.read().await;
        let (wallet, info) = manager
            .get_wallet_and_info(&wallet_id)
            .expect("wallet present");
        (wallet.network, Arc::clone(&info.generation))
    };
    let sdk = SdkBuilder::new_mock()
        .with_network(network)
        .build()
        .expect("mock sdk");
    let spv = Arc::new(SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wallet_manager,
        generation,
        Arc::new(Notify::new()),
        Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
    )
}

/// A `PlatformAddressWallet` over the wallet `wallet_id` that `wallet_manager`
/// holds, on `sdk`, with no persistence. The address provider is left
/// uninitialised, so it suits operations that read only the SDK and the
/// wallet manager (input planning, address enumeration, history queries).
#[cfg(test)]
pub(crate) fn platform_address_wallet_in(
    sdk: Arc<dash_sdk::Sdk>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> PlatformAddressWallet {
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let spv = Arc::new(SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    let asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(SpvBroadcaster::new(spv)),
        persister.clone(),
    ));
    PlatformAddressWallet::new_unbound(sdk, wallet_manager, wallet_id, asset_locks, persister)
}

/// An unpinned testnet mock SDK still at its starting protocol version (14), as an SDK is
/// before its first proved read, on a network a verified answer has shown at `network`
/// (`Sdk::mock_verified_protocol_version`, which leaves the SDK's own version where it is).
#[cfg(test)]
pub(crate) fn cold_mock_sdk_on_network_at(network: u32) -> dash_sdk::Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(network)
        .expect("a mock SDK takes a verified version");
    assert_eq!(
        sdk.protocol_version_number(),
        min_protocol_version(Network::Testnet),
        "the SDK has not learned the network's version"
    );
    sdk
}

/// A testnet mock SDK pinned at the latest protocol version this build knows, on a network a
/// verified answer has shown at `network`, which may be below the SDK's own version
/// (`Sdk::mock_verified_protocol_version`; a pinned SDK never moves).
#[cfg(test)]
pub(crate) fn pinned_mock_sdk_on_network_at(network: u32) -> dash_sdk::Sdk {
    let latest = dpp::version::PlatformVersion::latest();
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(latest)
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(network)
        .expect("a mock SDK takes a verified version");
    assert_eq!(
        sdk.protocol_version_number(),
        latest.protocol_version,
        "the pinned SDK stays at its own version"
    );
    sdk
}

/// A valid Orchard payment address, deterministic in `seed_byte`, for tests
/// that need a recipient without a shielded key set: the external address
/// at diversifier index 0 of the spending key whose 32 bytes all equal
/// `seed_byte`. Two different seed bytes give two different addresses.
#[cfg(all(test, feature = "shielded"))]
pub fn orchard_address_fixture(seed_byte: u8) -> dpp::address_funds::OrchardAddress {
    use grovedb_commitment_tree::{FullViewingKey, Scope, SpendingKey};
    let spending_key =
        SpendingKey::from_bytes([seed_byte; 32]).expect("a constant spending key is on the curve");
    let full_viewing_key = FullViewingKey::from(&spending_key);
    dpp::address_funds::OrchardAddress::from(full_viewing_key.address_at(0u32, Scope::External))
}

/// Thread-scoped `tracing` event capture for tests that assert on log output.
///
/// Every capturing test must route through the one globally-installed
/// subscriber here rather than installing its own — see [`RecorderRouter`].
#[cfg(test)]
pub(crate) mod tracing_capture {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex, OnceLock};

    use tracing::field::{Field, Visit};
    use tracing::Level;
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::Layer;

    /// Level and message of every event recorded while registered as the
    /// current thread's active recorder (see [`RecordingGuard`]).
    #[derive(Clone, Default)]
    pub(crate) struct RecordedEvents {
        events: Arc<Mutex<Vec<(Level, String)>>>,
        on_event: Option<EventHook>,
    }

    /// What runs, inline on the emitting thread, for every recorded event's message.
    type EventHook = Arc<dyn Fn(&str) + Send + Sync>;

    impl RecordedEvents {
        /// A recorder that also runs `hook` with the message of every event, the moment it
        /// is emitted: for a test that needs the world to change at a chosen point of the
        /// code under test.
        pub(crate) fn with_hook(hook: impl Fn(&str) + Send + Sync + 'static) -> Self {
            Self {
                events: Arc::default(),
                on_event: Some(Arc::new(hook)),
            }
        }

        pub(crate) fn entries(&self) -> Vec<(Level, String)> {
            self.events.lock().expect("recorded events mutex").clone()
        }

        fn record(&self, event: &tracing::Event<'_>) {
            struct MessageVisitor(String);
            impl Visit for MessageVisitor {
                fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut visitor = MessageVisitor(String::new());
            event.record(&mut visitor);
            if let Some(hook) = &self.on_event {
                hook(&visitor.0);
            }
            self.events
                .lock()
                .expect("recorded events mutex")
                .push((*event.metadata().level(), visitor.0));
        }
    }

    thread_local! {
        /// Where events from THIS thread go. Set only by [`RecordingGuard`].
        static ACTIVE_RECORDER: RefCell<Option<RecordedEvents>> = const { RefCell::new(None) };
    }

    /// Routes every event to whichever [`RecordedEvents`] the emitting thread
    /// registered in [`ACTIVE_RECORDER`]. Installed as the process-wide
    /// default exactly once — never per-test.
    ///
    /// A per-test `tracing::subscriber::set_default` swap is flaky under
    /// `cargo test`'s parallel harness: tracing's per-callsite `Interest` cache
    /// is process-global, so a concurrent test's swap/drop can race the
    /// interest rebuild yours triggers and the event silently never reaches
    /// your subscriber — even though dispatch stays correctly on your own
    /// thread (confirmed: emitting and installing thread IDs matched on a
    /// captured failure). Installing once, before any callsite is hit,
    /// sidesteps the race: routing then goes through a thread-local this code
    /// owns rather than tracing's default-swap machinery.
    struct RecorderRouter;

    impl<S: tracing::Subscriber> Layer<S> for RecorderRouter {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
            ACTIVE_RECORDER.with(|slot| {
                if let Some(recorder) = slot.borrow().as_ref() {
                    recorder.record(event);
                }
            });
        }
    }

    static GLOBAL_ROUTER_INIT: OnceLock<()> = OnceLock::new();

    /// Scopes [`ACTIVE_RECORDER`] to `recorder` for this thread and lifetime.
    pub(crate) struct RecordingGuard;

    impl RecordingGuard {
        pub(crate) fn install(recorder: RecordedEvents) -> Self {
            GLOBAL_ROUTER_INIT.get_or_init(|| {
                let subscriber = tracing_subscriber::registry().with(RecorderRouter);
                // `get_or_init` runs this exactly once, so the only way to
                // fail is something outside it having installed a process-wide
                // default first. Discarding that would leave the router
                // uninstalled while this latch still reports success, and every
                // guard below would capture nothing at all.
                tracing::subscriber::set_global_default(subscriber).expect(
                    "the event-recording subscriber must become the process-wide default: \
                     another global subscriber is already installed, so no test can capture",
                );
            });
            ACTIVE_RECORDER.with(|slot| *slot.borrow_mut() = Some(recorder));
            Self
        }
    }

    impl Drop for RecordingGuard {
        fn drop(&mut self) {
            ACTIVE_RECORDER.with(|slot| *slot.borrow_mut() = None);
        }
    }
}

/// Blocks processed again for addresses a later transaction derives, the way
/// dash-spv's filter sync delivers them, for a wallet whose events the test
/// reads from the manager's persistence channel.
#[cfg(test)]
pub(crate) mod block_rescan {
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::sync::Arc;

    use dashcore::{Address, Block, Network, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
    use dashcore::{InstantLock, Witness};
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::ManagedWalletInfo;
    use key_wallet::Wallet;
    use key_wallet_manager::{WalletEvent, WalletInterface, WalletManager};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::sync::RwLock;

    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

    /// A new testnet wallet with the default accounts.
    pub(crate) fn new_wallet() -> Wallet {
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default)
            .expect("a random wallet")
    }

    /// A testnet wallet manager holding `wallet` with fresh managed state,
    /// and the receiver of the manager's persistence channel, which the event
    /// adapter drains in production.
    pub(crate) fn wallet_manager_with_events(
        wallet: Wallet,
    ) -> (
        Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        WalletId,
        UnboundedReceiver<WalletEvent>,
    ) {
        let info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: ManagedWalletInfo::from_wallet(&wallet, 0),
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let mut manager = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let wallet_id = manager.insert_wallet(wallet, info).expect("insert wallet");
        let receiver = manager
            .take_persistence_receiver()
            .expect("a new manager's persistence receiver is untaken");
        (Arc::new(RwLock::new(manager)), wallet_id, receiver)
    }

    /// The gap limit of the external pool of `wallet`'s funds account
    /// `account`.
    pub(crate) fn external_gap_limit(wallet: &Wallet, account: AccountType) -> u32 {
        external_pool(wallet, account).gap_limit()
    }

    /// The addresses at indexes `0..count` of the external pool of `wallet`'s
    /// funds account `account`, derived from the account's key.
    pub(crate) fn external_addresses(
        wallet: &Wallet,
        account: AccountType,
        count: u32,
    ) -> Vec<Address> {
        let mut pool = external_pool(wallet, account);
        let have = pool.highest_generated().map_or(0, |highest| highest + 1);
        pool.generate_addresses(
            count.saturating_sub(have),
            &wallet.key_source_for_account(account),
        )
        .expect("derive the pool's addresses");
        (0..count)
            .map(|index| pool.address_at_index(index).expect("a derived address"))
            .collect()
    }

    fn external_pool(wallet: &Wallet, account: AccountType) -> AddressPool {
        ManagedWalletInfo::from_wallet(wallet, 0)
            .accounts
            .funds_account(&account)
            .expect("the wallet has the account")
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::External)
            .expect("an external pool")
            .clone()
    }

    /// A transaction paying `value` to each of `addresses`, spending an
    /// outpoint no wallet holds (one per `input_vout`).
    pub(crate) fn transaction_paying(
        addresses: &[Address],
        value: u64,
        input_vout: u32,
    ) -> Transaction {
        transaction_spending(
            OutPoint {
                txid: Txid::from_byte_array([0xF0; 32]),
                vout: input_vout,
            },
            addresses,
            value,
        )
    }

    /// A transaction spending `input` and paying `value` to each of
    /// `addresses`.
    pub(crate) fn transaction_spending(
        input: OutPoint,
        addresses: &[Address],
        value: u64,
    ) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: input,
                script_sig: ScriptBuf::new(),
                sequence: u32::MAX,
                witness: Witness::new(),
            }],
            output: addresses
                .iter()
                .map(|address| TxOut {
                    value,
                    script_pubkey: address.script_pubkey(),
                })
                .collect(),
            special_transaction_payload: None,
        }
    }

    /// Processes `block` for `wallet_id` once, without the re-scans its
    /// derivations ask for.
    pub(crate) async fn process_block_once(
        manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        wallet_id: WalletId,
        block: &Block,
        height: u32,
    ) -> Vec<ScriptBuf> {
        manager
            .write()
            .await
            .process_block_for_wallets(
                block,
                block.block_hash(),
                height,
                &BTreeSet::from([wallet_id]),
            )
            .await
            .new_scripts
            .remove(&wallet_id)
            .unwrap_or_default()
    }

    /// Processes `block` for `wallet_id` the way dash-spv's filter sync does:
    /// once, then again while a pass derives scripts the block pays (the
    /// rescan for new scripts fetches a block whose filter matches them).
    /// Returns how many passes ran.
    pub(crate) async fn process_block_with_rescans(
        manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        wallet_id: WalletId,
        block: &Block,
        height: u32,
    ) -> usize {
        let paid: HashSet<&ScriptBuf> = block
            .txdata
            .iter()
            .flat_map(|transaction| transaction.output.iter().map(|out| &out.script_pubkey))
            .collect();
        let mut passes = 0;
        loop {
            passes += 1;
            let derived = process_block_once(manager, wallet_id, block, height).await;
            if !derived.iter().any(|script| paid.contains(script)) {
                return passes;
            }
        }
    }

    /// Hands `transaction` to the manager as a mempool sighting with no
    /// InstantSend lock.
    pub(crate) async fn see_in_mempool(
        manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        transaction: &Transaction,
    ) {
        manager
            .write()
            .await
            .process_mempool_transaction(transaction, None::<InstantLock>)
            .await;
    }
}
