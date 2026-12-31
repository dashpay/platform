//! What an identity was paid in its own shielded account: whose address each payment was paid to,
//! payments to an identity found after the bind, and moving the money on.

use std::task::Poll;

use crate::test_support::prelude::*;

use dash_sdk::{
    platform::dashpay::PrivateContactRequestV2,
    query_types::{NoParamQuery, ShieldedAnchors},
    Sdk,
};
use dpp::{
    serialization::PlatformDeserializableTrusted, shielded::SerializedAction,
    state_transition::StateTransition,
};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::PaymentAddress;
use tokio_util::sync::CancellationToken;

use super::{
    cancelled_scan_tests::{chunked_pool_on, note_parts_spending, note_to, tree_path},
    contact_address_tests::unbound_fixture,
    note_selection::{ShieldedSpendAmount, ShieldedSpendKind},
    operations::shielded_actions,
    prover::CachedOrchardProver,
    shielded_identity_account_index,
    viewing_key_bind_tests::{add_identity_at_slot, CapturingPersistence},
    AccountViewingKeys, NetworkShieldedCoordinator, PaidShieldedAddress, ReceivedShieldedPayment,
    ReceivedShieldedPayments, ShieldedNote, ShieldedStore, SubwalletId,
};
use crate::{
    changeset::ShieldedSubwalletStartState,
    wallet::identity::{
        network::{
            master_key_lookup_test_support::{bip32_identity, expect_index_lookups},
            IdentityDiscoveryOptions,
        },
        state::managed_identity::{
            PrivateContactRequestV2Contents, StoredKeyExchange, StoredPrivateContactRequestV2,
            WrappedKeyExchangeSecret,
        },
    },
    ContactRequest, PaymentDelivery,
};

const SLOT: u32 = 2;
const BOB: [u8; 32] = [0x22; 32];
const CAROL: [u8; 32] = [0x33; 32];
const SCANNED_AT: u64 = 77;
/// More than any shielded transfer costs.
const LARGE: u64 = 1_000_000_000_000;

struct Receiver {
    wallet: PlatformWallet,
    seed: [u8; 64],
    id: Identifier,
    coordinator: Arc<NetworkShieldedCoordinator>,
    _persistence: Arc<CapturingPersistence>,
}

impl Receiver {
    /// The wallet of the fixture's seed, bound over a pool that holds `notes`, not scanned yet.
    async fn over(notes: &[ShieldedEncryptedNote]) -> Self {
        let (wallet, seed, id, persistence) = unbound_fixture(16).await;
        let coordinator = coordinator_over(notes).await;
        wallet
            .bind_shielded(&seed[..], &[0], &coordinator)
            .await
            .unwrap();
        Self {
            wallet,
            seed,
            id,
            coordinator,
            _persistence: persistence,
        }
    }

    async fn scan(&self) {
        let summary = self.coordinator.sync(true, &CancellationToken::new()).await;
        assert_eq!(summary.success_count(), 1, "{summary:?}");
    }

    async fn prepare(&self, id: &Identifier) {
        self.wallet
            .prepare_shielded_identity_address(&self.seed[..], id, &self.coordinator)
            .await
            .unwrap();
    }

    async fn with_identity(&self, change: impl FnOnce(&mut crate::ManagedIdentity)) {
        let mut wm = self.wallet.wallet_manager().write().await;
        change(wm.info_mut(&self.wallet.wallet_id()).managed_mut(&self.id));
    }

    async fn received(&self) -> ReceivedShieldedPayments {
        self.wallet
            .received_shielded_payments(&self.coordinator, &self.id)
            .await
            .unwrap()
    }

    async fn balance(&self, account: u32) -> u64 {
        let id = SubwalletId::new(self.wallet.wallet_id(), account);
        let store = self.coordinator.store().read().await;
        store.spendable_balance(id).unwrap()
    }
}

async fn coordinator_over(notes: &[ShieldedEncryptedNote]) -> Arc<NetworkShieldedCoordinator> {
    let sdk = mock_testnet();
    let (sdk, _) = chunked_pool_on(sdk, &[notes.to_vec()], SCANNED_AT).await;
    let path = tree_path();
    let store = fixtures::open_store(&path);
    Arc::new(NetworkShieldedCoordinator::new(
        sdk,
        Network::Testnet,
        path,
        store,
    ))
}

async fn seed_and_owner() -> ([u8; 64], Identifier) {
    let (_, seed, id, _) = unbound_fixture(16).await;
    (seed, id)
}

fn noop() -> WalletPersister {
    WalletPersister::new([0; 32], Arc::new(NoPlatformPersistence))
}

fn account_of(slot: u32) -> u32 {
    shielded_identity_account_index(slot).unwrap()
}

fn views(seed: &[u8; 64], account: u32) -> AccountViewingKeys {
    fixtures::orchard_keys(&seed[..], account).viewing_keys()
}

fn sent(owner: Identifier, to: [u8; 32], account_reference: u32) -> ContactRequest {
    ContactRequest {
        account_reference,
        ..fixtures::request(owner, Identifier::from(to), 1, 1_700_000_000_000)
    }
}

/// The reference a request through a key exchange gives its address at.
fn through_key_exchange(account_reference: u32) -> u64 {
    (1 << 32) | u64::from(account_reference)
}

/// Keeps a key exchange between `owner` and `contact`, and requests in the owner's own direction
/// under it, one for each of `references`.
fn keep_requests_through_key_exchange(
    managed: &mut crate::ManagedIdentity,
    owner: Identifier,
    contact: Identifier,
    references: &[u32],
) {
    let exchange_id = [0xEE; 32];
    let book = managed.key_exchanges_mut();
    book.record(StoredKeyExchange {
        exchange_id,
        initiator_id: owner,
        recipient_id: contact,
        initiator_key_id: 2,
        recipient_key_id: 3,
        bucket: 1,
        position: 0,
        block_height: 5,
        block_time_ms: 5,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
    });
    for (position, account_reference) in (0u8..).zip(references) {
        book.record_private_contact_request_v2(StoredPrivateContactRequestV2 {
            bucket: 1,
            position: u64::from(position),
            initiator_id: owner,
            exchange_id,
            writer_id: owner,
            counter: u64::from(position),
            block_height: 6 + u64::from(position),
            block_time_ms: 6,
            contents: PrivateContactRequestV2Contents::Request(PrivateContactRequestV2 {
                account_reference: *account_reference,
                address_roots: Default::default(),
                account_label: None,
                auto_accept_proof: None,
                shielded_address: None,
            }),
            entry_hash: [position; 32],
            entry_salt: [0; 16],
            payload_hash: [0; 32],
        });
    }
}

fn paid_to(received: &ReceivedShieldedPayments) -> Vec<(PaidShieldedAddress, u64)> {
    received
        .payments
        .iter()
        .map(|payment| (payment.paid_to, payment.credits))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_name_the_contact_each_payment_s_address_was_given_to() {
    let (seed, owner) = seed_and_owner().await;
    let account = views(&seed, account_of(SLOT));
    let owner_bytes = owner.as_bytes();
    let pool = [
        note_to(account.contact_address(owner_bytes, &BOB, 7), LARGE),
        note_to(account.default_address, 11),
        note_to(
            account.contact_address(owner_bytes, &CAROL, through_key_exchange(1)),
            12,
        ),
        note_to(
            account.contact_address(owner_bytes, &CAROL, through_key_exchange(2)),
            13,
        ),
        // The address of a request that a newer one of the same kind took the place of
        note_to(account.contact_address(owner_bytes, &BOB, 6), 14),
        note_to(views(&seed, 0).default_address, 15),
    ];
    let receiver = Receiver::over(&pool).await;
    receiver
        .with_identity(|managed| {
            managed
                .add_sent_contact_request(sent(owner, BOB, 7), &noop())
                .unwrap();
            keep_requests_through_key_exchange(managed, owner, Identifier::from(CAROL), &[1, 2]);
        })
        .await;

    let before = receiver.received().await;
    assert!(!before.is_established, "nothing was scanned");
    assert_eq!(before.payments, vec![]);

    receiver.scan().await;
    let (bob, carol) = (
        PaidShieldedAddress::OfContact(Identifier::from(BOB)),
        PaidShieldedAddress::OfContact(Identifier::from(CAROL)),
    );
    let unproved = receiver.received().await;
    assert!(unproved.is_established);
    assert!(!unproved.is_account_proved);
    assert_eq!(
        paid_to(&unproved),
        vec![(carol, 13), (carol, 12), (bob, LARGE)],
        "without the seed's proof only what a contact's address proves is listed"
    );
    assert_eq!(unproved.unspent_from_contacts, LARGE + 13 + 12);
    assert!(
        !unproved.is_every_contact_known,
        "it is not listed, so nothing else tells of it"
    );
    assert_eq!(
        unproved.movable_credits, 0,
        "whose notes they are is not proved"
    );

    receiver.prepare(&owner).await;
    let received = receiver.received().await;
    assert!(received.is_account_proved);
    assert!(!received.is_every_contact_known);
    assert_eq!(
        paid_to(&received),
        vec![
            (PaidShieldedAddress::OfUnknownContact, 14),
            (carol, 13),
            (carol, 12),
            (PaidShieldedAddress::Other, 11),
            (bob, LARGE),
        ],
        "newest first, and the payment to the ordinary account is not the identity's"
    );
    let from_bob = received.payments.last().unwrap();
    assert_matches!(
        from_bob,
        ReceivedShieldedPayment {
            seen_at_height: SCANNED_AT,
            first_seen_ms: None,
            is_spent: false,
            needs_others_to_spend: false,
            ..
        }
    );
    assert_eq!(from_bob.note_commitment.to_vec(), pool[0].cmx);
    assert!(received.lone_transfer_fee > 14);
    assert_eq!(received.unspent_from_contacts, LARGE + 14 + 13 + 12);
    assert!(received.payments[..4]
        .iter()
        .all(|payment| payment.needs_others_to_spend));
}

/// As after a restart: the payments are restored, and the earlier requests, whose addresses they
/// were paid to, are read later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_know_every_contact_once_the_requests_were_read() {
    let (seed, owner) = seed_and_owner().await;
    let account = views(&seed, account_of(SLOT));
    let earlier = account.contact_address(owner.as_bytes(), &CAROL, through_key_exchange(1));
    let receiver =
        Receiver::over(&[note_to(earlier, 12), note_to(account.default_address, 11)]).await;
    receiver.scan().await;
    let unread = receiver.received().await;
    assert_eq!(unread.payments, vec![]);
    assert!(!unread.is_every_contact_known);

    receiver
        .with_identity(|managed| {
            keep_requests_through_key_exchange(managed, owner, Identifier::from(CAROL), &[1, 2]);
        })
        .await;
    let read = receiver.received().await;
    assert_eq!(
        paid_to(&read),
        vec![(PaidShieldedAddress::OfContact(Identifier::from(CAROL)), 12)]
    );
    assert!(read.is_every_contact_known, "a tip is of no contact");
}

/// A payment that holds exactly the fee leaves nothing to send, and one credit more does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_tell_a_payment_that_cannot_be_spent_alone_as_the_spend_plan_does() {
    let (seed, owner) = seed_and_owner().await;
    let account = views(&seed, account_of(SLOT));
    let fee = super::note_selection::lone_note_transfer_fee(PlatformVersion::latest()).unwrap();
    for (credits, alone) in [(fee, false), (fee + 1, true)] {
        let receiver = Receiver::over(&[note_to(account.default_address, credits)]).await;
        receiver.scan().await;
        receiver.prepare(&owner).await;
        let received = receiver.received().await;
        assert_eq!(received.lone_transfer_fee, fee);
        assert_eq!(received.payments[0].needs_others_to_spend, !alone);
        let plan = receiver
            .wallet
            .shielded_plan_spend(
                &receiver.coordinator,
                account_of(SLOT),
                ShieldedSpendKind::Transfer,
                ShieldedSpendAmount::Sweep,
            )
            .await;
        assert_eq!(plan.is_ok(), alone, "{plan:?}");
        assert_eq!(
            received.movable_credits,
            plan.map_or(0, |plan| plan.amount),
            "what the plan would send"
        );
    }
}

/// Two identities of one wallet: each is given its own payments only, also for one contact both
/// gave an address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_the_payments_of_two_identities_apart() {
    let (seed, owner) = seed_and_owner().await;
    let other = identifier(0x67);
    let pool = [
        note_to(
            views(&seed, account_of(SLOT)).contact_address(owner.as_bytes(), &BOB, 7),
            21,
        ),
        note_to(
            views(&seed, account_of(3)).contact_address(other.as_bytes(), &BOB, 7),
            22,
        ),
    ];
    let receiver = Receiver::over(&pool).await;
    let added = add_identity_at_slot(&receiver.wallet, &receiver.seed[..], 0x67, 3).await;
    assert_eq!(added, other);
    receiver.prepare(&other).await;
    for id in [owner, other] {
        let mut wm = receiver.wallet.wallet_manager().write().await;
        wm.info_mut(&receiver.wallet.wallet_id())
            .managed_mut(&id)
            .add_sent_contact_request(sent(id, BOB, 7), &noop())
            .unwrap();
    }
    receiver.scan().await;
    let bob = PaidShieldedAddress::OfContact(Identifier::from(BOB));
    for (id, credits) in [(owner, 21), (other, 22)] {
        let received = receiver
            .wallet
            .received_shielded_payments(&receiver.coordinator, &id)
            .await
            .unwrap();
        assert_eq!(paid_to(&received), vec![(bob, credits)]);
    }
    assert_matches!(
        receiver
            .wallet
            .received_shielded_payments(&receiver.coordinator, &identifier(0x01))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
}

/// The change of the account's own spend is not a payment, and what was spent is still listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_list_a_spent_payment_and_leave_out_the_change_of_its_spend() {
    let (seed, owner) = seed_and_owner().await;
    let account = views(&seed, account_of(SLOT));
    let probe = Receiver::over(&[note_to(account.default_address, LARGE)]).await;
    probe.scan().await;
    let id = SubwalletId::new(probe.wallet.wallet_id(), account_of(SLOT));
    let paid = probe
        .coordinator
        .store()
        .read()
        .await
        .get_all_notes(id)
        .unwrap()
        .remove(0);

    let payment = ShieldedEncryptedNote {
        cmx: paid.cmx.to_vec(),
        ..note_to(account.default_address, LARGE)
    };
    assert_eq!(payment.cmx, paid.cmx.to_vec());
    let change = note_parts_spending(paid.nullifier, account.default_address, LARGE / 2).0;
    let id_of_change = change.cmx.clone();
    {
        let mut store = probe.coordinator.store().write().await;
        assert!(store.mark_spent(id, &paid.nullifier).unwrap());
        let mut note_data = paid.note_data.clone();
        note_data[43..51].copy_from_slice(&(LARGE / 2).to_le_bytes());
        // Its rho is the nullifier of the note the spend consumed
        note_data[51..83].copy_from_slice(&paid.nullifier);
        store
            .save_note(
                id,
                &ShieldedNote {
                    position: paid.position + 1,
                    ..fixtures::note(
                        id_of_change.try_into().unwrap(),
                        [9; 32],
                        LARGE / 2,
                        note_data,
                    )
                },
            )
            .unwrap();
    }
    probe.prepare(&owner).await;
    let received = probe.received().await;
    assert_eq!(
        paid_to(&received),
        vec![(PaidShieldedAddress::Other, LARGE)]
    );
    assert!(received.payments[0].is_spent);
    assert_eq!(received.unspent_from_contacts, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_wait_for_a_store_that_is_held() {
    let (_, owner) = seed_and_owner().await;
    let receiver = Receiver::over(&[]).await;
    let held = receiver.coordinator.store().write().await;
    let busy = receiver
        .wallet
        .received_shielded_payments_now(&receiver.coordinator, &owner)
        .await;
    assert_matches!(busy, Err(PlatformWalletError::ShieldedBalanceBusy));
    drop(held);
    receiver
        .wallet
        .received_shielded_payments_now(&receiver.coordinator, &owner)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_to_name_who_was_paid_by_a_note_it_cannot_read() {
    let receiver = Receiver::over(&[]).await;
    receiver.scan().await;
    let note = ShieldedNote {
        position: 1,
        cmx: [1; 32],
        nullifier: [1; 32],
        block_height: 1,
        is_spent: false,
        value: LARGE,
        note_data: vec![0xFF; 115],
    };
    let id = SubwalletId::new(receiver.wallet.wallet_id(), account_of(SLOT));
    let mut store = receiver.coordinator.store().write().await;
    store.save_note(id, &note).unwrap();
    drop(store);
    let refused = receiver
        .wallet
        .received_shielded_payments(&receiver.coordinator, &receiver.id)
        .await;
    assert_matches!(refused, Err(PlatformWalletError::ShieldedStoreError(_)));
}

/// An empty list of a removed wallet would read as an account that received nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_list_nothing_for_a_wallet_removed_while_it_is_read() {
    let receiver = Receiver::over(&[]).await;
    receiver.scan().await;
    // The read is past its check of the binding, and waits for the store
    let held = receiver.coordinator.store().write().await;
    let mut read = Box::pin(
        receiver
            .wallet
            .received_shielded_payments(&receiver.coordinator, &receiver.id),
    );
    assert_matches!(futures::poll!(&mut read), Poll::Pending);
    receiver.wallet.mark_shielded_detached();
    drop(held);
    assert_matches!(read.await, Err(PlatformWalletError::WalletNotFound(_)));
}

/// The ways a restored wallet finds an identity.
#[derive(Clone, Copy, Debug)]
enum Search {
    Discovery,
    LoadFromSeed,
    LoadFromResidentWallet,
}

/// A restored wallet binds before it knows its identities. One found later is watched at once, and
/// the next scan finds what was paid to it before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_find_a_payment_to_an_identity_found_after_the_bind() {
    for search in [
        Search::Discovery,
        Search::LoadFromSeed,
        Search::LoadFromResidentWallet,
    ] {
        find_a_payment_after(search).await;
    }
}

async fn find_a_payment_after(search: Search) {
    let (seed, _) = seed_and_owner().await;
    let slot = SLOT + 1;
    let account = account_of(slot);
    let receiver = Receiver::over(&[note_to(views(&seed, account).default_address, LARGE)]).await;
    receiver.scan().await;
    assert_eq!(receiver.balance(account).await, 0);

    let mut sdk: Sdk = receiver.wallet.sdk().clone();
    let found = bip32_identity(&seed, Network::Testnet, slot, 0x71);
    let found_id = found.id();
    for (at, identities) in [
        (slot, vec![(KeyType::ECDSA_SECP256K1, found)]),
        (slot + 1, vec![]),
    ] {
        expect_index_lookups(&mut sdk, &seed, Network::Testnet, at, &identities).await;
    }
    let identities = receiver.wallet.identity();
    let options = IdentityDiscoveryOptions {
        start_index: Some(slot),
        gap_limit: 1,
    };
    let found: Vec<_> = match search {
        Search::Discovery => identities.discover_from_seed(options, &seed).await.unwrap(),
        Search::LoadFromSeed => {
            let loaded = identities.load_identity_by_index_from_seed(slot, &seed);
            loaded.await.unwrap().into_iter().collect()
        }
        Search::LoadFromResidentWallet => {
            let loaded = identities.load_identity_by_index(slot).await;
            loaded.unwrap().into_iter().collect()
        }
    };
    assert_eq!(found.len(), 1, "{search:?}");
    assert_eq!(
        receiver.wallet.shielded_account_indices().await,
        vec![0, account_of(SLOT), account],
        "{search:?}"
    );

    receiver.scan().await;
    assert_eq!(receiver.balance(account).await, LARGE);
    receiver.prepare(&found_id).await;
    let received = receiver
        .wallet
        .received_shielded_payments(&receiver.coordinator, &found_id)
        .await
        .unwrap();
    assert_eq!(
        paid_to(&received),
        vec![(PaidShieldedAddress::Other, LARGE)]
    );
}

/// A wallet with no shielded side gets none by finding an identity.
#[tokio::test]
async fn should_bind_nothing_for_a_found_identity_of_a_wallet_never_bound() {
    let (wallet, seed, _, _persistence) = unbound_fixture(16).await;
    wallet.bind_found_identities(&seed).await.unwrap();
    assert!(!wallet.is_shielded_bound().await);
}

/// A host binds in steps, and can ask its user for the seed between them. A search made meanwhile
/// ends without waiting for that, and the bind takes in what it found.
#[tokio::test]
async fn should_leave_a_found_identity_to_a_bind_that_has_begun() {
    let (wallet, seed, _, _persistence) = unbound_fixture(16).await;
    let coordinator = coordinator_over(&[]).await;
    let _running = wallet.shielded_bind_begun();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        wallet.bind_found_identities(&seed),
    )
    .await
    .expect("the search waits for the bind")
    .unwrap();
    assert!(!wallet.is_shielded_bound().await);

    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(
        wallet.shielded_account_indices().await,
        vec![0, account_of(SLOT)]
    );
}

fn wire_note(action: &SerializedAction) -> ShieldedEncryptedNote {
    ShieldedEncryptedNote {
        cmx: action.cmx.to_vec(),
        nullifier: action.nullifier.to_vec(),
        cv_net: action.cv_net.to_vec(),
        encrypted_note: action.encrypted_note.clone(),
    }
}

/// What a spend of `kind` out of the identity's account built, proved and signed, as the record it
/// saved before it was sent holds it. The mock node does not answer the broadcast, so the wallet
/// keeps the spend as one that may have been sent.
async fn spent_from_identity(
    kind: ShieldedSpendKind,
) -> (Vec<ShieldedEncryptedNote>, Receiver, u64) {
    let (seed, owner) = seed_and_owner().await;
    let account = account_of(SLOT);
    let given: PaymentAddress = views(&seed, account).contact_address(owner.as_bytes(), &BOB, 7);
    let pool = vec![note_to(given, LARGE), note_to(given, LARGE / 2)];
    let receiver = Receiver::over(&pool).await;
    receiver.scan().await;
    let anchor = receiver
        .coordinator
        .store()
        .read()
        .await
        .tree_anchor()
        .unwrap();
    receiver
        .wallet
        .sdk()
        .clone()
        .mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
        .await
        .unwrap();
    receiver
        .wallet
        .sdk()
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();

    let (wallet, coordinator) = (&receiver.wallet, &receiver.coordinator);
    let amount = match kind {
        ShieldedSpendKind::Transfer => ShieldedSpendAmount::Sweep,
        _ => ShieldedSpendAmount::Exact(LARGE / 4),
    };
    let plan = wallet
        .shielded_plan_spend(coordinator, account, kind, amount)
        .await
        .unwrap();
    let prover = CachedOrchardProver::new();
    let result = match kind {
        ShieldedSpendKind::Transfer => {
            let ordinary = wallet.shielded_default_address(0).await.unwrap();
            wallet
                .shielded_transfer_to_with_plan(
                    coordinator,
                    &seed,
                    account,
                    &ordinary,
                    plan.amount,
                    [0; 36],
                    &prover,
                    Some(&plan.digest),
                )
                .await
                .map(drop)
        }
        ShieldedSpendKind::Unshield => {
            let to = PlatformAddress::P2pqkh([9; 32]).to_bech32m_string(Network::Testnet);
            wallet
                .shielded_unshield_to_with_plan(
                    coordinator,
                    &seed,
                    account,
                    &to,
                    plan.amount,
                    &prover,
                    Some(&plan.digest),
                )
                .await
                .map(drop)
        }
        ShieldedSpendKind::Withdrawal { core_fee_per_byte } => {
            let to = dashcore::Address::dummy(Network::Testnet, 1).to_string();
            wallet
                .shielded_withdraw_to_with_plan(
                    coordinator,
                    &seed,
                    account,
                    &to,
                    plan.amount,
                    core_fee_per_byte,
                    &prover,
                    Some(&plan.digest),
                )
                .await
                .map(drop)
        }
        ShieldedSpendKind::IdentityTopUp => unreachable!("not spent here"),
    };
    let error = result.unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "built, proved and handed to the network: {error:?}"
    );
    let records = coordinator
        .store()
        .read()
        .await
        .pending_redrives(SubwalletId::new(wallet.wallet_id(), account))
        .unwrap();
    assert_eq!(records.len(), 1);
    let transition = StateTransition::deserialize_from_bytes_trusted(&records[0].st_bytes).unwrap();
    let mut after = pool;
    after.extend(shielded_actions(&transition).iter().map(wire_note));
    (after, receiver, plan.amount)
}

/// Moving an identity's private balance to the wallet's ordinary shielded account, as far as a test
/// without a network goes: the plan sweeps every payment, the transfer is proved and signed with the
/// identity account's key, and a wallet restored from the same seed that scans the pool after it
/// finds the money in its ordinary account and nothing left in the identity's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_move_an_identity_s_private_balance_to_the_ordinary_account() {
    let (pool, sender, amount) = spent_from_identity(ShieldedSpendKind::Transfer).await;
    let account = account_of(SLOT);
    let fee = LARGE + LARGE / 2 - amount;
    assert!(
        fee > 0 && amount > LARGE,
        "both payments were swept: {amount}"
    );
    assert_eq!(
        sender.balance(account).await,
        0,
        "its notes are held while the transfer may still execute"
    );
    sender.prepare(&sender.id).await;
    let held = sender.received().await;
    assert_eq!(held.movable_credits, 0);
    assert_eq!(
        held.unspent_from_contacts,
        LARGE + LARGE / 2,
        "not seen spent yet"
    );

    let restored = Receiver::over(&pool).await;
    restored.scan().await;
    assert_eq!(restored.balance(0).await, amount);
    assert_eq!(restored.balance(account).await, 0);
    restored.prepare(&restored.id).await;
    let received = restored.received().await;
    assert_eq!(received.payments.len(), 2);
    assert!(received.payments.iter().all(|payment| payment.is_spent));
}

/// As when the app is ended after a move whose answer never came. What the host stored of the scan
/// knows nothing of the move, and an app may have forgotten it: the saved spend alone keeps a second
/// move from paying with the same notes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_offer_nothing_to_move_after_a_restart_while_a_move_may_have_been_sent() {
    let (_, sender, moved) = spent_from_identity(ShieldedSpendKind::Transfer).await;
    assert!(moved > 0, "there was something to move");
    let id = SubwalletId::new(sender.wallet.wallet_id(), account_of(SLOT));
    let path = sender.coordinator.db_path().to_path_buf();
    let scanned = {
        let store = sender.coordinator.store().read().await;
        ShieldedSubwalletStartState {
            notes: store.get_all_notes(id).unwrap(),
            last_synced_index: store.last_synced_note_index(id).unwrap(),
            has_sync_state: true,
            ..Default::default()
        }
    };
    drop(sender);

    let (wallet, seed, owner, persistence) = unbound_fixture(16).await;
    persistence.serve_subwallets(BTreeMap::from([(id, scanned)]));
    let store = fixtures::open_store(&path);
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(mock_testnet()),
        Network::Testnet,
        path,
        store,
    ));
    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
    let restarted = Receiver {
        wallet,
        seed,
        id: owner,
        coordinator,
        _persistence: persistence,
    };
    restarted.prepare(&owner).await;

    let received = restarted.received().await;
    assert!(received.is_established && received.is_account_proved);
    assert_eq!(received.payments.len(), 2);
    assert!(received.payments.iter().all(|payment| !payment.is_spent));
    assert_eq!(received.movable_credits, 0);
    let store = restarted.coordinator.store().read().await;
    assert_eq!(store.spendable_balance(id).unwrap(), 0);
    assert_eq!(
        store.reserved_balance(id).unwrap(),
        LARGE + LARGE / 2,
        "what a page shows beside the balance"
    );
}

/// The same for the two spends that leave the pool: each is built from the identity's own account,
/// and its change comes back there, which is not a payment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_unshield_and_withdraw_out_of_an_identity_s_account() {
    for kind in [
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
    ] {
        let (pool, _sender, amount) = spent_from_identity(kind).await;
        let restored = Receiver::over(&pool).await;
        restored.scan().await;
        let left = restored.balance(account_of(SLOT)).await;
        assert!(
            left < LARGE + LARGE / 2 - amount && left > LARGE / 2,
            "{kind:?} left {left}"
        );
        assert_eq!(restored.balance(0).await, 0);
        restored.prepare(&restored.id).await;
        assert_eq!(restored.received().await.payments.len(), 2, "{kind:?}");
    }
}
