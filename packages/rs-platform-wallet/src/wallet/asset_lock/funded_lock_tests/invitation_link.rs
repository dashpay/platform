//! The link of an invitation, made at its creation and again from the row of its voucher lock.

use super::*;
use crate::changeset::PersistenceCapabilities;
use crate::test_support::RecordingPersister;
use crate::wallet::identity::crypto::{
    parse_invitation_uri, voucher_credit_output, InviterInfo, ParsedInvitation,
};
use crate::wallet::identity::network::{InvitationLink, SeedCryptoProvider, MAX_INVITATION_DUFFS};
use dash_sdk::dpp::dashcore::transaction::special_transaction::TransactionPayload;
use dashcore::{InstantLock, Transaction, TxOut};
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use tokio::sync::RwLock;

const AMOUNT: u64 = 1_000_000;

fn sdk_at(version: &'static PlatformVersion) -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .unwrap()
}

/// A wallet whose voucher lock is tracked with some status and proof.
struct Voucher {
    wallet: Arc<PlatformWallet>,
    store: Arc<RecordingPersister>,
    sdk: dash_sdk::Sdk,
    out_point: OutPoint,
    path: DerivationPath,
}

impl Voucher {
    async fn new(status: AssetLockStatus) -> Self {
        Self::on(sdk_at(PlatformVersion::latest()), status).await
    }

    async fn on(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Self {
        Self::kept_by(sdk, PersistenceCapabilities::INVITATION_CREATION, status).await
    }

    async fn kept_by(
        sdk: dash_sdk::Sdk,
        capabilities: PersistenceCapabilities,
        status: AssetLockStatus,
    ) -> Self {
        let store = Arc::new(RecordingPersister::new().attesting(capabilities));
        let (manager, wallet_id) =
            test_platform_wallet_manager_on(sdk.clone(), Arc::clone(&store)).await;
        let wallet = manager.registered_wallet(&wallet_id).await;
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 5_000_000).await;
        let (out_point, path) = track_lock_of(
            &wallet,
            &signer,
            AssetLockFundingType::IdentityInvitation,
            0,
            AMOUNT,
            status,
        )
        .await;
        Self {
            wallet,
            store,
            sdk,
            out_point,
            path,
        }
    }

    async fn row(&self) -> TrackedAssetLock {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets.info(&self.wallet.wallet_id()).tracked_asset_locks[&self.out_point].clone()
    }

    async fn change_row(&self, change: impl FnOnce(&mut TrackedAssetLock)) {
        let mut wallets = self.wallet.wallet_manager().write().await;
        change(
            wallets
                .info_mut(&self.wallet.wallet_id())
                .tracked_asset_locks
                .get_mut(&self.out_point)
                .unwrap(),
        );
    }

    /// The same voucher as the second credit output of its transaction, whose first one pays
    /// another invitation key of this wallet.
    async fn behind_another_voucher(mut self) -> Self {
        let mut wallets = self.wallet.wallet_manager().write().await;
        let info = wallets.info_mut(&self.wallet.wallet_id());
        let mut row = info.tracked_asset_locks.remove(&self.out_point).unwrap();
        let account = info.core_wallet.accounts.identity_invitation.as_ref();
        let another_key = account.unwrap().managed_account_type().address_pools()[0]
            .address_at_index(3)
            .unwrap();
        let Some(TransactionPayload::AssetLockPayloadType(payload)) =
            &mut row.transaction.special_transaction_payload
        else {
            panic!("an asset lock");
        };
        payload.credit_outputs.insert(
            0,
            TxOut {
                value: 2 * AMOUNT,
                script_pubkey: another_key.script_pubkey(),
            },
        );
        self.out_point = OutPoint::new(row.transaction.txid(), 1);
        row.out_point = self.out_point;
        row.proof = Some(AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: self.out_point,
        }));
        info.tracked_asset_locks.insert(self.out_point, row);
        drop(wallets);
        self
    }

    /// The wallet sees the voucher's funding transaction in `context`.
    async fn see_funding_in(&self, context: TransactionContext) {
        let transaction = self.row().await.transaction;
        see_transaction_in(
            self.wallet.wallet_manager(),
            &self.wallet.wallet_id(),
            &transaction,
            context,
        )
        .await;
    }

    async fn platform_proves(&mut self, state: StoredAssetLockInfo) {
        self.sdk
            .mock()
            .expect_fetch(self.out_point, Some(state))
            .await
            .unwrap();
    }

    async fn platform_has_the_invitees_identity(&mut self, claimed: bool) {
        let id = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1,
            out_point: self.out_point,
        })
        .create_identifier()
        .unwrap();
        self.sdk
            .mock()
            .expect_fetch(id, claimed.then(|| fixtures::identity(id, BTreeMap::new())))
            .await
            .unwrap();
    }

    /// The link the creation returns once the lock is broadcast.
    async fn created_link(&self, inviter: Option<&InviterInfo>) -> WalletResult<String> {
        self.wallet
            .identity()
            .funded_invitation_uri(&self.path, self.out_point, inviter, 0, &keys())
            .await
    }

    async fn link(&self) -> WalletResult<InvitationLink> {
        self.wallet
            .identity()
            .invitation_link(&self.out_point, &keys())
            .await
    }

    /// The link hands over the voucher: its key owns the credit output of the funding transaction
    /// it names.
    async fn assert_hands_over(&self, link: &ParsedInvitation) {
        assert_eq!(link.funding_txid, self.out_point.txid.to_string());
        let transaction = self.row().await.transaction;
        let (index, output) = voucher_credit_output(&transaction, &link.voucher_key).unwrap();
        assert_eq!((index, output.value), (self.out_point.vout, AMOUNT));
    }

    /// The statuses stored for the lock, in order.
    fn stored_statuses(&self) -> Vec<AssetLockStatus> {
        self.store
            .committed(&self.wallet.wallet_id())
            .iter()
            .filter_map(|changes| changes.asset_locks.as_ref())
            .filter_map(|locks| locks.asset_locks.get(&self.out_point))
            .map(|row| row.status.clone())
            .collect()
    }
}

async fn see_transaction_in(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    transaction: &Transaction,
    context: TransactionContext,
) {
    let record = TransactionRecord::new(
        transaction.clone(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        context,
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        Vec::new(),
        Vec::new(),
        0,
    );
    let mut wallets = wallet_manager.write().await;
    wallets
        .info_mut(wallet_id)
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .transactions_mut()
        .insert(record.txid, record);
}

fn keys() -> SeedCryptoProvider {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    SeedCryptoProvider::from_seed(*seed, Network::Testnet)
}

fn instant_lock_of(out_point: OutPoint) -> InstantLock {
    InstantLock {
        txid: out_point.txid,
        ..Default::default()
    }
}

fn chain_locked_at(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        dashcore::BlockHash::all_zeros(),
        1_650_000_000,
    ))
}

#[tokio::test]
async fn should_make_the_link_the_creation_returned_again_without_the_inviter() {
    let inviter = InviterInfo {
        username: Some("alice".to_string()),
        display_name: None,
        avatar_url: None,
    };
    let mut voucher = Voucher::new(AssetLockStatus::Broadcast).await;
    voucher
        .platform_proves(StoredAssetLockInfo::NotPresent)
        .await;
    voucher
        .see_funding_in(TransactionContext::InstantSend(instant_lock_of(
            voucher.out_point,
        )))
        .await;
    let created = voucher.created_link(Some(&inviter)).await.unwrap();

    let link = voucher.link().await.unwrap();

    assert!(link.state_checked);
    let (created, again) = (
        parse_invitation_uri(&created).unwrap(),
        parse_invitation_uri(&link.uri).unwrap(),
    );
    voucher.assert_hands_over(&again).await;
    assert_eq!(again.voucher_key, created.voucher_key);
    assert_eq!(again.funding_txid, created.funding_txid);
    assert!(again.islock_hex.is_some());
    assert_eq!(again.islock_hex, created.islock_hex);
    assert!(created.inviter.is_some());
    assert!(again.inviter.is_none());
    assert_eq!(link.uri, voucher.created_link(None).await.unwrap());
}

/// The claim side takes a link without an InstantSend lock once the funding transaction is
/// ChainLocked, and that is what this proof says.
#[tokio::test]
async fn should_make_a_link_from_a_chain_lock_proof() {
    for status in [
        AssetLockStatus::ChainLocked,
        AssetLockStatus::RecoveredFromChain,
    ] {
        let mut voucher = Voucher::new(status).await;
        voucher
            .platform_proves(StoredAssetLockInfo::NotPresent)
            .await;

        let link = voucher.link().await.unwrap();

        assert!(link.state_checked);
        let parsed = parse_invitation_uri(&link.uri).unwrap();
        assert!(parsed.islock_hex.is_none());
        voucher.assert_hands_over(&parsed).await;
    }
}

/// A wallet rebuilt from the chain tracks every output that pays it, so the voucher need not be
/// the first: its link must not carry the key of another one.
#[tokio::test]
async fn should_make_the_link_of_a_voucher_that_is_not_the_first_output() {
    let mut voucher = Voucher::new(AssetLockStatus::RecoveredFromChain)
        .await
        .behind_another_voucher()
        .await;
    voucher
        .platform_proves(StoredAssetLockInfo::NotPresent)
        .await;

    let link = voucher.link().await.unwrap();

    voucher
        .assert_hands_over(&parse_invitation_uri(&link.uri).unwrap())
        .await;
}

/// A host can import a voucher lock before sync shows it to the wallet. Its key can then leave in
/// a link, so no later voucher may be funded to it, a restart in between included.
#[tokio::test]
async fn should_fund_no_new_voucher_to_the_key_of_an_imported_one() {
    let paid = Voucher::new(AssetLockStatus::ChainLocked).await;
    let row = paid.row().await;
    let store =
        Arc::new(RecordingPersister::new().attesting(PersistenceCapabilities::INVITATION_CREATION));
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(paid.sdk.clone(), Arc::clone(&store)).await;
    let restored = manager.registered_wallet(&wallet_id).await;
    let signer = fund_test_platform_wallet(restored.wallet_manager(), &wallet_id, 5_000_000).await;

    let asset_locks = Arc::clone(restored.asset_locks());
    tokio::task::spawn_blocking(move || {
        asset_locks.recover_asset_lock_blocking(
            row.transaction,
            row.amount,
            row.account_index,
            row.funding_type,
            row.identity_index,
            row.out_point,
            row.proof,
        )
    })
    .await
    .unwrap();

    let imported = store
        .committed(&wallet_id)
        .into_iter()
        .find(|changes| changes.asset_locks.is_some())
        .unwrap();
    let marked: Vec<_> = imported
        .core
        .unwrap()
        .addresses_marked_used
        .into_iter()
        .map(|marked| {
            (
                marked.account_type,
                marked.info.path.clone(),
                marked.info.is_used(),
            )
        })
        .collect();
    assert_eq!(
        marked,
        [(AccountType::IdentityInvitation, paid.path.clone(), true)]
    );
    let (_, next_path) = track_lock_of(
        &restored,
        &signer,
        AssetLockFundingType::IdentityInvitation,
        0,
        AMOUNT,
        AssetLockStatus::Built,
    )
    .await;
    assert_ne!(next_path, paid.path);
}

/// A lower-level call builds a voucher of any amount, but a link hands all of it to whoever holds
/// the link.
#[tokio::test]
async fn should_make_no_link_of_a_voucher_above_the_cap() {
    let voucher = Voucher::new(AssetLockStatus::ChainLocked).await;
    voucher
        .change_row(|row| row.amount = MAX_INVITATION_DUFFS)
        .await;
    voucher.link().await.unwrap();

    voucher
        .change_row(|row| {
            row.amount = MAX_INVITATION_DUFFS + 1;
            row.status = AssetLockStatus::Built;
            row.proof = None;
        })
        .await;
    let error = voucher.link().await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(message) if message.contains("exceeds the cap")
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        voucher.row().await.status,
        AssetLockStatus::Built,
        "the voucher is not sent either"
    );
}

/// The creation makes no link from a ChainLock proof, but the voucher is listed, and the error
/// names it so that the host can say so.
#[tokio::test]
async fn should_name_the_voucher_when_its_creation_ends_without_a_link() {
    let voucher = Voucher::new(AssetLockStatus::Broadcast).await;
    voucher.see_funding_in(chain_locked_at(42)).await;

    let error = voucher.created_link(None).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(message)
            if message.contains("make its link from there")
    );
    assert_holds(&error, voucher.out_point);
}

/// A claim Platform refused may have charged the voucher. What is left can still be claimed, and
/// is the invitee's to have.
#[tokio::test]
async fn should_make_the_link_of_a_voucher_a_refused_claim_took_part_of() {
    let mut voucher = Voucher::new(AssetLockStatus::ChainLocked).await;
    voucher
        .platform_proves(StoredAssetLockInfo::PartiallyConsumed(
            AssetLockValue::new(100, Vec::new(), 40, Vec::new(), PlatformVersion::latest())
                .unwrap(),
        ))
        .await;

    let link = voucher.link().await.unwrap();

    assert!(link.state_checked);
    voucher
        .assert_hands_over(&parse_invitation_uri(&link.uri).unwrap())
        .await;
    assert_eq!(voucher.row().await.status, AssetLockStatus::ChainLocked);
}

/// A lower-level call builds a voucher lock on any store. One that forgets it hands out the same
/// key index again after a restart, so the key must not leave the wallet there.
#[tokio::test]
async fn should_make_no_link_on_a_store_that_cannot_keep_the_voucher() {
    let needed = PersistenceCapabilities::INVITATION_CREATION;
    for missing in [
        PersistenceCapabilities::ATOMIC_CHANGESETS,
        PersistenceCapabilities::INVITATIONS,
        PersistenceCapabilities::TRACKED_ASSET_LOCKS,
        PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES,
        PersistenceCapabilities::WALLET_RESTORE,
    ] {
        let voucher = Voucher::kept_by(
            sdk_at(PlatformVersion::latest()),
            missing.missing(needed),
            AssetLockStatus::Built,
        )
        .await;

        let error = voucher.link().await.unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Persistence(message) if message.contains(missing.names()[0])
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(
            voucher.row().await.status,
            AssetLockStatus::Built,
            "the voucher is not sent either"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_link_for_a_voucher_the_wallet_knows_is_used() {
    let voucher = Voucher::new(AssetLockStatus::Consumed).await;

    let error = voucher.link().await.unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(refused) if refused == voucher.out_point
    );
}

/// Proved by the state of its outpoint, or where that is not known by the identity its claim
/// created.
#[tokio::test]
async fn should_refuse_a_link_for_a_voucher_platform_proves_used_and_record_it() {
    for outpoint_known in [true, false] {
        let mut voucher = Voucher::new(AssetLockStatus::ChainLocked).await;
        if outpoint_known {
            voucher
                .platform_proves(StoredAssetLockInfo::FullyConsumed)
                .await;
        } else {
            voucher.platform_has_the_invitees_identity(true).await;
        }

        let error = voucher.link().await.unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(refused) if refused == voucher.out_point
        );
        assert_eq!(voucher.row().await.status, AssetLockStatus::Consumed);
        assert_eq!(
            voucher.stored_statuses().last(),
            Some(&AssetLockStatus::Consumed)
        );
    }
}

/// A read that failed, or a network that does not serve it, does not keep an unused voucher from
/// its owner: the link is made, and says that the voucher's state is not known.
#[tokio::test]
async fn should_mark_a_link_unchecked_when_platform_does_not_say_whether_it_is_used() {
    let not_served = PlatformVersion::get(15).unwrap();
    for (version, identity_read) in [
        (PlatformVersion::latest(), false),
        (PlatformVersion::latest(), true),
        (not_served, true),
    ] {
        let mut voucher = Voucher::on(sdk_at(version), AssetLockStatus::ChainLocked).await;
        if identity_read {
            voucher.platform_has_the_invitees_identity(false).await;
        }

        let link = voucher.link().await.unwrap();

        assert!(!link.state_checked, "version {}", version.protocol_version);
        voucher
            .assert_hands_over(&parse_invitation_uri(&link.uri).unwrap())
            .await;
        assert_eq!(voucher.row().await.status, AssetLockStatus::ChainLocked);
    }
}

/// A host marks an invitation reclaimed on its own copy of the entry. A link made again must not
/// set that back.
#[tokio::test]
async fn should_not_write_the_entry_when_a_link_is_made_again() {
    let mut voucher = Voucher::new(AssetLockStatus::RecoveredFromChain).await;
    voucher
        .platform_proves(StoredAssetLockInfo::NotPresent)
        .await;

    voucher.link().await.unwrap();

    assert_eq!(
        voucher.stored_statuses(),
        [
            AssetLockStatus::RecoveredFromChain,
            AssetLockStatus::ChainLocked
        ],
        "what Platform proved about the lock is stored"
    );
    assert!(voucher
        .store
        .committed(&voucher.wallet.wallet_id())
        .iter()
        .all(|changes| changes.invitations.is_none()));
}

/// Accepts every transaction and has the network lock it at once.
struct LockingSpvChannel {
    wallet: Arc<PlatformWallet>,
    sends: AtomicUsize,
}

#[async_trait::async_trait]
impl SpvChannel for LockingSpvChannel {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        see_transaction_in(
            self.wallet.wallet_manager(),
            &self.wallet.wallet_id(),
            transaction,
            TransactionContext::InstantSend(instant_lock_of(OutPoint::new(transaction.txid(), 0))),
        )
        .await;
        Ok(BroadcastResult::Accepted { relayed_by: 1 })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

/// The creation was killed around its broadcast: the voucher is sent, and its link is made from
/// the proof that brings.
#[tokio::test]
async fn should_send_a_voucher_without_a_proof_before_making_its_link() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let mut voucher = Voucher::new(status).await;
        voucher
            .platform_proves(StoredAssetLockInfo::NotPresent)
            .await;
        let channel = Arc::new(LockingSpvChannel {
            wallet: Arc::clone(&voucher.wallet),
            sends: AtomicUsize::new(0),
        });
        let mut identity = voucher.wallet.identity().clone();
        identity.asset_locks = Arc::new(AssetLockManager::new(
            Arc::clone(&identity.core.sdk),
            Arc::clone(&identity.core.wallet_manager),
            identity.core.wallet_id,
            Arc::new(Notify::new()),
            Arc::new(SpvBroadcaster::from_channel(channel.clone())),
            identity.persister.clone(),
            Arc::clone(identity.asset_locks.core.generation()),
        ));

        let link = identity
            .invitation_link(&voucher.out_point, &keys())
            .await
            .unwrap();

        assert_eq!(channel.sends.load(Ordering::SeqCst), 1);
        let parsed = parse_invitation_uri(&link.uri).unwrap();
        assert!(parsed.islock_hex.is_some());
        voucher.assert_hands_over(&parsed).await;
        assert_matches!(
            voucher.row().await.proof,
            Some(AssetLockProof::Instant(InstantAssetLockProof { .. }))
        );
    }
}

/// A row rebuilt from the chain has no InstantSend lock to put in a link, so its link waits for
/// the ChainLock. Told at once, and as nothing sent: the host asks again later.
#[tokio::test]
async fn should_say_that_a_link_waits_for_the_chain_lock_of_a_lock_rebuilt_without_a_proof() {
    for status in [
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::RecoveredFromChain,
    ] {
        let voucher = Voucher::new(status.clone()).await;
        voucher.change_row(|row| row.proof = None).await;

        let error = voucher.link().await.unwrap_err();

        assert_matches!(
            &error,
            PlatformWalletError::AssetLockNotChainLocked {
                message,
                after_broadcast: false,
            } if message.contains("can be made once"),
            "{status:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(error.is_retryable());
        assert_eq!(voucher.row().await.status, status);
    }
}

#[tokio::test]
async fn should_make_the_link_of_a_recovered_lock_once_its_transaction_is_chain_locked() {
    let mut voucher = Voucher::new(AssetLockStatus::RecoveredFromChain).await;
    voucher
        .platform_proves(StoredAssetLockInfo::NotPresent)
        .await;
    voucher.change_row(|row| row.proof = None).await;
    voucher.see_funding_in(chain_locked_at(42)).await;

    let link = voucher.link().await.unwrap();

    voucher
        .assert_hands_over(&parse_invitation_uri(&link.uri).unwrap())
        .await;
}

#[tokio::test]
async fn should_make_no_link_from_a_lock_that_is_no_voucher_or_not_tracked() {
    let voucher = Voucher::new(AssetLockStatus::ChainLocked).await;
    voucher
        .change_row(|row| row.funding_type = AssetLockFundingType::IdentityRegistration)
        .await;
    let unknown = OutPoint::new(voucher.out_point.txid, 7);

    let wrong_type = voucher.link().await.unwrap_err();
    let untracked = voucher
        .wallet
        .identity()
        .invitation_link(&unknown, &keys())
        .await
        .unwrap_err();

    assert_matches!(
        wrong_type,
        PlatformWalletError::AssetLockFundingMismatch {
            expected_funding_type: AssetLockFundingType::IdentityInvitation,
            actual_funding_type: AssetLockFundingType::IdentityRegistration,
            ..
        }
    );
    assert_matches!(
        &untracked,
        PlatformWalletError::AssetLockNotTracked(refused) if *refused == unknown
    );
    assert!(
        untracked.to_string().contains("already used"),
        "a store drops used locks, so the text covers both: {untracked}"
    );
}

/// The wallet's addresses do not hold the voucher's: no key can be named, and none is exported.
#[tokio::test]
async fn should_make_no_link_when_the_way_to_the_voucher_key_is_not_known() {
    let voucher = Voucher::new(AssetLockStatus::ChainLocked).await;
    voucher
        .change_row(|row| {
            let Some(TransactionPayload::AssetLockPayloadType(payload)) =
                row.transaction.special_transaction_payload.as_mut()
            else {
                panic!("the voucher is funded by an asset lock");
            };
            payload.credit_outputs[0].script_pubkey =
                dashcore::ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([9; 20]));
        })
        .await;

    let error = voucher.link().await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(message)
            if message.contains("not found in funding account")
    );
}

#[tokio::test]
async fn should_not_show_the_voucher_key_in_a_debug_line() {
    let voucher = Voucher::new(AssetLockStatus::ChainLocked).await;

    let link = voucher.link().await.unwrap();

    assert_eq!(
        format!("{link:?}"),
        r#"InvitationLink { uri: "<redacted>", state_checked: false }"#
    );
}
