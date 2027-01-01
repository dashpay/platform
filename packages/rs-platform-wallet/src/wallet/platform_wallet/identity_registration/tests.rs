//! The registration of an identity paid by an asset lock, as a host asks for it, against a mock SDK.
//! What tells the outcome of a recorded registration has its own tests
//! ([`super::super::identity_asset_lock`]).

use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use dash_sdk::dapi_client::transport::BoxFuture;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dashcore::{InstantLock, Transaction};
use dpp::address_funds::AddressWitness;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::consensus::basic::identity::{
    IdentityAssetLockTransactionOutPointNotEnoughBalanceError,
    InvalidAssetLockProofCoreChainHeightError, InvalidInstantAssetLockProofSignatureError,
};
use dpp::consensus::state::identity::duplicated_identity_public_key_state_error::DuplicatedIdentityPublicKeyStateError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::identity::PartialIdentity;
use dpp::platform_value::Bytes32;
use dpp::serialization::Signable;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_double;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::TransactionType;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::time::timeout;

use super::*;
use crate::broadcast_outcome::BroadcastDelivery;
use crate::error::PaymentDelivery;
use crate::outbox::kind::{
    AssetLockIdentityTopUp, Attribution, DurablyApplied, IdentityCreateOrigin, Probe,
    TopUpLockOrigin,
};
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{
    CannotLandReason, DispatchState, LandedBy, NewOperation, OperationId, PendingOperation,
};
use crate::outbox::row::{host_outbox_store, MemoryRows};
use crate::seed_for_mnemonic;
use crate::test_support::outbox::{
    hold_broadcasts_of, refuse_broadcasts_of, still_possible, ScriptedReads,
};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::MismatchedStoredKeys;
use crate::test_support::{fund_test_platform_wallet, WalletSigner, TEST_PLATFORM_WALLET_MNEMONIC};
use crate::wallet::asset_lock::funded_lock_tests::{
    assert_holds, relaying_to, resume, test_wallet_seed, track_lock_of, CountingSpvChannel,
};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::unfinished::identity_id_of;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::{new_identity_keys, WaitedResult};
use crate::write_evidence::test_waits::full_wait;
use crate::{OperationRowStore, PlatformWalletManager};

const SLOT: u32 = 3;
const LOCK_DUFFS: u64 = 10_000_000;
/// The Core height of the ChainLock proof of every tracked lock.
const PROOF_HEIGHT: u32 = 42;
/// The height of the block the registration executed in.
const EXECUTED_AT: u64 = 100;

type Keys = BTreeMap<KeyID, IdentityPublicKey>;

fn new_keys(seed: &[u8; 64], slot: u32) -> Keys {
    let latest = PlatformVersion::latest().protocol_version;
    new_identity_keys(seed, Network::Testnet, slot, latest)
        .unwrap()
        .keys
        .into_iter()
        .map(|key| (key.key.id(), key.key))
        .collect()
}

/// The keys the wallet derives for a new identity at `slot`.
fn keys_at(slot: u32) -> Keys {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    new_keys(&seed, slot)
}

/// A host signer that holds every key, and during whose first signature `meanwhile` runs to its
/// end.
struct SigningWhile {
    signer: MismatchedStoredKeys,
    meanwhile: Mutex<Option<BoxFuture<'static, ()>>>,
}

impl SigningWhile {
    fn new(meanwhile: impl Future<Output = ()> + Send + 'static) -> Self {
        Self {
            signer: MismatchedStoredKeys::holding_every_key(),
            meanwhile: Mutex::new(Some(Box::pin(meanwhile))),
        }
    }
}

impl std::fmt::Debug for SigningWhile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.signer.fmt(f)
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SigningWhile {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let meanwhile = self.meanwhile.lock().unwrap().take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
        self.signer.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A host signer that holds every key, and whose user approves for as long as the condition holds.
struct ApprovingWhile<F: Fn() -> bool>(F);

impl<F: Fn() -> bool> std::fmt::Debug for ApprovingWhile<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApprovingWhile")
    }
}

#[async_trait::async_trait]
impl<F: Fn() -> bool + Send + Sync> Signer<IdentityPublicKey> for ApprovingWhile<F> {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if !(self.0)() {
            return Err(ProtocolError::Generic("User not authenticated".to_string()));
        }
        MismatchedStoredKeys::holding_every_key()
            .sign(key, data)
            .await
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// What the mock SDK's Platform proves.
#[derive(Clone)]
struct Platform(dash_sdk::Sdk);

impl Platform {
    /// The lock at `out_point` is proved in `state` from here on, and every answer comes from the
    /// block [`EXECUTED_AT`]: the SDK takes none from an older one after that.
    async fn proves_lock(&self, out_point: OutPoint, state: StoredAssetLockInfo) {
        let mut sdk = self.0.clone();
        let mut mock = sdk.mock();
        mock.remove_fetch_expectation::<StoredAssetLockInfo, _>(out_point)
            .await;
        mock.expect_fetch(out_point, Some(state)).await.unwrap();
        mock.set_response_height(EXECUTED_AT);
    }

    /// The lock at `out_point` registered an identity with `keys`.
    async fn executes_registration(&self, out_point: OutPoint, keys: Keys) {
        self.proves_lock(out_point, StoredAssetLockInfo::FullyConsumed)
            .await;
        let identity = fixtures::identity(identity_id_of(&out_point), keys);
        let mut sdk = self.0.clone();
        let mut mock = sdk.mock();
        mock.expect_fetch(identity.id(), Some(identity))
            .await
            .unwrap();
    }

    /// Reads of the lock at `out_point` fail from here on.
    async fn stops_proving_lock(&self, out_point: OutPoint) {
        self.0
            .clone()
            .mock()
            .remove_fetch_expectation::<StoredAssetLockInfo, _>(out_point)
            .await;
    }

    /// No identity is registered from the lock at `out_point`.
    async fn proves_no_identity_of(&self, out_point: OutPoint) {
        self.0
            .clone()
            .mock()
            .expect_fetch(identity_id_of(&out_point), None::<Identity>)
            .await
            .unwrap();
    }

    /// No identity has a key of `slot`.
    async fn has_no_key_of(&self, slot: u32) {
        fixtures::answer_for_the_keys(&self.0, &keys_at(slot), None).await;
    }

    /// `registered` is an identity on Platform. The lookup by a key of `slot` finds it as Platform's
    /// does: only by a key of a type that belongs to one identity alone.
    async fn has(&self, registered: &Identity, slot: u32) {
        for (id, key) in keys_at(slot) {
            let hash = key.public_key_hash().unwrap();
            let found = registered.public_keys().values().any(|held| {
                held.key_type().is_unique_key_type() && held.public_key_hash().unwrap() == hash
            });
            let holder = found.then(|| registered.clone());
            fixtures::answer_for_the_keys(&self.0, &BTreeMap::from([(id, key)]), holder).await;
        }
    }

    /// Reads of the identity with `key` fail from here on.
    async fn stops_answering_for(&self, key: &IdentityPublicKey) {
        let hash = key.public_key_hash().unwrap();
        self.0
            .clone()
            .mock()
            .remove_fetch_expectation::<Identity, _>(PublicKeyHash(hash))
            .await;
    }

    fn knows_core_up_to(&self, height: u32) {
        self.0
            .clone()
            .mock()
            .set_response_core_chain_locked_height(height);
    }
}

/// A funded wallet with a proved registration lock for [`SLOT`], and the host's side of a
/// registration resumed from it. Platform answers no broadcast and no result wait: what is sent
/// may have been delivered.
struct Fixture {
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    rows: Arc<MemoryRows>,
    platform: Platform,
    core_signer: WalletSigner,
    out_point: OutPoint,
    keys: Keys,
}

impl Fixture {
    async fn new() -> Self {
        Self::over(Arc::new(MemoryRows::default())).await
    }

    /// A wallet whose host already holds `rows`, as after a restart. The wallet and its lock are
    /// the same every time.
    async fn over(rows: Arc<MemoryRows>) -> Self {
        Self::with_manager(rows).await.0
    }

    /// [`Self::over`], with the manager of the wallet, which settles pending operations by itself
    /// for as long as it is kept.
    async fn with_manager(
        rows: Arc<MemoryRows>,
    ) -> (Self, Arc<PlatformWalletManager<RecordingPersister>>) {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        fixtures::network_at_the_latest_protocol_version(&sdk).await;
        let persister = Arc::new(
            RecordingPersister::new().attesting(PersistenceCapabilities::ATOMIC_CHANGESETS),
        );
        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .seed(*seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap())
            .persisting_to(Arc::clone(&persister))
            .pending_operations(host_outbox_store(
                Arc::clone(&rows) as Arc<dyn OperationRowStore>
            ))
            .build()
            .await;
        let core_signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet.wallet_id(), 50_000_000)
                .await;
        let out_point = lock_for(
            &wallet,
            &core_signer,
            AssetLockFundingType::IdentityRegistration,
            SLOT,
        )
        .await;
        let fixture = Self {
            wallet,
            persister,
            rows,
            platform: Platform(sdk),
            core_signer,
            out_point,
            keys: keys_at(SLOT),
        };
        for slot in [SLOT, SLOT + 1] {
            fixture.platform.has_no_key_of(slot).await;
        }
        (fixture, manager)
    }

    /// A wallet whose one lock is an invitation's, so that no slot is taken.
    async fn with_an_invitation() -> Self {
        let mut fixture = Self::new().await;
        {
            let mut info = fixture.wallet.core().write_info().await.unwrap();
            info.tracked_asset_locks.remove(&fixture.out_point);
        }
        fixture.out_point = fixture
            .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
            .await;
        fixture
    }

    /// Give the wallet coins besides the ones its lock spent.
    async fn fund(&self) {
        fund_test_platform_wallet(
            self.wallet.wallet_manager(),
            &self.wallet.wallet_id(),
            40_000_000,
        )
        .await;
    }

    /// Track another proved lock, for the identity slot `slot`, paid from coins of its own.
    async fn track_another_lock(&self, funding_type: AssetLockFundingType, slot: u32) -> OutPoint {
        self.fund().await;
        lock_for(&self.wallet, &self.core_signer, funding_type, slot).await
    }

    /// A signer during whose first signature Platform executes the registration of `keys` paid by
    /// the fixture's lock, as if the bytes signed had been sent at once.
    fn signing_while_platform_registers(&self, keys: Keys) -> SigningWhile {
        let (platform, out_point) = (self.platform.clone(), self.out_point);
        SigningWhile::new(async move { platform.executes_registration(out_point, keys).await })
    }

    async fn register_from<S: Signer<IdentityPublicKey> + Send + Sync>(
        &self,
        source: &impl OutcomeSource,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<RegisteredAtSlot>> {
        self.wallet
            .register_identity_with_funding_from(
                source,
                resume(self.out_point),
                SLOT,
                self.keys.clone(),
                signer,
                &self.core_signer,
                test_wallet_seed(),
                settings,
            )
            .await
    }

    async fn register<S: Signer<IdentityPublicKey> + Send + Sync>(
        &self,
        signer: &S,
    ) -> WalletResult<Written<RegisteredAtSlot>> {
        self.register_from(&ScriptedReads::left_to_the_handler(), signer, None)
            .await
    }

    /// The fixture's lock, an invitation's, as a payment that takes the voucher back.
    fn taken_back(&self) -> AssetLockFunding {
        AssetLockFunding::FromExistingAssetLock {
            out_point: self.out_point,
            consume_invitation_voucher: true,
        }
    }

    /// Take the invitation of the fixture's lock back into a new identity at `slot`.
    async fn reclaim_at(&self, slot: u32) -> WalletResult<Written<RegisteredAtSlot>> {
        self.wallet
            .register_identity_with_funding_from(
                &ScriptedReads::left_to_the_handler(),
                self.taken_back(),
                slot,
                keys_at(slot),
                &MismatchedStoredKeys::holding_every_key(),
                &self.core_signer,
                test_wallet_seed(),
                None,
            )
            .await
    }

    /// Register at `slot` from a new lock.
    async fn register_from_a_new_lock_at(
        &self,
        slot: u32,
    ) -> WalletResult<Written<RegisteredAtSlot>> {
        self.wallet
            .register_identity_with_funding_from(
                &ScriptedReads::left_to_the_handler(),
                a_new_lock(),
                slot,
                keys_at(slot),
                &MismatchedStoredKeys::holding_every_key(),
                &self.core_signer,
                test_wallet_seed(),
                None,
            )
            .await
    }

    /// Platform does not know the Core height of the lock's proof yet, so a registration from the
    /// lock waits before it is recorded.
    async fn keep_platform_behind_the_proof(&self) {
        self.platform
            .proves_lock(self.out_point, StoredAssetLockInfo::NotPresent)
            .await;
        self.platform.knows_core_up_to(PROOF_HEIGHT - 1);
    }

    async fn tracked_locks(&self) -> usize {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks.len()
    }

    /// Register and return the record of a registration that was sent, with no proof of its
    /// outcome.
    async fn sent(&self) -> PendingOperation {
        let error = self
            .register(&MismatchedStoredKeys::holding_every_key())
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_matches!(&error, PlatformWalletError::Sdk(error)
            if error.is_state_transition_result_unconfirmed(), "{error:?}");
        self.wallet.pending_operation()
    }

    /// One look of the resume loop at the wallet's open operations.
    async fn look(&self) {
        self.wallet
            .settle_due_operations_from(
                &ScriptedReads::left_to_the_handler(),
                &ResumePolicy::DEFAULT,
                &ResumeSchedule::looking_at_once(),
                now(),
            )
            .await
            .expect("listed");
    }

    /// A node refuses every attempt this wallet sends with what `refusal` makes of it, as it
    /// arrives. One it makes nothing of is answered by nobody.
    fn refuse_what_is_sent(
        &self,
        refusal: impl Fn(&PendingOperation) -> Option<ConsensusError> + Send + Sync + 'static,
    ) {
        let store = Arc::clone(self.wallet.outbox().store());
        let sdk = self.platform.0.clone();
        let wallet_id = self.wallet.wallet_id();
        self.wallet.outbox().on_stage(move |stage| {
            if stage != Stage::BytesStored {
                return;
            }
            let sent = store
                .summaries(wallet_id)
                .unwrap()
                .into_iter()
                .find(|summary| summary.open)
                .unwrap();
            let record = store.get(sent.id).unwrap().unwrap();
            if let Some(refusal) = refusal(&record) {
                refuse_broadcasts_of(&mut sdk.clone(), &record, &refusal);
            }
        });
    }

    /// The wallet sees the transaction of its lock in a chain-locked block `after` from now.
    async fn chain_lock_after(&self, after: Duration, transaction: Transaction) {
        tokio::time::sleep(after).await;
        let mut info = self.wallet.core().write_info().await.unwrap();
        chain_lock(&mut info, transaction);
    }

    /// The registration `id` was sent as often as the wallet sends one by itself.
    fn stall(&self, id: OperationId) {
        let store = self.wallet.outbox().store();
        while !ResumePolicy::DEFAULT.is_stalled(store.get(id).unwrap().unwrap().rebroadcasts) {
            store.note_rebroadcast(id, now()).unwrap();
        }
    }

    /// The lock has an InstantSend proof, and its transaction, which is returned, is in no block
    /// yet.
    async fn instant_send_lock(&self) -> Transaction {
        let mut info = self.wallet.core().write_info().await.unwrap();
        let lock = info.tracked_asset_locks.get_mut(&self.out_point).unwrap();
        lock.status = AssetLockStatus::InstantSendLocked;
        lock.proof = Some(AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock {
                inputs: InstantLock::lock_inputs(&lock.transaction),
                txid: self.out_point.txid,
                ..Default::default()
            },
            lock.transaction.clone(),
            self.out_point.vout,
        )));
        lock.transaction.clone()
    }

    async fn lock_status(&self) -> AssetLockStatus {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks[&self.out_point].status.clone()
    }

    async fn identity_at_the_slot(&self) -> Option<Identifier> {
        let info = self.wallet.core().read_info().await.unwrap();
        info.identity_manager
            .identity_id_at_index(&self.wallet.wallet_id(), SLOT)
    }

    fn identity_id(&self) -> Identifier {
        identity_id_of(&self.out_point)
    }

    /// Every registration the host holds a row of, open or closed, oldest first.
    fn recorded(&self) -> Vec<PendingOperation> {
        self.wallet
            .outbox()
            .summaries(self.wallet.wallet_id())
            .unwrap()
            .iter()
            .map(|summary| self.wallet.stored_operation(summary.id))
            .collect()
    }
}

/// Track a proved lock of `wallet` for the identity slot `slot`.
async fn lock_for(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
    slot: u32,
) -> OutPoint {
    track_lock_of(
        wallet,
        signer,
        funding_type,
        slot,
        LOCK_DUFFS,
        AssetLockStatus::ChainLocked,
    )
    .await
    .0
}

/// A payment that builds a lock from the wallet's coins.
fn a_new_lock() -> AssetLockFunding {
    AssetLockFunding::FromWalletBalance {
        amount_duffs: LOCK_DUFFS,
        account_index: 0,
        max_fee_duffs: None,
    }
}

/// Record, as sent, the registration of an identity with an invitation of `wallet` taken back.
fn record_a_reclaim_as_sent(wallet: &PlatformWallet) -> OperationId {
    let out_point = OutPoint::new(Txid::from([9; 32]), 0);
    let create = AssetLockIdentityCreate {
        out_point,
        identity_index: 0,
        origin: IdentityCreateOrigin::InvitationReclaim,
        seed_verified: BTreeSet::new(),
    };
    wallet.outbox().dispatched_for_test(
        wallet.wallet_id(),
        OperationKind::IdentityCreateFromAssetLock(create),
        identity_create_intent_key(),
        vec![Gate::AssetLockOutPoint(out_point)],
        fixtures::registration_bytes(out_point, PROOF_HEIGHT),
    )
}

/// Changes the stored row of an operation.
type Spoil = fn(&MemoryRows, [u8; 16]);

/// The refusal of a registration while another one of the wallet has no record yet.
fn assert_being_prepared(error: &PlatformWalletError) {
    assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidParameter(reason)
        if reason.contains("is being prepared"), "{error:?}");
}

/// What leaves an open row this build cannot read, which still says which operation it is.
const SPOILED: [(&str, Spoil); 4] = [
    ("a damaged attempt", MemoryRows::damage_attempt),
    ("an unknown gate", MemoryRows::set_unknown_gate_kind),
    ("an unknown kind", MemoryRows::make_unreadable),
    ("an unknown layout", MemoryRows::set_unknown_version),
];

/// The wallet of `info` sees `transaction` in a chain-locked block from here on.
fn chain_lock(info: &mut PlatformWalletInfo, transaction: Transaction) {
    let txid = transaction.txid();
    let record = TransactionRecord::new(
        transaction,
        fixtures::BIP44,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            120,
            dashcore::BlockHash::all_zeros(),
            0,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        vec![],
        vec![],
        0,
    );
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .transactions_mut()
        .insert(txid, record);
}

fn signed(record: &PendingOperation) -> StateTransition {
    let attempt = record.attempts.last().expect("an attempt");
    attempt.transition().expect("a transition")
}

/// The tag Platform keeps of `transition` in a lock that was charged for it.
fn usage_tag(transition: &StateTransition) -> Bytes32 {
    Bytes32::new(hash_double(transition.signable_bytes().unwrap()))
}

/// A lock that was charged for failed transitions with `tags` and holds the rest of its value.
fn charged_for(tags: Vec<Bytes32>) -> StoredAssetLockInfo {
    let credits = LOCK_DUFFS * 1_000;
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(
            credits,
            Vec::new(),
            credits / 2,
            tags,
            PlatformVersion::latest(),
        )
        .unwrap(),
    )
}

/// The evidence of a registration whose own wait established nothing, for `reason`.
fn no_wait(reason: AbsentWait) -> WriteEvidence {
    WriteEvidence::absent(WriteStep::IdentityCreate, reason)
}

/// The kind of proof and the user fee increase of every attempt of `record`, in order.
fn attempts_of(record: &PendingOperation) -> Vec<(bool, UserFeeIncrease)> {
    record
        .attempts
        .iter()
        .map(|attempt| {
            let signed = attempt.transition().expect("a transition");
            (
                matches!(
                    signed.optional_asset_lock_proof(),
                    Some(AssetLockProof::Chain(_))
                ),
                signed.user_fee_increase(),
            )
        })
        .collect()
}

fn is_chain_locked(record: &PendingOperation) -> bool {
    attempts_of(record).last().expect("an attempt").0
}

/// A node that is behind Core refuses the ChainLock proof of every tracked lock.
fn core_height_refusal() -> ConsensusError {
    InvalidAssetLockProofCoreChainHeightError::new(PROOF_HEIGHT, PROOF_HEIGHT - 1).into()
}

fn old_instant_send_proof_refusal() -> ConsensusError {
    InvalidInstantAssetLockProofSignatureError::new().into()
}

/// A node refuses the InstantSend proof of every attempt that has one.
fn refuse_instant_send_proofs(record: &PendingOperation) -> Option<ConsensusError> {
    (!is_chain_locked(record)).then(old_instant_send_proof_refusal)
}

fn duplicate_key_refusal() -> ConsensusError {
    ConsensusError::StateError(StateError::DuplicatedIdentityPublicKeyStateError(
        DuplicatedIdentityPublicKeyStateError::new(vec![0]),
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_identity_once_it_is_proved_and_store_it_with_its_used_lock() {
    let fixture = Fixture::new().await;
    fixture.persister.clear_stored();
    let signer = fixture.signing_while_platform_registers(fixture.keys.clone());

    let registered = fixture.register(&signer).await.unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert_eq!(registered.value.identity_index, SLOT);
    // The mock answers no result wait, and no block is found to hold the registration: the
    // read that proved it is of its effect, the identity at the lock's id with a signed key.
    assert_eq!(
        registered.evidence,
        no_wait(AbsentWait::EffectProvedByLaterRead)
    );
    assert_eq!(
        fixture.identity_at_the_slot().await,
        Some(fixture.identity_id())
    );
    assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
    let [record] = &fixture.recorded()[..] else {
        panic!("one registration: {:?}", fixture.recorded());
    };
    assert_matches!(
        record.state,
        OperationState::Landed {
            height: EXECUTED_AT,
            ..
        }
    );
    assert!(!record.is_open());
    assert_eq!(record.attempts.len(), 1);
    // The identity, its keys and the used lock came in one changeset.
    let stored = fixture.persister.committed(&fixture.wallet.wallet_id());
    let with_identity: Vec<_> = stored
        .iter()
        .filter(|changes| changes.identities.is_some())
        .collect();
    let [changes] = with_identity[..] else {
        panic!("the identity is stored once: {with_identity:?}");
    };
    assert_eq!(
        changes.asset_locks.as_ref().unwrap().asset_locks[&fixture.out_point].status,
        AssetLockStatus::Consumed
    );
    assert!(changes
        .identity_keys
        .as_ref()
        .unwrap()
        .upserts
        .values()
        .all(|key| key.derivation_indices.is_some()));
}

/// The node's answer to the result wait is not enough: without a proof the call says the outcome
/// is not known, and the wallet finds it on its own later.
#[tokio::test(flavor = "multi_thread")]
async fn should_take_in_the_identity_of_an_unconfirmed_registration_with_no_new_request() {
    let fixture = Fixture::new().await;

    let record = fixture.sent().await;

    assert_eq!(record.intent_key, identity_create_intent_key());
    assert_eq!(record.gates, [Gate::AssetLockOutPoint(fixture.out_point)]);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
    assert_eq!(fixture.identity_at_the_slot().await, None);

    fixture
        .platform
        .executes_registration(fixture.out_point, fixture.keys.clone())
        .await;
    fixture.look().await;

    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(
        fixture.identity_at_the_slot().await,
        Some(fixture.identity_id())
    );
    assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);

    // The host that saw an unconfirmed result resumes the lock: it gets the identity, and signs
    // nothing.
    let signer = MismatchedStoredKeys::holding_every_key();
    let registered = fixture.register(&signer).await.unwrap();
    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert_eq!(registered.value.identity_index, SLOT);
    assert_eq!(
        registered.evidence,
        no_wait(AbsentWait::EarlierResultAdopted)
    );
    assert!(signer.asked().is_empty());
    assert_eq!(fixture.recorded().len(), 1);
}

/// The outcome is known by the time the lock is resumed, and nothing looked in between: the resume
/// itself settles the earlier registration.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_identity_of_an_open_registration_when_its_lock_is_resumed() {
    let fixture = Fixture::new().await;
    let sent = fixture.sent().await;
    fixture
        .platform
        .executes_registration(fixture.out_point, fixture.keys.clone())
        .await;

    let signer = MismatchedStoredKeys::holding_every_key();
    let registered = fixture.register(&signer).await.unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert_eq!(
        registered.evidence,
        no_wait(AbsentWait::EarlierResultAdopted)
    );
    assert!(signer.asked().is_empty());
    assert!(!fixture.wallet.stored_operation(sent.id).is_open());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_resume_while_the_registration_it_would_repeat_may_still_execute() {
    let fixture = Fixture::new().await;
    let sent = fixture.sent().await;

    let signer = MismatchedStoredKeys::holding_every_key();
    let error = fixture
        .register_from(
            &ScriptedReads::answering(still_possible()).of(&sent),
            &signer,
            None,
        )
        .await
        .unwrap_err();

    assert_matches!(error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == sent.id.to_string());
    assert_holds(&error, fixture.out_point);
    assert!(signer.asked().is_empty());
    let kept = fixture.wallet.pending_operation();
    assert_eq!((kept.id, kept.attempts.len()), (sent.id, 1));
}

/// Another registration, paid by another lock, holds the wallet's one place for a registration,
/// and turns out to have executed: the host is told once, and the lock it paid for stays.
#[tokio::test(flavor = "multi_thread")]
async fn should_tell_once_that_a_registration_from_another_lock_executed() {
    let fixture = Fixture::new().await;
    fixture.sent().await;
    let earlier = fixture.out_point;
    fixture
        .platform
        .executes_registration(earlier, fixture.keys.clone())
        .await;
    let other_lock = fixture
        .track_another_lock(AssetLockFundingType::IdentityRegistration, SLOT + 1)
        .await;
    assert_ne!(other_lock, earlier);
    let register_the_other = async |signer: &MismatchedStoredKeys| {
        fixture
            .wallet
            .register_identity_with_funding_from(
                &ScriptedReads::left_to_the_handler(),
                resume(other_lock),
                SLOT + 1,
                keys_at(SLOT + 1),
                signer,
                &fixture.core_signer,
                test_wallet_seed(),
                None,
            )
            .await
            .unwrap_err()
    };

    let signer = MismatchedStoredKeys::holding_every_key();
    let told = register_the_other(&signer).await;

    assert_matches!(
        told.dispatched_source(),
        PlatformWalletError::EarlierOperationExecuted { .. }
    );
    assert_holds(&told, other_lock);
    assert!(signer.asked().is_empty());
    assert_eq!(
        fixture.identity_at_the_slot().await,
        Some(identity_id_of(&earlier))
    );

    let sent = register_the_other(&signer).await;

    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!signer.asked().is_empty());
    assert_eq!(
        fixture.wallet.pending_operation().gates,
        [Gate::AssetLockOutPoint(other_lock)]
    );
}

/// The caller asked while the earlier registration was open, so the call is told of it, although
/// that one is closed before the call gets to read the wallet.
#[tokio::test(flavor = "multi_thread")]
async fn should_tell_of_a_registration_that_was_open_when_the_call_began() {
    let mut fixture = Fixture::new().await;
    let earlier = fixture.sent().await;
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityRegistration, SLOT + 1)
        .await;
    let signer = MismatchedStoredKeys::holding_every_key();
    let source = ScriptedReads::left_to_the_handler();
    let mut call = pin!(fixture.wallet.register_identity_with_funding_from(
        &source,
        resume(fixture.out_point),
        SLOT + 1,
        keys_at(SLOT + 1),
        &signer,
        &fixture.core_signer,
        test_wallet_seed(),
        None,
    ));

    let storing_the_outcome = fixture.wallet.core().write_info().await.unwrap();
    timeout(Duration::from_millis(50), call.as_mut())
        .await
        .expect_err("waits for the wallet");
    let landed = OperationState::Landed {
        height: EXECUTED_AT,
        by: LandedBy::Handler,
    };
    fixture
        .wallet
        .outbox()
        .close_applied(earlier.id, landed, DurablyApplied::nothing_to_store())
        .unwrap();
    drop(storing_the_outcome);
    let told = call.await.unwrap_err();

    assert_matches!(
        told.dispatched_source(),
        PlatformWalletError::EarlierOperationExecuted { .. }
    );
    assert_holds(&told, fixture.out_point);
    assert!(signer.asked().is_empty());
}

/// The same for a call that would pay with a new lock: the one that executed has settled its own,
/// so nothing but its record stops a second payment.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_no_lock_when_a_registration_executed_while_the_call_waited() {
    let fixture = Fixture::new().await;
    let earlier = fixture.sent().await;
    fixture.fund().await;
    let wallet = relaying_to(&fixture.wallet, &Arc::new(CountingSpvChannel::accepting()));
    let locks = fixture.tracked_locks().await;
    let signer = MismatchedStoredKeys::holding_every_key();
    let source = ScriptedReads::left_to_the_handler();
    let mut call = pin!(wallet.register_identity_with_funding_from(
        &source,
        a_new_lock(),
        SLOT + 1,
        keys_at(SLOT + 1),
        &signer,
        &fixture.core_signer,
        test_wallet_seed(),
        None,
    ));

    let mut storing_the_outcome = fixture.wallet.core().write_info().await.unwrap();
    timeout(Duration::from_millis(50), call.as_mut())
        .await
        .expect_err("waits for the wallet");
    storing_the_outcome
        .tracked_asset_locks
        .get_mut(&fixture.out_point)
        .unwrap()
        .status = AssetLockStatus::Consumed;
    let landed = OperationState::Landed {
        height: EXECUTED_AT,
        by: LandedBy::Handler,
    };
    fixture
        .wallet
        .outbox()
        .close_applied(earlier.id, landed, DurablyApplied::nothing_to_store())
        .unwrap();
    drop(storing_the_outcome);
    let told = timeout(Duration::from_secs(10), call)
        .await
        .expect("no lock is left waiting for its proof")
        .unwrap_err();

    assert_eq!(told.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        told.dispatched_source(),
        PlatformWalletError::EarlierOperationExecuted { .. }
    );
    assert!(signer.asked().is_empty());
    assert_eq!(fixture.tracked_locks().await, locks);
}

/// A registration recorded while this one waited for its lock's proof: nothing is signed, and the
/// lock stays for a resume.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_the_lock_to_resume_when_another_registration_was_recorded_meanwhile() {
    let fixture = Fixture::new().await;
    let other_lock = OutPoint::new(Txid::from([9; 32]), 0);
    let store = Arc::clone(fixture.wallet.outbox().store());
    let wallet_id = fixture.wallet.wallet_id();
    fixture.wallet.outbox().on_stage(move |stage| {
        assert_eq!(
            stage,
            Stage::LockProved,
            "nothing of this registration is recorded"
        );
        store
            .insert(NewOperation {
                wallet_id,
                kind: OperationKind::IdentityCreateFromAssetLock(AssetLockIdentityCreate {
                    out_point: other_lock,
                    identity_index: 0,
                    origin: IdentityCreateOrigin::Registration,
                    seed_verified: BTreeSet::new(),
                }),
                intent_key: identity_create_intent_key(),
                gates: vec![Gate::AssetLockOutPoint(other_lock)],
                created_at: now(),
            })
            .unwrap();
    });

    let signer = MismatchedStoredKeys::holding_every_key();
    let error = fixture.register(&signer).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_holds(&error, fixture.out_point);
    assert!(signer.asked().is_empty());
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_keep_no_record_when_the_user_declines_to_sign() {
    let fixture = Fixture::new().await;

    let signer = MismatchedStoredKeys::new(&[0]);
    let error = fixture.register(&signer).await.unwrap_err();

    assert_holds(&error, fixture.out_point);
    assert_eq!(signer.asked(), [0]);
    assert!(fixture.recorded().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_while_its_user_signs() {
    let fixture = Fixture::new().await;
    let wallet = Arc::clone(&fixture.wallet);
    let signer = SigningWhile::new(async move {
        let mut wallets = wallet.wallet_manager().write().await;
        wallets.info_mut(&wallet.wallet_id()).generation = Arc::new(WalletGeneration::new());
    });

    let error = fixture.register(&signer).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::WalletRemovedBeforeSend(_)
    );
    assert!(!signer.signer.asked().is_empty());
    assert!(fixture.recorded().is_empty());
}

/// The record goes with the wallet, so nothing looks for the outcome any more. Whether the
/// registration executed is still not known, and that is what the call says.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_a_registration_may_have_gone_through_when_its_wallet_is_deleted_meanwhile() {
    let (fixture, manager) = Fixture::with_manager(Arc::default()).await;
    let wallet_id = fixture.wallet.wallet_id();
    let outbox = Arc::clone(fixture.wallet.outbox());
    let deleting = Arc::clone(&manager);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage != Stage::Dispatched {
            return;
        }
        let sent = outbox.summaries(wallet_id).unwrap()[0].id;
        // The outcome is looked for only once the wallet is gone.
        let looking = outbox.resolving_lock(sent).try_lock_owned().unwrap();
        let manager = Arc::clone(&deleting);
        tokio::spawn(async move {
            manager.remove_wallet(&wallet_id).await.unwrap();
            drop(looking);
        });
    });

    let error = fixture
        .register(&MismatchedStoredKeys::holding_every_key())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_matches!(&error, PlatformWalletError::Sdk(error)
        if error.is_state_transition_result_unconfirmed(), "{error:?}");
    assert!(manager.get_wallet(&wallet_id).await.is_none());
    assert!(fixture.recorded().is_empty());
}

/// The wallet is deleted once its registration is proved executed, and before the identity is in
/// the wallet's state. The identity exists, so the call returns it.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_registered_identity_whose_wallet_is_deleted_before_it_is_stored() {
    let (fixture, manager) = Fixture::with_manager(Arc::default()).await;
    let wallet_id = fixture.wallet.wallet_id();
    let deleting = Arc::clone(&manager);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::OutcomeKnown {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(deleting.remove_wallet(&wallet_id))
            })
            .unwrap();
        }
    });
    let signer = fixture.signing_while_platform_registers(fixture.keys.clone());

    let registered = fixture.register(&signer).await.unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert_eq!(registered.value.identity_index, SLOT);
    assert!(manager.get_wallet(&wallet_id).await.is_none());
    assert!(fixture.recorded().is_empty());
}

/// A node's own word that it will not take the transition is no proof: the same bytes may be in
/// the pool of another node.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_registration_a_node_refused_recorded() {
    let fixture = Fixture::new().await;
    let (store, sdk) = (
        Arc::clone(fixture.wallet.outbox().store()),
        fixture.platform.0.clone(),
    );
    let wallet_id = fixture.wallet.wallet_id();
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::BytesStored {
            let id = store.summaries(wallet_id).unwrap()[0].id;
            let record = store.get(id).unwrap().unwrap();
            refuse_broadcasts_of(&mut sdk.clone(), &record, &duplicate_key_refusal());
        }
    });

    let error = fixture
        .register(&MismatchedStoredKeys::holding_every_key())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_matches!(&error, PlatformWalletError::Sdk(refusal)
        if carries_consensus_rejection(refusal), "{error:?}");
    let kept = fixture.wallet.pending_operation();
    assert_eq!(kept.state, OperationState::Dispatched);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

/// The registration failed in a block and its lock was charged. The next one is signed over a
/// higher fee increase: the same content again would be refused as a replay.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_paid_failure_and_resume_its_lock_with_a_higher_fee_increase() {
    let fixture = Fixture::new().await;
    let settings = Some(PutSettings {
        user_fee_increase: Some(4),
        ..Default::default()
    });

    let error = fixture
        .register_from(
            &ScriptedReads::in_block(40207, EXECUTED_AT),
            &MismatchedStoredKeys::holding_every_key(),
            settings,
        )
        .await
        .unwrap_err();

    assert_holds(&error, fixture.out_point);
    assert!(error.to_string().contains("error code 40207"), "{error}");
    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
    let failed = fixture.recorded().remove(0);
    assert_eq!(
        failed.state,
        OperationState::FailedPaid {
            height: EXECUTED_AT,
            code: 40207
        }
    );
    assert_eq!(signed(&failed).user_fee_increase(), 4);

    let again = fixture.sent().await;

    assert_ne!(again.id, failed.id);
    assert_eq!(signed(&again).user_fee_increase(), 5);
}

/// The lock was charged for a registration this installation knows nothing of: the tag Platform
/// keeps in the lock says which content is used up.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_sign_again_what_the_lock_was_already_charged_for_elsewhere() {
    let elsewhere = Fixture::new().await;
    let charged = usage_tag(&signed(&elsewhere.sent().await));

    let fixture = Fixture::new().await;
    assert_eq!(fixture.out_point, elsewhere.out_point);
    fixture
        .platform
        .proves_lock(fixture.out_point, charged_for(vec![charged]))
        .await;
    fixture.platform.knows_core_up_to(PROOF_HEIGHT);

    assert_eq!(signed(&fixture.sent().await).user_fee_increase(), 1);
}

#[tokio::test(start_paused = true)]
async fn should_wait_until_platform_knows_the_core_height_of_the_chain_lock_proof() {
    let fixture = Fixture::new().await;
    fixture
        .platform
        .proves_lock(fixture.out_point, StoredAssetLockInfo::NotPresent)
        .await;
    fixture.platform.knows_core_up_to(PROOF_HEIGHT - 1);

    let ((), record) = tokio::join!(
        async {
            tokio::time::sleep(CORE_HEIGHT_CHECK_INTERVAL * 2 + Duration::from_secs(1)).await;
            assert!(fixture.recorded().is_empty());
            fixture.platform.knows_core_up_to(PROOF_HEIGHT);
        },
        fixture.sent()
    );

    assert_eq!(record.state, OperationState::Dispatched);
}

#[tokio::test(start_paused = true)]
async fn should_hold_the_lock_when_platform_stays_behind_its_chain_lock_proof() {
    let fixture = Fixture::new().await;
    fixture
        .platform
        .proves_lock(fixture.out_point, StoredAssetLockInfo::NotPresent)
        .await;
    fixture.platform.knows_core_up_to(PROOF_HEIGHT - 1);
    let started = tokio::time::Instant::now();

    let signer = MismatchedStoredKeys::holding_every_key();
    let error = fixture.register(&signer).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockProofWait(_)
    );
    assert_holds(&error, fixture.out_point);
    assert!(signer.asked().is_empty());
    assert!(fixture.recorded().is_empty());
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(210)..Duration::from_secs(240)).contains(&waited),
        "{waited:?}"
    );
}

/// Only a proof shows that Platform is behind: a read that fails, or that the network does not
/// serve, stops no registration.
#[tokio::test(start_paused = true)]
async fn should_not_wait_for_a_platform_nothing_proves_to_be_behind() {
    let fixture = Fixture::new().await;
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: PROOF_HEIGHT,
        out_point: fixture.out_point,
    });
    let started = tokio::time::Instant::now();
    let mut waits_left = CORE_HEIGHT_CHECKS - 1;

    for read in [OutpointRead::NotServed, OutpointRead::Failed] {
        let shown = format!("{read:?}");
        let known = fixture
            .wallet
            .wait_for_platform_to_know(&proof, &fixture.out_point, read, &mut waits_left)
            .await
            .unwrap();
        assert_eq!(format!("{known:?}"), shown);
    }

    assert_eq!(started.elapsed(), Duration::ZERO);
}

/// A voucher the wallet took back is claimed by its invitee first: the identity exists, and it is
/// not this wallet's.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_report_the_invitees_identity_as_the_one_registered() {
    let fixture = Fixture::with_an_invitation().await;
    let signer = fixture.signing_while_platform_registers(new_keys(&[0x33; 64], SLOT));

    let error = fixture
        .wallet
        .register_identity_with_funding_from(
            &ScriptedReads::left_to_the_handler(),
            AssetLockFunding::FromExistingAssetLock {
                out_point: fixture.out_point,
                consume_invitation_voucher: true,
            },
            SLOT,
            fixture.keys.clone(),
            &signer,
            &fixture.core_signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();

    assert_matches!(error.dispatched_source(),
        PlatformWalletError::AssetLockAlreadyConsumed(used) if *used == fixture.out_point);
    assert_eq!(error.held_asset_lock(), None);
    assert_eq!(
        fixture.recorded().remove(0).state,
        OperationState::CannotLand {
            reason: CannotLandReason::EffectAbsent
        }
    );
    assert_eq!(fixture.identity_at_the_slot().await, None);
}

/// Another installation of the wallet resumed the same lock with keys of another slot. Its identity
/// is this wallet's, and nothing shows at which slot: a discovery scan finds that.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_name_a_slot_for_an_identity_another_installation_registered() {
    let fixture = Fixture::new().await;
    let signer = fixture.signing_while_platform_registers(keys_at(SLOT + 1));

    let sent = fixture.register(&signer).await.unwrap_err();
    let resumed = fixture
        .register(&MismatchedStoredKeys::holding_every_key())
        .await
        .unwrap_err();

    for error in [sent, resumed] {
        assert_matches!(error.dispatched_source(),
            PlatformWalletError::AssetLockAlreadyConsumed(used) if *used == fixture.out_point);
        assert_eq!(error.held_asset_lock(), None);
    }
    assert_eq!(fixture.recorded().len(), 1);
    assert_eq!(fixture.identity_at_the_slot().await, None);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
}

/// A damaged row, and one a later build signed, tell none of the keys. That says nothing of who
/// registered the identity: it is this wallet's, and never reported as another installation's.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_an_unreadable_record_for_a_registration_of_another_installation() {
    for spoil in [
        MemoryRows::damage_attempt,
        MemoryRows::set_unknown_protocol_version,
    ] {
        let fixture = Fixture::new().await;
        let signer = fixture.signing_while_platform_registers(fixture.keys.clone());
        fixture.register(&signer).await.unwrap();
        let [record] = &fixture.recorded()[..] else {
            panic!("one registration was sent");
        };
        spoil(&fixture.rows, record.id.0);
        let resume = || async {
            let signer = MismatchedStoredKeys::holding_every_key();
            let resumed = fixture.register(&signer).await;
            assert!(signer.asked().is_empty());
            resumed
        };

        let held = resume().await.unwrap();
        fixture
            .wallet
            .core()
            .write_info()
            .await
            .unwrap()
            .identity_manager
            .remove_for_apply(&fixture.identity_id());
        let not_held = resume().await.unwrap_err();

        assert_eq!(held.value.identity.id(), fixture.identity_id());
        assert_eq!(held.value.identity_index, SLOT);
        assert_matches!(not_held, PlatformWalletError::PendingOperationStore(_));
    }
}

/// The host provisions a slot for every try to take an invitation back, and each try but the first
/// registers nothing at its own.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_back_the_slot_of_every_repeated_reclaim() {
    let mut fixture = Fixture::new().await;
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
        .await;
    let identity = fixture.wallet.identity();
    let provision = || async { identity.reserve_next_identity_slot().await.unwrap().keep() };
    let first = provision().await;

    let unconfirmed = fixture.reclaim_at(first).await.unwrap_err();

    assert_eq!(unconfirmed.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(identity.held_identity_slots(), vec![first]);
    let next = provision().await;
    assert_ne!(next, first);
    let refused = fixture.reclaim_at(next).await.unwrap_err();
    assert_holds(&refused, fixture.out_point);
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(identity.held_identity_slots(), vec![first]);

    assert_eq!(provision().await, next);
    fixture
        .platform
        .executes_registration(fixture.out_point, keys_at(first))
        .await;
    let adopted = fixture.reclaim_at(next).await.unwrap();
    assert_eq!(adopted.value.identity_index, first);
    assert_eq!(adopted.evidence, no_wait(AbsentWait::EarlierResultAdopted));
    assert_eq!(identity.held_identity_slots(), vec![first]);
}

/// Both would register the same keys: Platform refuses the later one and charges its lock. A host
/// that provisions its slots is never given this one.
#[tokio::test(flavor = "multi_thread")]
async fn should_register_nothing_else_where_a_reclaim_given_up_on_may_still_register() {
    let mut fixture = Fixture::with_an_invitation().await;
    let give_up = |fixture: &Fixture| {
        let open = fixture.wallet.pending_operation();
        fixture
            .wallet
            .outbox()
            .abandon(fixture.wallet.wallet_id(), open.id)
            .unwrap();
    };
    let first = fixture.out_point;
    let sent = fixture.reclaim_at(SLOT).await.unwrap_err();
    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
    give_up(&fixture);

    // Another invitation taken back.
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
        .await;
    let refused = fixture.reclaim_at(SLOT).await.unwrap_err();
    assert_holds(&refused, fixture.out_point);
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::InvalidParameter(_)
    );

    // A new lock.
    let locks = fixture.tracked_locks().await;
    let refused = fixture.register_from_a_new_lock_at(SLOT).await.unwrap_err();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(refused, PlatformWalletError::InvalidParameter(_));
    assert_eq!(fixture.tracked_locks().await, locks);
    assert_eq!(fixture.recorded().len(), 1);

    // The same invitation again, the other one at a free slot, and a registration lock, which
    // registers at its own slot or nowhere.
    let other = std::mem::replace(&mut fixture.out_point, first);
    let again = fixture.reclaim_at(SLOT).await.unwrap_err();
    assert_eq!(again.payment_delivery(), PaymentDelivery::MaybeSent);
    give_up(&fixture);
    fixture.out_point = other;
    let elsewhere = fixture.reclaim_at(SLOT + 1).await.unwrap_err();
    assert_eq!(elsewhere.payment_delivery(), PaymentDelivery::MaybeSent);
    give_up(&fixture);
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityRegistration, SLOT)
        .await;
    fixture.sent().await;
}

/// The keys of the slot are registered already, or are the only ones that the other lock can
/// register.
#[tokio::test(flavor = "multi_thread")]
async fn should_take_no_invitation_back_at_a_slot_of_an_identity_or_of_a_registration_lock() {
    let mut fixture = Fixture::new().await;
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
        .await;
    {
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        let held = fixtures::identity(Identifier::from([0xB2; 32]), BTreeMap::new());
        info.identity_manager
            .add_identity_unstored(held, SLOT + 1, fixture.wallet.wallet_id())
            .unwrap();
    }

    for used in [SLOT, SLOT + 1] {
        let refused = fixture.reclaim_at(used).await.unwrap_err();

        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::InvalidParameter(_),
            "{used}"
        );
        assert_ne!(refused.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(fixture.recorded().is_empty());
    }

    let sent = fixture.reclaim_at(SLOT + 2).await.unwrap_err();
    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// Platform registers the keys of a slot once. A new lock paid for at the slot of an identity would
/// be charged for a refusal, and has no other slot to register at.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_no_lock_at_the_slot_of_an_identity_of_the_wallet() {
    let refused_at_the_slot = async |fixture: &Fixture, taken: &str| {
        fixture.fund().await;
        let locks = fixture.tracked_locks().await;

        let refused = fixture.register_from_a_new_lock_at(SLOT).await.unwrap_err();

        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{taken}: {refused:?}"
        );
        assert_matches!(refused, PlatformWalletError::InvalidParameter(_), "{taken}");
        assert_eq!(fixture.tracked_locks().await, locks, "{taken}");
        assert!(fixture.recorded().is_empty(), "{taken}");
    };

    let held = Fixture::with_an_invitation().await;
    {
        let mut info = held.wallet.core().write_info().await.unwrap();
        let identity = fixtures::identity(Identifier::from([0xB2; 32]), BTreeMap::new());
        info.identity_manager
            .add_identity_unstored(identity, SLOT, held.wallet.wallet_id())
            .unwrap();
    }
    refused_at_the_slot(&held, "held").await;

    // Only the look at the earlier lock takes its identity in, during the call itself.
    let taken_in = Fixture::new().await;
    taken_in
        .platform
        .executes_registration(taken_in.out_point, taken_in.keys.clone())
        .await;
    refused_at_the_slot(&taken_in, "taken in by the call").await;
    assert_eq!(
        taken_in.identity_at_the_slot().await,
        Some(taken_in.identity_id())
    );
}

/// The earlier lock may never pay, its rest being too small for one, and a host may register at one
/// slot only. The user was told that both can pay.
#[tokio::test(start_paused = true)]
async fn should_pay_beside_an_unfinished_lock_of_the_same_slot_once_the_user_agreed() {
    let fixture = Fixture::new().await;
    fixture.fund().await;
    let wallet = relaying_to(&fixture.wallet, &Arc::new(CountingSpvChannel::accepting()));
    let signer = MismatchedStoredKeys::holding_every_key();
    let register = || {
        wallet.register_identity_with_funding(
            a_new_lock(),
            SLOT,
            fixture.keys.clone(),
            &signer,
            &fixture.core_signer,
            test_wallet_seed(),
            None,
        )
    };
    let named = register().await.unwrap_err();
    assert_matches!(named, PlatformWalletError::UnfinishedAssetLocks { out_points, .. }
        if out_points == [fixture.out_point]);
    assert_eq!(fixture.tracked_locks().await, 1);

    wallet
        .identity()
        .acknowledge_unfinished_lock(&fixture.out_point)
        .await
        .unwrap();
    timeout(Duration::from_secs(60), register())
        .await
        .expect_err("it waits for the proof of its lock");

    assert_eq!(fixture.tracked_locks().await, 2);
}

/// The identity on Platform whose keys are `keys`.
fn on_platform(keys: Keys) -> Identity {
    fixtures::identity(Identifier::from([0xB3; 32]), keys)
}

/// The hash-only key several identities may have, of the key `key`.
fn hash_only(key: &IdentityPublicKey) -> IdentityPublicKey {
    let mut hash = key.clone();
    hash.set_data(BinaryData::new(key.public_key_hash().unwrap().to_vec()));
    hash.set_key_type(KeyType::ECDSA_HASH160);
    hash
}

/// An identity removed from the device, or registered by another device with the same seed: only
/// Platform knows that a key is registered. Any one of them is enough for it to refuse the
/// registration and charge the lock.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_no_lock_when_platform_has_any_one_key_of_the_registration() {
    let fixture = Fixture::with_an_invitation().await;
    fixture.fund().await;
    let locks = fixture.tracked_locks().await;

    let mut refused_for = Vec::new();
    for (id, key) in keys_at(SLOT) {
        if !key.key_type().is_unique_key_type() {
            continue;
        }
        let mut keys = keys_at(SLOT + 1);
        keys.insert(id, key);
        let registered = on_platform(keys);
        fixture.platform.has(&registered, SLOT).await;

        let refused = fixture.register_from_a_new_lock_at(SLOT).await.unwrap_err();

        assert_matches!(refused.dispatched_source(), PlatformWalletError::InvalidParameter(reason)
            if reason.starts_with(&format!(
                "key {id} of this registration is already registered on Platform, by identity {}",
                registered.id()
            )), "key {id}: {refused:?}");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        refused_for.push(id);
    }
    // Not only the MASTER key.
    assert!(refused_for.len() > 1, "{refused_for:?}");
    assert_eq!(fixture.tracked_locks().await, locks);
    assert!(fixture.recorded().is_empty());
}

/// The identity has the keys of the slot, its MASTER key as a hash only. Asked about the MASTER key
/// alone, Platform finds no identity. It finds this one by the other keys.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_no_lock_beside_an_identity_whose_master_key_is_of_another_type() {
    let fixture = Fixture::with_an_invitation().await;
    fixture.fund().await;
    let locks = fixture.tracked_locks().await;
    let mut keys = keys_at(SLOT);
    let master = hash_only(&keys[&0]);
    keys.insert(0, master);
    let registered = on_platform(keys);
    fixture.platform.has(&registered, SLOT).await;

    let refused = fixture.register_from_a_new_lock_at(SLOT).await.unwrap_err();

    assert_matches!(refused.dispatched_source(), PlatformWalletError::InvalidParameter(reason)
        if reason.contains(&format!("by identity {}:", registered.id())), "{refused:?}");
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.tracked_locks().await, locks);
    assert!(fixture.recorded().is_empty());
}

/// Anyone can register the hash of a key they have seen, or a key that signs nothing. Platform
/// registers the wallet's keys all the same, so neither must keep the wallet from its slot.
#[tokio::test(start_paused = true)]
async fn should_pay_for_a_lock_when_platform_has_only_keys_that_several_identities_may_have() {
    let fixture = Fixture::with_an_invitation().await;
    fixture.fund().await;
    let locks = fixture.tracked_locks().await;
    let mut keys = keys_at(SLOT + 1);
    keys.insert(0, hash_only(&keys_at(SLOT)[&0]));
    for (id, key) in keys_at(SLOT) {
        if !key.key_type().is_unique_key_type() {
            keys.insert(id, key);
        }
    }
    fixture.platform.has(&on_platform(keys), SLOT).await;
    let wallet = relaying_to(&fixture.wallet, &Arc::new(CountingSpvChannel::accepting()));
    let signer = MismatchedStoredKeys::holding_every_key();

    timeout(
        Duration::from_secs(60),
        wallet.register_identity_with_funding(
            a_new_lock(),
            SLOT,
            keys_at(SLOT),
            &signer,
            &fixture.core_signer,
            test_wallet_seed(),
            None,
        ),
    )
    .await
    .expect_err("it waits for the proof of its lock");

    assert_eq!(fixture.tracked_locks().await, locks + 1);
}

/// Without an answer for each key nothing is paid on a guess.
#[tokio::test(flavor = "multi_thread")]
async fn should_pay_for_no_lock_while_platform_gives_no_answer_for_a_key() {
    let fixture = Fixture::with_an_invitation().await;
    fixture.fund().await;
    let locks = fixture.tracked_locks().await;

    for (id, key) in keys_at(SLOT) {
        fixture.platform.has_no_key_of(SLOT).await;
        fixture.platform.stops_answering_for(&key).await;

        let not_known = fixture.register_from_a_new_lock_at(SLOT).await.unwrap_err();

        assert_matches!(
            not_known.dispatched_source(),
            PlatformWalletError::Sdk(_),
            "key {id}: {not_known:?}"
        );
        assert_eq!(not_known.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(fixture.tracked_locks().await, locks);
    assert!(fixture.recorded().is_empty());
}

/// Both read the lock before either has a record, and both would be signed for.
#[tokio::test(start_paused = true)]
async fn should_refuse_a_second_resume_of_a_lock_until_the_first_is_recorded() {
    let fixture = Fixture::new().await;
    fixture.keep_platform_behind_the_proof().await;
    let signer = MismatchedStoredKeys::holding_every_key();
    let mut first = pin!(fixture.register(&signer));
    timeout(CORE_HEIGHT_CHECK_INTERVAL, first.as_mut())
        .await
        .expect_err("waits for Platform");

    let second_signer = MismatchedStoredKeys::holding_every_key();
    let refused = fixture.register(&second_signer).await.unwrap_err();

    assert_being_prepared(&refused);
    assert_holds(&refused, fixture.out_point);
    assert!(second_signer.asked().is_empty());

    fixture.platform.knows_core_up_to(PROOF_HEIGHT);
    let sent = first.await.unwrap_err();
    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.recorded().len(), 1);

    let refused = fixture.register(&second_signer).await.unwrap_err();
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert!(second_signer.asked().is_empty());
}

/// Whichever registered second would be refused by Platform, and its lock would be charged for it,
/// or left at a slot that is taken.
#[tokio::test(start_paused = true)]
async fn should_pay_for_no_lock_while_an_invitation_is_being_taken_back() {
    let fixture = Fixture::with_an_invitation().await;
    fixture.fund().await;
    fixture.keep_platform_behind_the_proof().await;
    let mut reclaim = pin!(fixture.reclaim_at(SLOT));
    timeout(CORE_HEIGHT_CHECK_INTERVAL, reclaim.as_mut())
        .await
        .expect_err("waits for Platform");

    for slot in [SLOT, SLOT + 1] {
        let refused = fixture.register_from_a_new_lock_at(slot).await.unwrap_err();

        assert_being_prepared(&refused);
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(fixture.tracked_locks().await, 1);
    }

    fixture.platform.knows_core_up_to(PROOF_HEIGHT);
    let sent = reclaim.await.unwrap_err();
    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
}

#[tokio::test(start_paused = true)]
async fn should_let_the_next_registration_in_once_the_one_before_it_ended_with_no_record() {
    let fixture = Fixture::new().await;
    fixture.keep_platform_behind_the_proof().await;
    let signer = MismatchedStoredKeys::holding_every_key();

    // One that fails.
    let failed = fixture.register(&signer).await.unwrap_err();
    assert_matches!(
        failed.dispatched_source(),
        PlatformWalletError::AssetLockProofWait(_)
    );

    // One that is cancelled.
    timeout(CORE_HEIGHT_CHECK_INTERVAL, fixture.register(&signer))
        .await
        .expect_err("waits for Platform");
    assert!(fixture.recorded().is_empty());

    fixture.platform.knows_core_up_to(PROOF_HEIGHT);
    fixture.sent().await;
}

/// Both would spend the one voucher, and whichever Platform saw first would decide where it went.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_top_up_from_an_invitation_whose_reclaim_may_still_register() {
    let fixture = Fixture::with_an_invitation().await;
    let topped_up = fixtures::identity(Identifier::from([0xB2; 32]), BTreeMap::new());
    {
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        info.identity_manager
            .add_identity_unstored(topped_up.clone(), 0, fixture.wallet.wallet_id())
            .unwrap();
    }
    let top_up = || async {
        fixture
            .wallet
            .identity()
            .top_up_identity_with_funding(
                &topped_up.id(),
                fixture.taken_back(),
                &fixture.core_signer,
                None,
            )
            .await
            .unwrap_err()
    };
    fixture
        .platform
        .proves_no_identity_of(fixture.out_point)
        .await;
    let unconfirmed = fixture.reclaim_at(SLOT).await.unwrap_err();
    assert_eq!(unconfirmed.payment_delivery(), PaymentDelivery::MaybeSent);
    let reclaim = fixture.wallet.pending_operation();

    let refused = top_up().await;

    assert_holds(&refused, fixture.out_point);
    assert_matches!(refused.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == reclaim.id.to_string());

    // Given up on, it holds the voucher no more.
    fixture
        .wallet
        .outbox()
        .store()
        .abandon(fixture.wallet.wallet_id(), reclaim.id, now())
        .unwrap();
    assert_eq!(
        top_up().await.payment_delivery(),
        PaymentDelivery::MaybeSent
    );
}

/// A voucher taken back as a top-up is spent by that top-up, or may still be. No registration is
/// signed from it, and the top-up is not returned as if it had registered an identity.
#[tokio::test(flavor = "multi_thread")]
async fn should_register_nothing_from_an_invitation_that_a_recorded_top_up_takes_back() {
    let fixture = Fixture::with_an_invitation().await;
    let topped_up = Identifier::from([0xB2; 32]);
    let top_up = OperationKind::IdentityTopUpFromAssetLock(AssetLockIdentityTopUp {
        out_point: fixture.out_point,
        identity_id: topped_up,
        origin: TopUpLockOrigin::InvitationReclaim,
        unused_before_send: true,
    });
    let id = fixture.wallet.outbox().dispatched_for_test(
        fixture.wallet.wallet_id(),
        top_up,
        IntentKey::new("top-up"),
        vec![Gate::AssetLockOutPoint(fixture.out_point)],
        fixtures::top_up_bytes(fixture.out_point, topped_up, PROOF_HEIGHT),
    );

    let refused = fixture.reclaim_at(SLOT).await.unwrap_err();

    assert_holds(&refused, fixture.out_point);
    assert_matches!(refused.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == id.to_string());

    let landed = OperationState::Landed {
        height: EXECUTED_AT,
        by: LandedBy::Hash,
    };
    fixture
        .wallet
        .outbox()
        .close_applied(id, landed, DurablyApplied::nothing_to_store())
        .unwrap();

    let refused = fixture.reclaim_at(SLOT).await.unwrap_err();

    assert_matches!(refused.dispatched_source(),
        PlatformWalletError::AssetLockAlreadyConsumed(used) if *used == fixture.out_point);
    assert_eq!(fixture.recorded().len(), 1, "no registration is recorded");
    assert_eq!(fixture.identity_at_the_slot().await, None);
}

/// Nothing was signed, so the lock is there to be resumed, though the reason is one that elsewhere
/// ends a payment already sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_the_lock_when_the_content_of_a_registration_cannot_be_settled() {
    let fixture = Fixture::new().await;
    let highest = Some(PutSettings {
        user_fee_increase: Some(UserFeeIncrease::MAX),
        ..Default::default()
    });
    let signer = MismatchedStoredKeys::holding_every_key();
    let failed = fixture
        .register_from(
            &ScriptedReads::in_block(40207, EXECUTED_AT),
            &signer,
            highest,
        )
        .await
        .unwrap_err();
    assert_holds(&failed, fixture.out_point);

    let error = fixture.register(&signer).await.unwrap_err();

    assert_holds(&error, fixture.out_point);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(_)
    );
    assert_eq!(fixture.recorded().len(), 1);
}

#[tokio::test]
async fn should_keep_what_platform_proved_of_the_lock_until_a_newer_block_shows_it() {
    let fixture = Fixture::new().await;
    let charged = charged_for(vec![Bytes32::new([7; 32])]);
    fixture
        .platform
        .proves_lock(fixture.out_point, charged)
        .await;
    let assets = fixture.wallet.asset_locks();
    let proved = assets.read_outpoint(&fixture.out_point).await;
    assert_matches!(proved, OutpointRead::Proved { .. });
    let read_again = async |last: &OutpointRead| {
        fixture
            .wallet
            .read_lock_again(&fixture.out_point, last.clone())
            .await
    };

    fixture.platform.stops_proving_lock(fixture.out_point).await;
    assert_eq!(read_again(&proved).await, proved);

    // The SDK takes an answer from one block behind the newest it has seen.
    let charged_twice = charged_for(vec![Bytes32::new([7; 32]), Bytes32::new([8; 32])]);
    fixture
        .platform
        .proves_lock(fixture.out_point, charged_twice.clone())
        .await;
    let answers_from = |height| {
        fixture
            .platform
            .0
            .clone()
            .mock()
            .set_response_height(height);
    };
    answers_from(EXECUTED_AT - 1);
    assert_matches!(
        assets.read_outpoint(&fixture.out_point).await,
        OutpointRead::Proved { height, .. } if height == EXECUTED_AT - 1
    );
    assert_eq!(read_again(&proved).await, proved);
    answers_from(EXECUTED_AT);
    assert_matches!(
        read_again(&proved).await,
        OutpointRead::Proved { state, .. } if state == charged_twice
    );
}

/// It is registered whatever the wallet's own store does: the call returns it, and the record
/// stays open until the store holds it.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_registered_identity_the_store_refused_and_store_it_later() {
    let fixture = Fixture::new().await;
    let (platform, persister) = (fixture.platform.clone(), Arc::clone(&fixture.persister));
    let (out_point, keys) = (fixture.out_point, fixture.keys.clone());
    let signer = SigningWhile::new(async move {
        platform.executes_registration(out_point, keys).await;
        persister.refuse_stores(Some(PersistenceErrorKind::Transient));
    });

    let registered = fixture.register(&signer).await.unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert!(fixture.wallet.pending_operation().is_open());

    fixture.persister.refuse_stores(None);
    fixture.persister.clear_stored();
    fixture.look().await;

    assert!(fixture.wallet.open_operations().is_empty());
    assert!(fixture
        .persister
        .committed(&fixture.wallet.wallet_id())
        .iter()
        .any(|changes| changes.identities.is_some()));
}

/// What a process that stopped at a stage leaves behind: the state of the stored lock, and the
/// registration's recorded attempts.
#[derive(Debug, PartialEq)]
struct Left {
    stage: Stage,
    lock: Option<AssetLockStatus>,
    /// The dispatch of each attempt of the one record, when there is a record.
    attempts: Option<Vec<DispatchState>>,
}

/// A wallet with coins and no lock, which relays through a channel that takes every send, looked at
/// from the host's stores at every stage of its registrations.
struct Watched {
    fixture: Fixture,
    wallet: PlatformWallet,
    left: Arc<Mutex<Vec<Left>>>,
}

impl Watched {
    async fn new() -> Self {
        let fixture = Fixture::new().await;
        {
            let mut info = fixture.wallet.core().write_info().await.unwrap();
            info.tracked_asset_locks.remove(&fixture.out_point);
        }
        fixture.fund().await;
        fixture.persister.clear_stored();
        let wallet = relaying_to(&fixture.wallet, &Arc::new(CountingSpvChannel::accepting()));
        let left: Arc<Mutex<Vec<Left>>> = Arc::default();
        let (seen, store) = (Arc::clone(&left), Arc::clone(wallet.outbox().store()));
        let (persister, wallet_id) = (Arc::clone(&fixture.persister), wallet.wallet_id());
        wallet.outbox().on_stage(move |stage| {
            let mut locks = BTreeMap::new();
            for changes in persister.committed(&wallet_id) {
                let Some(changes) = changes.asset_locks else {
                    continue;
                };
                locks.extend(changes.asset_locks);
                locks.retain(|out_point, _| !changes.removed.contains(out_point));
            }
            let attempts = store.summaries(wallet_id).unwrap().first().map(|summary| {
                let record = store.get(summary.id).unwrap().unwrap();
                record
                    .attempts
                    .iter()
                    .map(|attempt| attempt.dispatch)
                    .collect()
            });
            seen.lock().unwrap().push(Left {
                stage,
                lock: locks.into_values().map(|lock| lock.status).next_back(),
                attempts,
            });
        });
        Self {
            fixture,
            wallet,
            left,
        }
    }

    /// Register at [`SLOT`] from `funding`, with no proof of the outcome: the error, and what each
    /// stage left.
    async fn register(
        &self,
        funding: AssetLockFunding,
        signer: &MismatchedStoredKeys,
    ) -> (PlatformWalletError, Vec<Left>) {
        let registered = self.wallet.register_identity_with_funding(
            funding,
            SLOT,
            self.fixture.keys.clone(),
            signer,
            &self.fixture.core_signer,
            test_wallet_seed(),
            None,
        );
        // A lock that nothing puts in a block is waited for without a bound.
        let error = tokio::time::timeout(Duration::from_secs(3600), registered)
            .await
            .expect("no lock is left waiting for its proof")
            .unwrap_err();
        (error, std::mem::take(&mut *self.left.lock().unwrap()))
    }

    /// [`Self::register`] from a new lock, whose transaction is in a chain-locked block once it is
    /// sent. The lock comes first.
    async fn register_from_a_new_lock(
        &self,
        signer: &MismatchedStoredKeys,
    ) -> (OutPoint, PlatformWalletError, Vec<Left>) {
        let (out_point, (error, left)) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(60), self.chain_lock_what_is_sent()),
            self.register(a_new_lock(), signer)
        );
        (out_point.expect("the lock is sent"), error, left)
    }

    async fn chain_lock_what_is_sent(&self) -> OutPoint {
        let sent = self.what_is_sent().await;
        let mut info = self.wallet.core().write_info().await.unwrap();
        chain_lock(&mut info, sent.transaction);
        sent.out_point
    }

    /// The lock that waits for its proof, once one does.
    async fn what_is_sent(&self) -> TrackedAssetLock {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let info = self.wallet.core().read_info().await.unwrap();
            let sent = info
                .tracked_asset_locks
                .values()
                .find(|lock| lock.status == AssetLockStatus::Broadcast)
                .cloned();
            if let Some(sent) = sent {
                return sent;
            }
        }
    }
}

/// What the stages from the lock's proof to the dispatch leave: the bytes are in the store before
/// they are first sent.
fn left_from_the_proof_on() -> Vec<Left> {
    [
        (Stage::LockProved, None),
        (Stage::Reserved, Some(vec![])),
        (Stage::BytesStored, Some(vec![DispatchState::NotYet])),
        (Stage::DispatchClaimed, Some(vec![DispatchState::MaybeSent])),
        (Stage::Dispatched, Some(vec![DispatchState::MaybeSent])),
    ]
    .map(|(stage, attempts)| Left {
        stage,
        lock: Some(AssetLockStatus::ChainLocked),
        attempts,
    })
    .into()
}

#[tokio::test(start_paused = true)]
async fn should_store_the_lock_first_and_record_the_registration_only_once_the_lock_is_proved() {
    let watched = Watched::new().await;

    let (out_point, error, left) = watched
        .register_from_a_new_lock(&MismatchedStoredKeys::holding_every_key())
        .await;

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{error:?}"
    );
    let mut expected: Vec<_> = [Stage::LockRowStored, Stage::LockBroadcast]
        .map(|stage| Left {
            stage,
            lock: Some(AssetLockStatus::Built),
            attempts: None,
        })
        .into();
    expected.extend(left_from_the_proof_on());
    assert_eq!(left, expected);
    let record = watched.fixture.wallet.pending_operation();
    assert_eq!(record.gates, [Gate::AssetLockOutPoint(out_point)]);
}

/// A lock may wait for its ChainLock for hours. What another registration did meanwhile, the one
/// that waits would only find once its own lock is paid for: at its slot, the lock would be charged
/// or left with no slot to register at.
#[tokio::test(start_paused = true)]
async fn should_refuse_every_other_registration_while_a_new_lock_waits_for_its_proof() {
    let mut watched = Watched::new().await;
    watched.fixture.out_point = watched
        .fixture
        .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
        .await;
    watched.fixture.fund().await;
    let (watched, fixture) = (&watched, &watched.fixture);
    let signer = MismatchedStoredKeys::holding_every_key();

    let meanwhile = async {
        let paid = watched.what_is_sent().await.out_point;
        let locks = fixture.tracked_locks().await;
        for slot in [SLOT, SLOT + 1] {
            let reclaim = fixture.reclaim_at(slot).await.unwrap_err();
            assert_being_prepared(&reclaim);
            assert_holds(&reclaim, fixture.out_point);
        }
        let resume = fixture
            .wallet
            .register_identity_with_funding(
                resume(paid),
                SLOT,
                keys_at(SLOT),
                &MismatchedStoredKeys::holding_every_key(),
                &fixture.core_signer,
                test_wallet_seed(),
                None,
            )
            .await
            .unwrap_err();
        assert_being_prepared(&resume);
        assert_holds(&resume, paid);

        // The user is told of the lock that waits, and cannot pay beside it anyway.
        let beside = fixture
            .register_from_a_new_lock_at(SLOT + 1)
            .await
            .unwrap_err();
        assert_matches!(&beside, PlatformWalletError::UnfinishedAssetLocks { out_points, .. }
            if *out_points == [paid], "{beside:?}");
        fixture
            .wallet
            .identity()
            .acknowledge_unfinished_lock(&paid)
            .await
            .unwrap();
        let acknowledged = fixture
            .register_from_a_new_lock_at(SLOT + 1)
            .await
            .unwrap_err();
        assert_being_prepared(&acknowledged);
        assert_eq!(acknowledged.payment_delivery(), PaymentDelivery::NotSent);

        assert_eq!(fixture.tracked_locks().await, locks);
        assert!(fixture.recorded().is_empty());
        watched.chain_lock_what_is_sent().await
    };
    let (paid, (sent, _)) = tokio::join!(meanwhile, watched.register(a_new_lock(), &signer));

    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        fixture.wallet.pending_operation().gates,
        [Gate::AssetLockOutPoint(paid)]
    );
}

/// Such a registration still holds the wallet's one place for one, so a lock paid for beside it
/// would only wait.
#[tokio::test(start_paused = true)]
async fn should_pay_for_no_lock_beside_an_unreadable_registration_until_the_user_gives_up_on_it() {
    for (spoiled, spoil) in SPOILED {
        let watched = Watched::new().await;
        let earlier = record_a_reclaim_as_sent(&watched.wallet);
        spoil(&watched.fixture.rows, earlier.0);
        let stages: Arc<Mutex<Vec<Stage>>> = Arc::default();
        let seen = Arc::clone(&stages);
        let outbox = watched.wallet.outbox();
        outbox.on_stage(move |stage| seen.lock().unwrap().push(stage));
        let signer = MismatchedStoredKeys::holding_every_key();

        let (refused, _) = watched.register(a_new_lock(), &signer).await;

        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{spoiled}: {refused:?}"
        );
        assert_matches!(&refused, PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == earlier.to_string(), "{spoiled}");
        assert!(stages.lock().unwrap().is_empty(), "{spoiled}");
        assert!(signer.asked().is_empty());

        outbox.abandon(watched.wallet.wallet_id(), earlier).unwrap();
        let (_, sent, _) = watched.register_from_a_new_lock(&signer).await;

        assert_eq!(
            sent.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{spoiled}: {sent:?}"
        );
        assert_eq!(
            stages.lock().unwrap().last(),
            Some(&Stage::Dispatched),
            "{spoiled}"
        );
    }
}

/// The host names the operation to give up on from the refusal alone.
#[tokio::test(flavor = "multi_thread")]
async fn should_resume_no_lock_beside_an_unreadable_registration_until_the_host_gives_up_on_it() {
    for (spoiled, spoil) in SPOILED {
        let (fixture, manager) = Fixture::with_manager(Arc::default()).await;
        let wallet_id = fixture.wallet.wallet_id();
        let earlier = record_a_reclaim_as_sent(&fixture.wallet);
        spoil(&fixture.rows, earlier.0);
        let signer = MismatchedStoredKeys::holding_every_key();

        let refused = fixture.register(&signer).await.unwrap_err();

        assert_holds(&refused, fixture.out_point);
        assert!(signer.asked().is_empty());
        let PlatformWalletError::PendingOperationInProgress { operation } =
            refused.dispatched_source()
        else {
            panic!("{spoiled}: {refused:?}");
        };
        let listed = manager.pending_operations(&wallet_id).unwrap();
        let named: Vec<_> = listed
            .iter()
            .filter(|listed| OperationId(listed.id).to_string() == *operation)
            .collect();
        let [named] = named[..] else {
            panic!("{spoiled}: {listed:?}");
        };
        assert!(named.can_abandon, "{spoiled}");

        manager
            .abandon_pending_operation(&wallet_id, named.id, true)
            .await
            .unwrap();

        let sent = fixture.register(&signer).await.unwrap_err();
        assert_eq!(
            sent.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{spoiled}: {sent:?}"
        );
    }
}

/// The lock of the registration given up on pays for the next one. Not when what was signed over
/// it is damaged: the same content could be signed again, so nothing is until the store drops the
/// closed record.
#[tokio::test(flavor = "multi_thread")]
async fn should_resume_the_lock_of_an_unreadable_registration_once_the_user_gave_up_on_it() {
    let resumed_after = async |spoil: Spoil| {
        let fixture = Fixture::new().await;
        let earlier = fixture.sent().await.id;
        spoil(&fixture.rows, earlier.0);
        let signer = MismatchedStoredKeys::holding_every_key();
        let open = fixture.register(&signer).await.unwrap_err();
        assert_matches!(open.dispatched_source(),
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == earlier.to_string());
        let outbox = fixture.wallet.outbox();
        outbox.abandon(fixture.wallet.wallet_id(), earlier).unwrap();
        fixture.register(&signer).await.unwrap_err()
    };

    for (spoiled, spoil) in &SPOILED {
        let sent = resumed_after(*spoil).await;
        assert_eq!(
            sent.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{spoiled}: {sent:?}"
        );
    }
}

/// What such an operation signed is not known, so it may be the InstantSend proof the lock's row
/// still holds, and nodes may have refused it for good.
#[tokio::test(start_paused = true)]
async fn should_wait_for_a_chain_lock_proof_beside_a_closed_registration_it_cannot_read() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    let given_up = fixture.sent().await.id;
    fixture.rows.damage_attempt(given_up.0);
    let outbox = fixture.wallet.outbox();
    outbox
        .abandon(fixture.wallet.wallet_id(), given_up)
        .unwrap();

    let (again, ()) = tokio::join!(
        fixture.sent(),
        fixture.chain_lock_after(Duration::from_secs(60), transaction)
    );

    assert!(is_chain_locked(&again));
}

/// An InstantSend proof is refused for good once it is a few minutes old, which an invitation
/// always is, or costs more to archive than the lock can pay for. One tap registers all the same.
#[tokio::test(start_paused = true)]
async fn should_go_over_to_a_chain_lock_proof_in_one_call_when_a_node_refuses_the_other() {
    for asks_for_a_chain_lock_proof in [
        |_: OutPoint| old_instant_send_proof_refusal(),
        |out_point: OutPoint| {
            IdentityAssetLockTransactionOutPointNotEnoughBalanceError::new(
                out_point.txid,
                out_point.vout as usize,
                1_000,
                1_000,
                1_001,
            )
            .into()
        },
    ] {
        let fixture = Fixture::new().await;
        let transaction = fixture.instant_send_lock().await;
        let refusal = asks_for_a_chain_lock_proof(fixture.out_point);
        fixture.refuse_what_is_sent(move |sent| (!is_chain_locked(sent)).then(|| refusal.clone()));

        let (sent, ()) = tokio::join!(
            fixture.sent(),
            fixture.chain_lock_after(Duration::from_secs(60), transaction)
        );

        assert_eq!(attempts_of(&sent), [(false, 0), (true, 1)]);
        assert_eq!(sent.state, OperationState::Dispatched);
        assert_eq!(fixture.recorded().len(), 1);

        fixture
            .platform
            .executes_registration(fixture.out_point, fixture.keys.clone())
            .await;
        fixture.look().await;
        assert!(fixture.wallet.open_operations().is_empty());
        assert_eq!(
            fixture.identity_at_the_slot().await,
            Some(fixture.identity_id())
        );
        assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
    }
}

/// The app stopped after the refusal, or the user closed the screen while the ChainLock was
/// waited for. The next resume goes on where it was, with no word of the user's that they give up
/// on the first attempt.
#[tokio::test(start_paused = true)]
async fn should_go_on_with_a_registration_whose_instant_send_proof_no_node_is_known_to_have_taken()
{
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);
    let signer = MismatchedStoredKeys::holding_every_key();
    timeout(Duration::from_secs(60), fixture.register(&signer))
        .await
        .expect_err("it waits for the ChainLock");
    let stopped = fixture.wallet.pending_operation();
    assert_eq!(attempts_of(&stopped), [(false, 0)]);

    let (sent, ()) = tokio::join!(
        fixture.sent(),
        fixture.chain_lock_after(Duration::from_secs(60), transaction)
    );

    assert_eq!(sent.id, stopped.id);
    assert_eq!(attempts_of(&sent), [(false, 0), (true, 1)]);
}

/// A node may keep the bytes it refused, and answer the next send of them as if it held them. The
/// refusal stays what the next resume goes by, in the same process and after a restart.
#[tokio::test(start_paused = true)]
async fn should_sign_a_refused_registration_again_after_a_node_said_it_holds_the_same_bytes() {
    for restarted in [false, true] {
        let mut fixture = Fixture::new().await;
        let mut transaction = fixture.instant_send_lock().await;
        fixture.refuse_what_is_sent(refuse_instant_send_proofs);
        let signer = MismatchedStoredKeys::holding_every_key();
        timeout(Duration::from_secs(60), fixture.register(&signer))
            .await
            .expect_err("it waits for the ChainLock");
        let refused = fixture.wallet.pending_operation();
        assert_eq!(attempts_of(&refused), [(false, 0)]);
        // Kept before the wait, which nothing but the ChainLock ends.
        assert_eq!(refused.attempts[0].dispatch, DispatchState::Refused);

        let mut node = dash_sdk::Sdk::new_mock();
        hold_broadcasts_of(&mut node, &refused);
        let delivery = fixture
            .wallet
            .outbox()
            .rebroadcast_once(&node, &fixture.wallet, refused.id)
            .await
            .unwrap();
        assert_matches!(delivery, BroadcastDelivery::Admitted);

        if restarted {
            fixture = Fixture::over(Arc::clone(&fixture.rows)).await;
            transaction = fixture.instant_send_lock().await;
            fixture.refuse_what_is_sent(refuse_instant_send_proofs);
        }
        let (sent, ()) = tokio::join!(
            fixture.sent(),
            fixture.chain_lock_after(Duration::from_secs(60), transaction)
        );

        assert_eq!(sent.id, refused.id);
        assert_eq!(attempts_of(&sent), [(false, 0), (true, 1)]);
        fixture
            .platform
            .executes_registration(fixture.out_point, fixture.keys.clone())
            .await;
        fixture.look().await;
        assert!(fixture.wallet.open_operations().is_empty());
        assert_eq!(
            fixture.identity_at_the_slot().await,
            Some(fixture.identity_id())
        );
    }
}

/// A refusal is one node's word: another node took the first attempt, which executes once the
/// second one is sent. Both register the same identity, and nothing more is signed for it.
#[tokio::test(start_paused = true)]
async fn should_take_in_the_identity_of_a_refused_attempt_that_executed_after_the_next_was_sent() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);
    let (sent, ()) = tokio::join!(
        fixture.sent(),
        fixture.chain_lock_after(Duration::from_secs(60), transaction)
    );
    assert_eq!(attempts_of(&sent), [(false, 0), (true, 1)]);
    fixture
        .platform
        .executes_registration(fixture.out_point, fixture.keys.clone())
        .await;

    let signer = MismatchedStoredKeys::holding_every_key();
    let registered = fixture
        .register_from(
            &ScriptedReads::in_block(0, EXECUTED_AT).of_only(sent.attempts[0].hash),
            &signer,
            None,
        )
        .await
        .unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    assert_eq!(
        registered.evidence,
        no_wait(AbsentWait::EarlierResultAdopted)
    );
    assert!(signer.asked().is_empty());
    let landed = fixture.recorded().remove(0);
    assert_eq!(landed.id, sent.id);
    assert_eq!(landed.attempts.len(), 2);
    assert_eq!(
        landed.state,
        OperationState::Landed {
            height: EXECUTED_AT,
            by: LandedBy::Hash
        }
    );
}

/// The user resumes a refused registration, and the attempt of the earlier call executes while the
/// next one is signed. The block that holds it is not proof of what this call sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_claim_a_block_that_holds_the_attempt_of_an_earlier_call() {
    let fixture = Fixture::new().await;
    let earlier = fixture.sent().await;
    fixture.stall(earlier.id);
    let executed = Arc::new(AtomicBool::new(false));
    let reads = ScriptedReads::in_block(0, EXECUTED_AT)
        .of_only(earlier.attempts[0].hash)
        .once(Arc::clone(&executed));
    let (platform, out_point) = (fixture.platform.clone(), fixture.out_point);
    let keys = fixture.keys.clone();
    let signer = SigningWhile::new(async move {
        platform.executes_registration(out_point, keys).await;
        executed.store(true, Ordering::SeqCst);
    });

    let registered = fixture.register_from(&reads, &signer, None).await.unwrap();

    assert_eq!(registered.value.identity.id(), fixture.identity_id());
    let landed = fixture.recorded().remove(0);
    assert_eq!(landed.attempts.len(), 2);
    assert_matches!(
        landed.state,
        OperationState::Landed {
            by: LandedBy::Hash,
            ..
        }
    );
    assert_eq!(
        registered.evidence,
        no_wait(AbsentWait::EffectProvedByLaterRead)
    );
}

/// The host provisions a slot for every try to take an invitation back. What the first try sent may
/// still execute, so the next one registers the same keys at the first slot, and the new slot is
/// free again.
#[tokio::test(start_paused = true)]
async fn should_go_on_with_an_interrupted_reclaim_at_the_slot_it_was_sent_for() {
    let mut fixture = Fixture::new().await;
    fixture.out_point = fixture
        .track_another_lock(AssetLockFundingType::IdentityInvitation, 0)
        .await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);
    let identity = fixture.wallet.identity();
    let provision = || async { identity.reserve_next_identity_slot().await.unwrap().keep() };
    let first = provision().await;
    timeout(Duration::from_secs(60), fixture.reclaim_at(first))
        .await
        .expect_err("it waits for the ChainLock");
    let next = provision().await;
    assert_ne!(next, first);

    let (again, ()) = tokio::join!(
        fixture.reclaim_at(next),
        fixture.chain_lock_after(Duration::from_secs(60), transaction)
    );

    assert_eq!(
        again.unwrap_err().payment_delivery(),
        PaymentDelivery::MaybeSent
    );
    let sent = fixture.wallet.pending_operation();
    assert_eq!(attempts_of(&sent), [(false, 0), (true, 1)]);
    let create = sent.kind.asset_lock_identity_create().unwrap();
    assert_eq!(create.identity_index, first);
    for attempt in &sent.attempts {
        let Some(StateTransition::IdentityCreate(signed)) = attempt.transition() else {
            panic!("a registration");
        };
        let registers: Keys = signed
            .public_keys()
            .iter()
            .map(|key| (key.id(), key.into()))
            .collect();
        assert_eq!(registers, keys_at(first));
    }
    assert_eq!(identity.held_identity_slots(), vec![first]);
}

/// Two calls would ask the user to sign the same attempt.
#[tokio::test(start_paused = true)]
async fn should_refuse_a_resume_while_another_one_signs_the_registration_again() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);

    let (sent, ()) = tokio::join!(fixture.sent(), async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let open = fixture.wallet.pending_operation();
        let signer = MismatchedStoredKeys::holding_every_key();
        let error = timeout(Duration::from_secs(60), fixture.register(&signer))
            .await
            .expect("it does not wait for the ChainLock the other one waits for")
            .unwrap_err();
        assert_matches!(error.dispatched_source(),
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == open.id.to_string());
        assert!(signer.asked().is_empty());
        fixture
            .chain_lock_after(Duration::from_secs(1), transaction)
            .await;
    });

    assert_eq!(sent.attempts.len(), 2);
}

/// Every try is another content, as the same one could be refused as a replay.
#[tokio::test(start_paused = true)]
async fn should_send_again_with_a_higher_fee_increase_until_a_node_knows_the_core_height() {
    const BEHIND_FOR: usize = 3;
    let fixture = Fixture::new().await;
    fixture
        .refuse_what_is_sent(|sent| (sent.attempts.len() < BEHIND_FOR).then(core_height_refusal));
    let started = tokio::time::Instant::now();

    let sent = fixture.sent().await;

    assert_eq!(attempts_of(&sent), [(true, 0), (true, 1), (true, 2)]);
    let waited = started.elapsed();
    let waits = CORE_HEIGHT_CHECK_INTERVAL * 2;
    assert!(
        (waits..waits + CORE_HEIGHT_CHECK_INTERVAL).contains(&waited),
        "{waited:?}"
    );
}

/// The waits before the first attempt and the ones between two attempts are the same few.
#[tokio::test(start_paused = true)]
async fn should_give_up_on_a_core_height_after_210_seconds_however_it_learns_of_it() {
    for checks_before_the_first_attempt in [0, 3] {
        let fixture = Fixture::new().await;
        fixture.refuse_what_is_sent(|_| Some(core_height_refusal()));
        if checks_before_the_first_attempt > 0 {
            fixture.keep_platform_behind_the_proof().await;
        }
        let started = tokio::time::Instant::now();

        let signer = MismatchedStoredKeys::holding_every_key();
        let (error, ()) = tokio::join!(fixture.register(&signer), async {
            let waits = CORE_HEIGHT_CHECK_INTERVAL * checks_before_the_first_attempt;
            tokio::time::sleep(waits.saturating_sub(Duration::from_secs(1))).await;
            fixture.platform.knows_core_up_to(PROOF_HEIGHT);
        });

        let error = error.unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_matches!(&error, PlatformWalletError::Sdk(refusal)
            if as_asset_lock_proof_cl_height_too_low(refusal).is_some(), "{error:?}");
        let sent = fixture.wallet.pending_operation();
        assert_eq!(
            sent.attempts.len() as u32,
            CORE_HEIGHT_CHECKS - checks_before_the_first_attempt
        );
        let waited = started.elapsed();
        assert!(
            (Duration::from_secs(210)..Duration::from_secs(240)).contains(&waited),
            "{waited:?}"
        );
    }
}

/// The call that waited 210 seconds ended with a refusal, which the user is shown. Their next tap
/// signs the registration again at once, after a restart too, though nodes do not refuse a
/// ChainLock proof for its age.
#[tokio::test(start_paused = true)]
async fn should_go_on_right_after_a_call_gave_up_on_a_core_height() {
    for restarted in [false, true] {
        let mut fixture = Fixture::new().await;
        fixture.refuse_what_is_sent(|_| Some(core_height_refusal()));
        let signer = MismatchedStoredKeys::holding_every_key();
        fixture.register(&signer).await.unwrap_err();
        let given_up = fixture.wallet.pending_operation();
        assert_eq!(given_up.attempts.len() as u32, CORE_HEIGHT_CHECKS);
        assert!(given_up
            .attempts
            .iter()
            .all(|attempt| attempt.dispatch == DispatchState::Refused));

        if restarted {
            fixture = Fixture::over(Arc::clone(&fixture.rows)).await;
        }
        fixture.refuse_what_is_sent(|_| None);
        let started = tokio::time::Instant::now();
        let sent = fixture.sent().await;

        assert_eq!(sent.id, given_up.id);
        assert_eq!(sent.attempts.len(), given_up.attempts.len() + 1);
        assert!(started.elapsed() < CORE_HEIGHT_CHECK_INTERVAL);
        // No node is known to have refused this one, so it is left to the network.
        let error = fixture.register(&signer).await.unwrap_err();
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::PendingOperationInProgress { .. }
        );
    }
}

/// Platform charged the lock for the attempt a node refused: another one could be charged too.
#[tokio::test(start_paused = true)]
async fn should_send_nothing_more_once_an_attempt_is_proved_to_have_been_paid_for() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);

    let signer = MismatchedStoredKeys::holding_every_key();
    let (error, ()) = tokio::join!(fixture.register(&signer), async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let charged = usage_tag(&signed(&fixture.wallet.pending_operation()));
        fixture
            .platform
            .proves_lock(fixture.out_point, charged_for(vec![charged]))
            .await;
        fixture.platform.knows_core_up_to(PROOF_HEIGHT);
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        chain_lock(&mut info, transaction);
    });

    assert_holds(&error.unwrap_err(), fixture.out_point);
    let failed = fixture.recorded().remove(0);
    assert_matches!(failed.state, OperationState::FailedPaid { .. });
    assert_eq!(failed.attempts.len(), 1);
}

/// One of two attempts was charged to the lock, and the other may still execute.
#[tokio::test(start_paused = true)]
async fn should_not_sign_again_beside_an_attempt_that_was_paid_for() {
    let fixture = Fixture::new().await;
    let first = usage_tag(&signed(&fixture.sent().await));
    fixture.stall(fixture.wallet.pending_operation().id);
    let sent = fixture.sent().await;
    assert_eq!(sent.attempts.len(), 2);
    fixture.stall(sent.id);
    fixture
        .platform
        .proves_lock(fixture.out_point, charged_for(vec![first]))
        .await;

    let signer = MismatchedStoredKeys::holding_every_key();
    let error = fixture.register(&signer).await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert!(signer.asked().is_empty());
    let kept = fixture.wallet.pending_operation();
    assert_matches!(kept.state, OperationState::AttemptFailedPaid { .. });
    assert_eq!(kept.attempts.len(), 2);
}

/// The wallet does not send its bytes any more, so only another attempt moves it. That one is sent
/// by the wallet itself afterwards, as a first one is.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_stalled_registration_again_when_its_lock_is_resumed() {
    let fixture = Fixture::new().await;
    let stalled = fixture.sent().await;
    fixture.stall(stalled.id);

    let sent = fixture.sent().await;

    assert_eq!(sent.id, stalled.id);
    assert_eq!(attempts_of(&sent), [(true, 0), (true, 1)]);
    assert_eq!(sent.rebroadcasts, 0);
}

/// The user gave up on the registration while its next attempt was being prepared.
#[tokio::test(start_paused = true)]
async fn should_send_nothing_more_once_the_user_gave_up_on_the_registration() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);

    let signer = MismatchedStoredKeys::holding_every_key();
    let (error, ()) = tokio::join!(fixture.register(&signer), async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let sent = fixture.wallet.pending_operation().id;
        let outbox = fixture.wallet.outbox();
        outbox.abandon(fixture.wallet.wallet_id(), sent).unwrap();
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        chain_lock(&mut info, transaction);
    });

    let error = error.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let given_up = fixture.recorded().remove(0);
    assert_eq!(given_up.state, OperationState::Abandoned);
    assert_eq!(given_up.attempts.len(), 1);
}

/// The first attempt was sent, so the call can not say that nothing was.
#[tokio::test(start_paused = true)]
async fn should_say_a_registration_may_have_gone_through_when_its_next_attempt_is_not_signed() {
    let fixture = Fixture::new().await;
    let refused = Arc::new(AtomicUsize::new(0));
    let refusals = Arc::clone(&refused);
    fixture.refuse_what_is_sent(move |_| {
        refusals.fetch_add(1, Ordering::SeqCst);
        Some(core_height_refusal())
    });
    let sent_once = Arc::clone(&refused);
    let signer = ApprovingWhile(move || sent_once.load(Ordering::SeqCst) == 0);

    let error = fixture.register(&signer).await.unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let kept = fixture.wallet.pending_operation();
    assert_eq!(kept.state, OperationState::Dispatched);
    assert_eq!(kept.attempts.len(), 1);
}

/// No higher fee increase is left to tell another attempt from the ones before it.
#[tokio::test(start_paused = true)]
async fn should_answer_with_the_refusal_when_no_other_attempt_can_be_signed() {
    let fixture = Fixture::new().await;
    fixture.refuse_what_is_sent(|_| Some(core_height_refusal()));
    let settings = Some(PutSettings {
        user_fee_increase: Some(UserFeeIncrease::MAX),
        ..Default::default()
    });

    let error = fixture
        .register_from(
            &ScriptedReads::left_to_the_handler(),
            &MismatchedStoredKeys::holding_every_key(),
            settings,
        )
        .await
        .unwrap_err();

    assert_matches!(&error, PlatformWalletError::Sdk(refusal)
        if as_asset_lock_proof_cl_height_too_low(refusal).is_some(), "{error:?}");
    assert_eq!(fixture.wallet.pending_operation().attempts.len(), 1);
}

/// A record of another protocol version is left to the network or to the user, and so is one that
/// is closed, full or was paid for.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_registration_again_only_at_the_same_protocol_version() {
    let fixture = Fixture::new().await;
    let open = fixture.sent().await;
    let latest = PlatformVersion::latest();
    let taken = |change: &dyn Fn(&mut PendingOperation)| {
        let mut record = open.clone();
        change(&mut record);
        takes_another_attempt(&record, latest)
    };

    assert!(taken(&|_| ()));
    assert!(!taken(&|record| record.attempts[0].protocol_version -= 1));
    assert!(!taken(
        &|record| record.attempts = vec![record.attempts[0].clone(); MAX_ATTEMPTS]
    ));
    for state in [
        OperationState::Recorded,
        OperationState::Abandoned,
        OperationState::AttemptFailedPaid {
            height: EXECUTED_AT,
            code: 40207,
        },
    ] {
        assert!(!taken(&|record| record.state = state), "{state:?}");
    }
}

/// A node that took the bytes may still execute them, and a ChainLock proof does not age. One that
/// refused them will not take them later.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_a_registration_that_may_be_about_to_execute_to_the_network() {
    let left_to_the_user = async |instant_send: bool, change: fn(&mut PendingOperation)| {
        let fixture = Fixture::new().await;
        if instant_send {
            fixture.instant_send_lock().await;
        }
        let mut record = fixture.sent().await;
        change(&mut record);
        is_left_to_the_user(&record)
    };
    let admitted = |record: &mut PendingOperation| {
        record.attempts[0].dispatch = DispatchState::Admitted;
    };

    let refused = |record: &mut PendingOperation| {
        record.attempts[0].dispatch = DispatchState::Refused;
    };

    assert!(left_to_the_user(true, |_| ()).await);
    assert!(!left_to_the_user(true, admitted).await);
    assert!(left_to_the_user(true, refused).await);
    assert!(left_to_the_user(false, refused).await);
    assert!(!left_to_the_user(false, |_| ()).await);
    assert!(left_to_the_user(false, |record| record.rebroadcasts = u32::MAX as _).await);
}

/// An open operation this build cannot read, of a kind that it knows and that is no registration,
/// holds no place of one.
#[tokio::test(flavor = "multi_thread")]
async fn should_register_beside_an_unreadable_operation_of_another_kind() {
    let fixture = Fixture::new().await;
    let other = fixture.wallet.outbox().dispatched_for_test(
        fixture.wallet.wallet_id(),
        OperationKind::Probe(Probe {
            attribution: Attribution::Unknown,
            stores: false,
            further_attempts: false,
        }),
        IntentKey::new("another request"),
        vec![],
        vec![1, 2, 3],
    );
    fixture.rows.damage_attempt(other.0);

    let sent = fixture
        .register(&MismatchedStoredKeys::holding_every_key())
        .await
        .unwrap_err();

    assert_eq!(
        sent.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{sent:?}"
    );
}

/// Such a row cannot be given up on, as nothing tells which one it is. It goes with the wallet.
#[tokio::test(start_paused = true)]
async fn should_pay_for_no_lock_beside_an_open_row_that_does_not_say_which_operation_it_is() {
    let watched = Watched::new().await;
    let wallet_id = watched.wallet.wallet_id();
    let earlier = record_a_reclaim_as_sent(&watched.wallet);
    watched.fixture.rows.truncate_body(earlier.0);
    let outbox = watched.wallet.outbox();
    let stages: Arc<Mutex<Vec<Stage>>> = Arc::default();
    let seen = Arc::clone(&stages);
    outbox.on_stage(move |stage| seen.lock().unwrap().push(stage));
    let signer = MismatchedStoredKeys::holding_every_key();

    let (refused, _) = watched.register(a_new_lock(), &signer).await;

    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(refused, PlatformWalletError::PendingOperationStore(_));
    assert!(stages.lock().unwrap().is_empty());
    outbox.operations(wallet_id).unwrap_err();
    outbox.abandon(wallet_id, earlier).unwrap_err();

    outbox.store().purge_wallet(wallet_id).unwrap();
    let (_, sent, _) = watched.register_from_a_new_lock(&signer).await;
    assert_eq!(sent.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// The lock of a registration its user declined to sign is resumed: nothing of the lock is made
/// again, and the registration is recorded over the proof the host already holds.
#[tokio::test(start_paused = true)]
async fn should_resume_an_interrupted_registration_from_the_proof_already_stored() {
    let watched = Watched::new().await;
    let (out_point, declined, left) = watched
        .register_from_a_new_lock(&MismatchedStoredKeys::new(&[0]))
        .await;
    assert_holds(&declined, out_point);
    assert_eq!(left.last().unwrap().stage, Stage::Reserved);

    let (error, left) = watched
        .register(
            resume(out_point),
            &MismatchedStoredKeys::holding_every_key(),
        )
        .await;

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{error:?}"
    );
    assert_eq!(left, left_from_the_proof_on());
}

/// The process stops at each stage of a recorded registration and starts again over the rows the
/// host holds then.
#[tokio::test(flavor = "multi_thread")]
async fn should_finish_by_itself_a_registration_stopped_at_any_stage_once_it_was_dispatched() {
    let killed: Arc<Mutex<Vec<(Stage, MemoryRows)>>> = Arc::default();
    let out_point = {
        let fixture = Fixture::new().await;
        let (rows, copies) = (Arc::clone(&fixture.rows), Arc::clone(&killed));
        fixture.wallet.outbox().on_stage(move |stage| {
            copies.lock().unwrap().push((stage, rows.snapshot()));
        });
        let signer = fixture.signing_while_platform_registers(fixture.keys.clone());
        fixture.register(&signer).await.unwrap();
        fixture.out_point
    };
    let killed = std::mem::take(&mut *killed.lock().unwrap());
    let mut resumed = Vec::new();

    for (stage, rows) in killed {
        let restarted = Fixture::over(Arc::new(rows)).await;
        assert_eq!(restarted.out_point, out_point);
        let sent = matches!(
            stage,
            Stage::DispatchClaimed | Stage::Dispatched | Stage::OutcomeKnown | Stage::Applied
        );
        resumed.push(stage);
        if !sent {
            // Nothing was handed to the network: no record is left, and the lock can be resumed.
            assert!(restarted.recorded().is_empty(), "{stage:?}");
            let signer = restarted.signing_while_platform_registers(restarted.keys.clone());
            let registered = restarted.register(&signer).await.unwrap();
            assert_eq!(registered.value.identity.id(), restarted.identity_id());
            continue;
        }
        restarted
            .platform
            .executes_registration(out_point, restarted.keys.clone())
            .await;

        restarted.look().await;

        assert!(restarted.wallet.open_operations().is_empty(), "{stage:?}");
        assert_eq!(
            restarted.identity_at_the_slot().await,
            Some(restarted.identity_id()),
            "{stage:?}"
        );
        assert_eq!(
            restarted.lock_status().await,
            AssetLockStatus::Consumed,
            "{stage:?}"
        );
        assert_eq!(restarted.recorded().len(), 1, "{stage:?}");
    }
    assert_eq!(resumed.first(), Some(&Stage::LockProved));
    assert_eq!(resumed[1..], Stage::OF_THE_ENGINE);
}

/// Giving up frees the lock for a registration that signs something else: the bytes given up on
/// may still execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_register_from_the_lock_again_after_the_user_gave_up_on_the_first_try() {
    let fixture = Fixture::new().await;
    let given_up = fixture.sent().await;
    fixture
        .wallet
        .outbox()
        .store()
        .abandon(fixture.wallet.wallet_id(), given_up.id, now())
        .unwrap();
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);

    let again = fixture.sent().await;

    assert_ne!(again.id, given_up.id);
    assert_eq!(signed(&again).user_fee_increase(), 1);
}

/// Platform refuses an InstantSend proof for good once the quorum that signed it is gone. A lock
/// charged for a failed registration shows that the proof was taken, so the lock keeps it; once the
/// user gave up on a registration with no outcome, the next one waits for a ChainLock proof.
#[tokio::test(start_paused = true)]
async fn should_not_sign_over_an_instant_send_proof_again_once_the_user_gave_up_on_it() {
    let has_instant_send_proof = |record: &PendingOperation| {
        matches!(
            signed(record).optional_asset_lock_proof(),
            Some(AssetLockProof::Instant(_))
        )
    };
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    let failed = fixture
        .register_from(
            &ScriptedReads::in_block(40207, EXECUTED_AT),
            &MismatchedStoredKeys::holding_every_key(),
            None,
        )
        .await
        .unwrap_err();
    assert_holds(&failed, fixture.out_point);

    let given_up = fixture.sent().await;

    assert!(has_instant_send_proof(&given_up));
    fixture
        .wallet
        .outbox()
        .store()
        .abandon(fixture.wallet.wallet_id(), given_up.id, now())
        .unwrap();

    let (again, ()) = tokio::join!(fixture.sent(), async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(fixture.wallet.open_operations().is_empty());
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        chain_lock(&mut info, transaction);
    });

    assert!(!has_instant_send_proof(&again));
    assert_eq!(signed(&again).user_fee_increase(), 2);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

#[test]
fn should_take_a_chain_lock_proof_for_a_lock_transaction_too_large_to_be_carried() {
    let version = PlatformVersion::latest();
    let max_inputs = usize::from(
        version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .max_asset_lock_transaction_inputs,
    );
    let keys = keys_at(SLOT);
    let fits = |inputs: usize, script_bytes: usize| {
        let input = dashcore::TxIn {
            script_sig: vec![0; script_bytes].into(),
            ..Default::default()
        };
        let output = dashcore::TxOut {
            value: LOCK_DUFFS,
            script_pubkey: Default::default(),
        };
        let mut transaction = fixtures::transaction(3, vec![input; inputs], vec![output.clone()]);
        transaction.special_transaction_payload = Some(
            dashcore::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(
                dashcore::transaction::special_transaction::asset_lock::AssetLockPayload {
                    version: 1,
                    credit_outputs: vec![output],
                },
            ),
        );
        let proof = AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            transaction,
            0,
        ));
        fits_in_a_transition(&proof, &keys, 0, version).unwrap()
    };
    let max_bytes = version.system_limits.max_state_transition_size as usize;

    assert!(fits(1, 107));
    assert!(!fits(max_inputs + 1, 0), "too many inputs");
    assert!(!fits(1, max_bytes), "too large");
}

/// A consensus refusal as the SDK reports one a node answered on arrival, and as it reports one the
/// result wait answered.
fn refusal_on_arrival() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
        duplicate_key_refusal(),
    )))
}

fn refusal_of_the_wait() -> dash_sdk::Error {
    dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(refusal_on_arrival()))
}

/// Only the first node the bytes reached can answer for them. Whoever answers the wait may not hold
/// what another node does.
#[test]
fn should_return_an_unproved_refusal_as_it_is_only_when_it_was_met_on_arrival() {
    let on_arrival = outcome_not_known(SpendAnswer::RefusedOnArrival(refusal_on_arrival()));
    assert_matches!(&on_arrival, PlatformWalletError::Sdk(refusal)
        if carries_consensus_rejection(refusal));

    for reported in [refusal_on_arrival(), refusal_of_the_wait()] {
        let from_the_wait = outcome_not_known(SpendAnswer::Waited(Err(reported)));
        assert_matches!(&from_the_wait, PlatformWalletError::Sdk(error)
            if error.is_state_transition_result_unconfirmed(), "{from_the_wait:?}");
    }
}

/// The attempt that failed is not always the last one, which a node refused for another reason.
#[test]
fn should_not_name_the_refusal_of_another_attempt_as_the_failure() {
    let out_point = OutPoint::new(Txid::from([9; 32]), 0);

    let error = paid_failure(&out_point, EXECUTED_AT, 40210, Some(refusal_on_arrival()));

    assert_holds(&error, out_point);
    assert!(error.to_string().contains("error code 40210"), "{error}");
}

#[test]
fn should_name_the_refusal_a_node_answered_once_the_failure_is_proved() {
    let out_point = OutPoint::new(Txid::from([9; 32]), 0);

    for answered in [refusal_on_arrival(), refusal_of_the_wait()] {
        let code = duplicate_key_refusal().code();
        let error = paid_failure(&out_point, EXECUTED_AT, code, Some(answered));
        assert_holds(&error, out_point);
        assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(refusal)
            if carries_consensus_rejection(refusal), "{error:?}");
    }

    let no_answer = dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
        dash_sdk::Error::Generic("no answer".to_string()),
    ));
    for (answered, code, worded) in [
        (None, 40207, "error code 40207"),
        (Some(no_answer), 40207, "error code 40207"),
        (None, PAID_FAILURE_CODE_NOT_KNOWN, "an unknown error code"),
    ] {
        let error = paid_failure(&out_point, EXECUTED_AT, code, answered);
        assert_holds(&error, out_point);
        assert!(error.to_string().contains(worded), "{error}");
    }
}

/// The mock SDK answers no read, so the identity comes from the proof of the wait alone.
#[tokio::test]
async fn should_hand_back_what_the_wait_established_with_no_other_read() {
    let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    let identity = fixtures::identity(Identifier::from([0xA1; 32]), keys_at(SLOT));
    let created = PartialIdentity {
        id: identity.id(),
        loaded_public_keys: identity.public_keys().clone(),
        balance: Some(identity.balance()),
        revision: Some(0),
        not_found_public_keys: BTreeSet::new(),
    };
    for result in [
        StateTransitionProofResult::VerifiedIdentity(identity.clone()),
        StateTransitionProofResult::VerifiedCreatedIdentity(created),
    ] {
        let waited = SpendAnswer::Waited(Ok(WaitedResult {
            result,
            wait: full_wait(()),
        }));
        // A wait that returned a result is the evidence, whatever showed the landing.
        assert_eq!(
            proved_by_the_wait(&sdk, waited, LandedBy::Handler).await,
            (
                Some(identity.clone()),
                WriteEvidence::waited(WriteStep::IdentityCreate, full_wait(()))
            )
        );
    }

    // Without one, the step names what showed the registration executed: a proved block
    // that holds the registration itself, or only its effect in proved state.
    for (by, reason) in [
        (LandedBy::Hash, AbsentWait::ProvedByLaterRead),
        (LandedBy::Handler, AbsentWait::EffectProvedByLaterRead),
    ] {
        for answer in [
            SpendAnswer::RefusedOnArrival(refusal_on_arrival()),
            SpendAnswer::Waited(Err(refusal_of_the_wait())),
        ] {
            assert_eq!(
                proved_by_the_wait(&sdk, answer, by).await,
                (None, no_wait(reason)),
                "{by:?}"
            );
        }
    }
}

/// The wait proved the registration, and then no node answers: the identity exists, whatever the
/// next read says.
#[tokio::test]
async fn should_return_the_identity_the_wait_proved_when_no_later_read_answers() {
    let fixture = Fixture::new().await;
    let signed = IdentityPublicKeyInCreation::from_enabled_keys(fixture.keys.values()).unwrap();
    let create = AssetLockIdentityCreate {
        out_point: fixture.out_point,
        identity_index: SLOT,
        origin: IdentityCreateOrigin::Registration,
        seed_verified: Default::default(),
    };
    let identity = fixtures::identity(fixture.identity_id(), fixture.keys.clone());

    let registered = fixture
        .wallet
        .landed_registration(
            &create,
            || Ok(signed.clone()),
            EXECUTED_AT,
            Some(identity.clone()),
        )
        .await
        .unwrap();

    assert_eq!(registered.identity, identity);
    assert_eq!(registered.identity_index, SLOT);
    let unread = fixture
        .wallet
        .landed_registration(&create, || Ok(signed), EXECUTED_AT, None)
        .await
        .unwrap_err();
    assert_matches!(unread, PlatformWalletError::IdentityLookupFailed { .. });
}

/// Another installation of the wallet can have updated the identity before the wait's proof, and
/// after this one stored it.
#[tokio::test]
async fn should_return_the_newer_of_the_identity_the_wallet_holds_and_the_one_the_wait_proved() {
    const HELD: u64 = 1;
    let fixture = Fixture::new().await;
    let at_revision = |revision| {
        let mut identity = fixtures::identity(fixture.identity_id(), fixture.keys.clone());
        identity.set_revision(revision);
        identity
    };
    {
        let mut info = fixture.wallet.core().write_info().await.unwrap();
        info.identity_manager
            .add_identity_unstored(at_revision(HELD), SLOT, fixture.wallet.wallet_id())
            .unwrap();
    }
    let create = AssetLockIdentityCreate {
        out_point: fixture.out_point,
        identity_index: SLOT + 1,
        origin: IdentityCreateOrigin::Registration,
        seed_verified: Default::default(),
    };
    for (proved, returned) in [
        (Some(HELD + 1), HELD + 1),
        (Some(HELD - 1), HELD),
        (None, HELD),
    ] {
        let registered = fixture
            .wallet
            .landed_registration(
                &create,
                || panic!("the wallet holds it"),
                EXECUTED_AT,
                proved.map(at_revision),
            )
            .await
            .unwrap();
        assert_eq!(registered.identity, at_revision(returned), "{proved:?}");
        assert_eq!(registered.identity_index, SLOT);
    }
}
