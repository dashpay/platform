use super::*;
use crate::test_support::fixtures::{identifier, FixtureWallets};
use crate::test_support::scenario::WalletScenario;
use crate::test_support::{test_platform_wallet_manager, P2pqkhStoringTestPersister};
use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact,
};
use crate::wallet::platform_addresses::p2pqkh::DEFAULT_P2PQKH_KEY_TYPE;
use dash_sdk::dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dash_sdk::dpp::identity::{v0::IdentityV0, Identity};
use dash_sdk::dpp::smart_contract::action::{ContractDeposit, SmartContractAction};
use dash_sdk::dpp::{
    state_transition::{
        address_funds_transfer_transition::{
            v0::AddressFundsTransferTransitionV0, AddressFundsTransferTransition,
        },
        batch_transition::{
            batched_transition::{
                document_create_transition::{
                    v0::DocumentCreateTransitionV0, DocumentCreateTransition,
                },
                document_delete_transition::{
                    v0::DocumentDeleteTransitionV0, DocumentDeleteTransition,
                },
                document_replace_transition::{
                    v0::DocumentReplaceTransitionV0, DocumentReplaceTransition,
                },
                document_transition::DocumentTransition,
                BatchedTransition,
            },
            document_base_transition::{v0::DocumentBaseTransitionV0, DocumentBaseTransition},
            BatchTransition, BatchTransitionV1,
        },
        identity_credit_transfer_transition::{
            v0::IdentityCreditTransferTransitionV0, IdentityCreditTransferTransition,
        },
        smart_contract_transition::{v0::SmartContractTransitionV0, SmartContractTransition},
    },
    system_data_contracts::load_system_data_contract,
};
use dash_sdk::platform::address_sync::AddressFunds;

fn identities(count: u8) -> BTreeSet<Identifier> {
    (0..count).map(identifier).collect()
}

fn addresses(count: usize) -> BTreeSet<PlatformAddress> {
    (0..count)
        .map(|n| {
            let mut hash = [0u8; 20];
            hash[..8].copy_from_slice(&(n as u64).to_be_bytes());
            PlatformAddress::P2pkh(hash)
        })
        .collect()
}

fn p2pqkh_addresses(count: usize) -> BTreeSet<PlatformAddress> {
    (0..count)
        .map(|n| {
            let mut hash = [0u8; 32];
            hash[..8].copy_from_slice(&(n as u64).to_be_bytes());
            PlatformAddress::P2pqkh(hash)
        })
        .collect()
}

fn resolves(filters: &[(StateTransitionFilter, Covered)]) -> bool {
    let platform_version = PlatformVersion::latest();
    let dashpay =
        Arc::new(load_system_data_contract(SystemDataContract::Dashpay, platform_version).unwrap());
    let filters = filters.iter().map(|(filter, _)| filter.clone()).collect();
    ResolvedFilters::resolve(
        filters,
        |id| (*id == SystemDataContract::Dashpay.id()).then(|| Arc::clone(&dashpay)),
        platform_version,
    )
    .is_ok()
}

fn kinds(filters: &[(StateTransitionFilter, Covered)]) -> Vec<Covered> {
    filters.iter().map(|(_, covered)| *covered).collect()
}

fn many_identities(count: u32) -> BTreeSet<Identifier> {
    (0..count)
        .map(|n| {
            let mut id = [0u8; 32];
            id[..4].copy_from_slice(&n.to_be_bytes());
            Identifier::from(id)
        })
        .collect()
}

#[test]
fn should_watch_nothing_when_nothing_is_synced() {
    assert!(Watched::default().filters().is_empty());
}

#[test]
fn should_watch_contact_requests_to_one_identity_with_an_equal_clause() {
    let watched = Watched {
        identities: identities(1),
        ..Default::default()
    };
    let filters = watched.filters();
    assert_eq!(kinds(&filters), [Covered::ContactRequests]);
    let StateTransitionFilter::Documents(filter) = &filters[0].0 else {
        panic!("a document filter");
    };
    assert_eq!(filter.data_contract_id, SystemDataContract::Dashpay.id());
    assert_eq!(filter.document_type_name.as_deref(), Some("contactRequest"));
    assert_eq!(filter.actions.len(), 1);
    assert_eq!(
        filter.actions[0].new_document_where[0].operator,
        WhereOperator::Equal
    );
    assert!(resolves(&filters));
}

#[test]
fn should_split_many_identities_into_in_clauses_of_at_most_100() {
    let watched = Watched {
        identities: identities(150),
        ..Default::default()
    };
    let filters = watched.filters();
    assert_eq!(kinds(&filters), [Covered::ContactRequests]);
    let StateTransitionFilter::Documents(filter) = &filters[0].0 else {
        panic!("a document filter");
    };
    let listed: Vec<usize> = filter
        .actions
        .iter()
        .map(|action| match &action.new_document_where[0].value {
            Value::Array(ids) => ids.len(),
            other => panic!("an In clause, not {other:?}"),
        })
        .collect();
    assert_eq!(listed, [100, 50]);
    assert!(resolves(&filters));
}

/// The profile filter names the type and the three actions that change a profile, and nobody:
/// no batch owner and no clause, so it does not show whose profiles the wallets keep.
#[test]
fn should_watch_every_profile_change_without_naming_an_owner() {
    let watched = Watched {
        identities: identities(2),
        contact_profiles: true,
        ..Default::default()
    };
    let filters = watched.filters();
    assert_eq!(
        kinds(&filters),
        [Covered::ContactRequests, Covered::ContactProfiles]
    );
    let StateTransitionFilter::Documents(filter) = &filters[1].0 else {
        panic!("a document filter");
    };
    assert_eq!(filter.data_contract_id, SystemDataContract::Dashpay.id());
    assert_eq!(filter.document_type_name.as_deref(), Some("profile"));
    assert_eq!(filter.batch_owner_id, None);
    assert_eq!(
        filter.actions,
        [
            DocumentActionMatch::new(DocumentAction::Create),
            DocumentActionMatch::new(DocumentAction::Replace),
            DocumentActionMatch::new(DocumentAction::Delete),
        ]
    );
    assert!(resolves(&filters));

    let no_contacts = Watched {
        contact_profiles: false,
        ..watched
    };
    assert_eq!(kinds(&no_contacts.filters()), [Covered::ContactRequests]);
}

#[test]
fn should_put_addresses_after_contact_requests_and_profiles_256_per_filter() {
    let watched = Watched {
        addresses: addresses(300),
        identities: identities(2),
        contact_profiles: true,
        own_identities: BTreeSet::new(),
    };
    let filters = watched.filters();
    assert_eq!(
        kinds(&filters),
        [
            Covered::ContactRequests,
            Covered::ContactProfiles,
            Covered::PlatformAddresses,
            Covered::PlatformAddresses
        ]
    );
    let watched_addresses: usize = filters
        .iter()
        .map(|(filter, _)| match filter {
            StateTransitionFilter::Addresses { addresses, role } => {
                assert_eq!(*role, Role::Any);
                addresses.len()
            }
            StateTransitionFilter::Documents(_) | StateTransitionFilter::Identities { .. } => 0,
        })
        .sum();
    assert_eq!(watched_addresses, 300);
    assert!(resolves(&filters));
}

#[test]
fn should_leave_out_addresses_that_do_not_fit_whole() {
    let watched = Watched {
        addresses: addresses((MAX_FILTERS - 1) * MAX_ADDRESSES_PER_FILTER + 1),
        identities: identities(1),
        contact_profiles: false,
        own_identities: BTreeSet::new(),
    };
    assert_eq!(kinds(&watched.filters()), [Covered::ContactRequests]);
    let only_addresses = Watched {
        identities: BTreeSet::new(),
        ..watched
    };
    assert_eq!(only_addresses.filters().len(), MAX_FILTERS);
}

/// The profile filter takes one of the 16 places before the addresses do.
#[test]
fn should_keep_the_profile_filter_over_addresses_that_no_longer_fit() {
    let fits_without_profiles = Watched {
        addresses: addresses((MAX_FILTERS - 1) * MAX_ADDRESSES_PER_FILTER),
        identities: identities(1),
        contact_profiles: false,
        own_identities: BTreeSet::new(),
    };
    assert_eq!(fits_without_profiles.filters().len(), MAX_FILTERS);
    let with_profiles = Watched {
        contact_profiles: true,
        ..fits_without_profiles
    };
    assert_eq!(
        kinds(&with_profiles.filters()),
        [Covered::ContactRequests, Covered::ContactProfiles]
    );
}

#[test]
fn should_leave_out_addresses_beyond_the_request_size() {
    let watched = Watched {
        addresses: addresses(13 * MAX_ADDRESSES_PER_FILTER),
        identities: many_identities(2400),
        contact_profiles: true,
        own_identities: BTreeSet::new(),
    };
    assert_eq!(
        watched.contact_request_filters().len()
            + watched.contact_profile_filters().len()
            + watched.address_filters().len(),
        MAX_FILTERS
    );
    let filters = watched.filters();
    assert_eq!(
        kinds(&filters),
        [
            Covered::ContactRequests,
            Covered::ContactRequests,
            Covered::ContactProfiles
        ]
    );
    assert!(fits(&filters));
}

/// `P2pqkh` addresses are longer, so the size of the request limits them before the number of
/// filters does. Addresses that do not all fit are not watched, which leaves the platform
/// address timer at its own pace.
#[test]
fn should_watch_post_quantum_addresses_only_when_they_all_fit() {
    let watched = |filters| Watched {
        addresses: p2pqkh_addresses(filters * MAX_ADDRESSES_PER_FILTER),
        ..Default::default()
    };
    let fitting = watched(12).filters();
    assert_eq!(fitting.len(), 12);
    assert!(resolves(&fitting));

    assert!(watched(13).address_filters().len() < MAX_FILTERS);
    assert!(watched(13).filters().is_empty());
}

#[test]
fn should_send_the_same_filters_when_only_left_out_addresses_change() {
    let identities = many_identities(2400);
    let before = Watched {
        addresses: addresses(13 * MAX_ADDRESSES_PER_FILTER),
        identities: identities.clone(),
        contact_profiles: true,
        own_identities: BTreeSet::new(),
    };
    let after = Watched {
        addresses: addresses(13 * MAX_ADDRESSES_PER_FILTER + 1),
        identities,
        contact_profiles: true,
        own_identities: BTreeSet::new(),
    };
    assert_ne!(before, after);
    assert_eq!(before.filters(), after.filters());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_tell_the_watch_when_address_streaming_changes() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    let told = || {
        tokio::time::timeout(
            Duration::from_millis(50),
            watch.stream_addresses_changed.notified(),
        )
    };

    watch.set_stream_platform_addresses(false);
    assert!(told().await.is_err());
    watch.set_stream_platform_addresses(true);
    assert!(told().await.is_ok());
    watch.set_stream_platform_addresses(false);
    assert!(told().await.is_ok());
    let _ = manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_a_wait_when_address_streaming_changes() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    let cancel = CancellationToken::new();
    let waiting = watch.waited_out(&cancel, Duration::from_secs(3600));
    let change = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        watch.set_stream_platform_addresses(true);
    };
    let (cancelled, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(waiting, change)
    })
    .await
    .expect("the change ended the hour's wait");
    assert!(!cancelled);
    let _ = manager.shutdown().await;
}

fn dashpay_base(document_type: &str) -> DocumentBaseTransition {
    DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
        id: identifier(8u8),
        identity_contract_nonce: 1,
        document_type_name: document_type.to_string(),
        data_contract_id: SystemDataContract::Dashpay.id(),
    })
}

fn batch_of(owner_id: Identifier, transition: DocumentTransition) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id,
        transitions: vec![BatchedTransition::Document(transition)],
        ..Default::default()
    }))
}

fn created(
    owner_id: Identifier,
    document_type: &str,
    data: BTreeMap<String, Value>,
) -> StateTransition {
    batch_of(
        owner_id,
        DocumentTransition::Create(DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: dashpay_base(document_type),
            entropy: [0; 32],
            data,
            prefunded_voting_balance: None,
        })),
    )
}

fn contact_request_to(recipient: Identifier) -> StateTransition {
    created(
        identifier(9u8),
        "contactRequest",
        [(
            CONTACT_REQUEST_RECIPIENT.to_string(),
            Value::from(recipient),
        )]
        .into(),
    )
}

fn renamed(name: &str) -> BTreeMap<String, Value> {
    [("displayName".to_string(), Value::Text(name.to_string()))].into()
}

fn profile_replaced_by(owner_id: Identifier, name: &str) -> StateTransition {
    batch_of(
        owner_id,
        DocumentTransition::Replace(DocumentReplaceTransition::V0(DocumentReplaceTransitionV0 {
            base: dashpay_base(PROFILE),
            revision: 2,
            data: renamed(name),
        })),
    )
}

fn profile_deleted_by(owner_id: Identifier) -> StateTransition {
    batch_of(
        owner_id,
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: dashpay_base(PROFILE),
        })),
    )
}

#[test]
fn should_wake_only_on_matches_checked_here() {
    let platform_version = PlatformVersion::latest();
    let watched = Watched {
        identities: identities(3),
        contact_profiles: true,
        ..Default::default()
    };
    let (filters, wakes): (Vec<_>, Vec<_>) = watched.filters().into_iter().unzip();
    let resolved = resolve(&filters, platform_version).unwrap();

    let to_watched = contact_request_to(identifier(1u8));
    assert_eq!(
        woken(&resolved, &wakes, &to_watched, platform_version),
        BTreeSet::from([Covered::ContactRequests])
    );
    let to_another = contact_request_to(identifier(7u8));
    assert!(woken(&resolved, &wakes, &to_another, platform_version).is_empty());
    for profile_change in [
        created(identifier(7u8), PROFILE, renamed("Bob")),
        profile_replaced_by(identifier(7u8), "Bobby"),
        profile_deleted_by(identifier(7u8)),
    ] {
        assert_eq!(
            woken(&resolved, &wakes, &profile_change, platform_version),
            BTreeSet::from([Covered::ContactProfiles]),
            "anyone's profile change is delivered"
        );
    }
    let contact_info = created(identifier(7u8), "contactInfo", BTreeMap::new());
    assert!(woken(&resolved, &wakes, &contact_info, platform_version).is_empty());
    let unrelated = StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: identifier(1u8),
            recipient_id: identifier(2u8),
            amount: 10,
            ..Default::default()
        },
    ));
    assert!(woken(&resolved, &wakes, &unrelated, platform_version).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_stream_platform_addresses_only_when_turned_on() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    assert!(!watch.streams_platform_addresses());
    manager.platform_address_sync_arc().start();
    assert!(watch.watched().await.addresses.is_empty());

    watch.set_stream_platform_addresses(true);
    assert!(!watch.watched().await.addresses.is_empty());
    let _ = manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_read_what_the_running_coordinators_sync() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    assert_eq!(watch.read_watched(false, false).await, Watched::default());
    let watched = watch.read_watched(true, false).await;
    assert!(!watched.addresses.is_empty());
    assert!(watched.identities.is_empty());
    let _ = manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_pace_only_the_coordinators_the_stream_covers() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    let addresses = manager.platform_address_sync_arc();
    let dashpay = manager.dashpay_sync_arc();
    let interval = addresses.interval();

    watch.set_streamed(&BTreeSet::from([Covered::PlatformAddresses]), None);
    assert!(watch.is_streaming());
    assert_eq!(
        addresses.sync_loop().pace(),
        interval.max(Duration::from_secs(120))
    );
    assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());

    watch.stop_streaming();
    assert!(!watch.is_streaming());
    assert_eq!(addresses.sync_loop().pace(), interval);
    let _ = manager.shutdown().await;
}

/// The block a scripted stream that starts live scans first.
const LIVE_START: u64 = 101;

/// A stream the test writes: what each subscribe call is given, and the events of the stream
/// that is open. The watch follows it in place of the SDK's, and takes both coordinators as
/// running without their loops.
pub(super) struct Script {
    state: std::sync::Mutex<ScriptState>,
    /// How many events the watch has taken and acted on.
    handled: tokio::sync::watch::Sender<u64>,
    /// How many subscribe calls were made.
    asked: tokio::sync::watch::Sender<usize>,
}

#[derive(Default)]
struct ScriptState {
    /// What the next subscribe calls are refused with, in order.
    refusals: std::collections::VecDeque<dash_sdk::Error>,
    /// Every subscribe call: its filters and where it asked to start.
    calls: Vec<(Vec<StateTransitionFilter>, Option<u64>)>,
    /// The open stream's events.
    events: Option<tokio::sync::mpsc::UnboundedSender<Result<SubscriptionEvent, dash_sdk::Error>>>,
    sent: u64,
    taken: u64,
    /// The block a stream that starts live scans first, when not [`LIVE_START`].
    live_start: Option<u64>,
}

pub(super) struct ScriptedStream {
    script: Arc<Script>,
    events: tokio::sync::mpsc::UnboundedReceiver<Result<SubscriptionEvent, dash_sdk::Error>>,
    resume_height: u64,
}

impl ScriptedStream {
    pub(super) async fn next(&mut self) -> Result<SubscriptionEvent, dash_sdk::Error> {
        // The watch asks for the next event only once it is done with the ones it took.
        let taken = self.script.state.lock().unwrap().taken;
        self.script.handled.send_replace(taken);
        let Some(event) = self.events.recv().await else {
            return std::future::pending().await;
        };
        self.script.state.lock().unwrap().taken += 1;
        if let Ok(SubscriptionEvent::Checkpoint { block_height }) = &event {
            self.resume_height = block_height + 1;
        }
        event
    }

    pub(super) fn resume_height(&self) -> u64 {
        self.resume_height
    }
}

impl Script {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Default::default(),
            handled: tokio::sync::watch::Sender::new(0),
            asked: tokio::sync::watch::Sender::new(0),
        })
    }

    pub(super) fn subscribe(
        self: &Arc<Self>,
        filters: Vec<StateTransitionFilter>,
        from: Option<u64>,
    ) -> Result<ScriptedStream, dash_sdk::Error> {
        let mut state = self.state.lock().unwrap();
        state.calls.push((filters, from));
        self.asked.send_replace(state.calls.len());
        if let Some(refusal) = state.refusals.pop_front() {
            return Err(refusal);
        }
        let (sender, events) = tokio::sync::mpsc::unbounded_channel();
        state.events = Some(sender);
        Ok(ScriptedStream {
            script: Arc::clone(self),
            events,
            resume_height: from.or(state.live_start).unwrap_or(LIVE_START),
        })
    }

    fn start_live_at(&self, height: u64) {
        self.state.lock().unwrap().live_start = Some(height);
    }

    fn refuse_next(&self, refusal: dash_sdk::Error) {
        self.state.lock().unwrap().refusals.push_back(refusal);
    }

    /// Wait for the `count`th subscribe call, and give where it asked to start.
    async fn asked(&self, count: usize) -> Option<u64> {
        let mut asked = self.asked.subscribe();
        asked.wait_for(|calls| *calls >= count).await.unwrap();
        self.state.lock().unwrap().calls[count - 1].1
    }

    /// Send an event on the open stream, once one is open, and wait until the watch has acted
    /// on it.
    async fn send(&self, event: Result<SubscriptionEvent, dash_sdk::Error>) {
        let sent = self.push(event).await;
        let mut handled = self.handled.subscribe();
        handled.wait_for(|taken| *taken >= sent).await.unwrap();
    }

    /// Send an event on the open stream, once one is open, without waiting for the watch.
    /// Returns how many events were sent so far.
    async fn push(&self, event: Result<SubscriptionEvent, dash_sdk::Error>) -> u64 {
        self.asked(1).await;
        let mut state = self.state.lock().unwrap();
        state.sent += 1;
        let events = state.events.as_ref().expect("a stream is open");
        events.send(event).expect("the watch reads the stream");
        state.sent
    }

    async fn checkpoint(&self, block_height: u64) {
        self.send(Ok(SubscriptionEvent::Checkpoint { block_height }))
            .await;
    }

    async fn deliver(&self, block_height: u64, state_transition: StateTransition) {
        self.send(matched(block_height, state_transition)).await;
    }
}

/// A match of `state_transition` in the block at `block_height`, as the stream gives it.
fn matched(
    block_height: u64,
    state_transition: StateTransition,
) -> Result<SubscriptionEvent, dash_sdk::Error> {
    Ok(SubscriptionEvent::StateTransition(Box::new(
        StateTransitionEvent {
            block_height,
            block_time_ms: 0,
            protocol_version: PlatformVersion::latest().protocol_version,
            state_transition_hash: [0; 32],
            state_transition,
            state_transition_bytes: Vec::new(),
            matched_filters: Vec::new(),
            matched_batch_positions: Vec::new(),
        },
    )))
}

const OWNER: u8 = 0x71;
const CONTACT: u8 = 0x72;
const PENDING_SENDER: u8 = 0x73;
const STRANGER: u8 = 0x74;

/// The block the cached profile of [`CONTACT`] was proved at: the one before [`LIVE_START`].
const CACHED_AT: u64 = LIVE_START - 1;

/// A manager whose one wallet holds the identity [`OWNER`], with [`CONTACT`] as an established
/// contact whose cached profile "Bob" was checked just now and proved at [`CACHED_AT`], and a
/// pending request from [`PENDING_SENDER`], proved then to have no profile. The watch follows
/// the returned script. The mock SDK answers a profile read of the contact with "Bobby", proved
/// at `answer_height`.
struct ContactWatch {
    manager: Arc<crate::PlatformWalletManager<crate::wallet::persister::NoPlatformPersistence>>,
    wallet: Arc<PlatformWallet>,
    script: Arc<Script>,
}

fn named(name: &str) -> Option<DashPayProfile> {
    Some(DashPayProfile {
        display_name: Some(name.to_string()),
        ..Default::default()
    })
}

impl ContactWatch {
    async fn new(answer_height: u64) -> Self {
        use dash_sdk::drive::query::OrderClause;
        use dash_sdk::{platform::DocumentQuery, query_types::Documents};

        let (owner, contact) = (identifier(OWNER), identifier(CONTACT));
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let query = DocumentQuery::new(dashpay_contract().unwrap(), PROFILE)
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![contact.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let answer = Document::V0(DocumentV0 {
            id: identifier(8u8),
            owner_id: contact,
            revision: Some(2),
            properties: renamed("Bobby"),
            ..Default::default()
        });
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(answer.id(), Some(answer))].into()),
            )
            .await
            .unwrap()
            .set_response_height(answer_height);

        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .managing(Identity::V0(IdentityV0 {
                id: owner,
                public_keys: Default::default(),
                balance: 0,
                revision: 0,
            }))
            .build()
            .await;
        {
            let request = |sender, recipient| {
                ContactRequest::new(sender, recipient, 0, 0, 0, vec![7u8; 96], 100, 1)
            };
            let mut wallets = wallet.wallet_manager().write().await;
            let managed = wallets.info_mut(&wallet.wallet_id()).managed_mut(&owner);
            managed.add_established_contact(EstablishedContact::new(
                contact,
                request(owner, contact),
                request(contact, owner),
            ));
            managed
                .add_incoming_contact_request(
                    request(identifier(PENDING_SENDER), owner),
                    wallet.persister(),
                )
                .unwrap();
            let (cache, heights, _) = managed.dashpay_contact_profile_sync_mut();
            for (id, profile) in [(contact, named("Bob")), (identifier(PENDING_SENDER), None)] {
                cache.insert(
                    id,
                    ContactProfileEntry {
                        profile,
                        checked_at_ms: crate::util::now_ms(),
                    },
                );
                heights.insert(id, CACHED_AT);
            }
        }
        let script = Script::new();
        *manager.state_transition_watch().script.lock().unwrap() = Some(Arc::clone(&script));
        Self {
            manager,
            wallet,
            script,
        }
    }

    fn watch(&self) -> &StateTransitionWatch {
        self.manager.state_transition_watch()
    }

    /// Run `steps` while the watch follows the script.
    async fn following<T>(&self, steps: impl std::future::Future<Output = T>) -> T {
        let cancel = CancellationToken::new();
        tokio::select! {
            biased;
            out = steps => out,
            _ = self.watch().follow(&cancel) => panic!("the watch stopped following"),
        }
    }

    /// The wake waiting for the DashPay coordinator, taken: `Some(true)` for a whole pass,
    /// `Some(false)` for only what is due.
    fn dashpay_wake(&self) -> Option<bool> {
        self.manager
            .dashpay_sync()
            .sync_loop()
            .trigger()
            .take_wake_for_test()
    }

    fn profiles_streamed_from(&self) -> Option<u64> {
        self.manager.dashpay_sync().contact_profiles_streamed_from()
    }

    /// The pass a wake for what is due runs.
    async fn due_pass(&self) -> u32 {
        self.manager.dashpay_sync().read_due_now().await
    }

    async fn cached_name(&self) -> Option<String> {
        let wallets = self.wallet.wallet_manager().read().await;
        let dashpay = wallets
            .info(&self.wallet.wallet_id())
            .managed(&identifier(OWNER))
            .dashpay();
        dashpay.contact_profiles[&identifier(CONTACT)]
            .profile
            .as_ref()
            .and_then(|profile| profile.display_name.clone())
    }

    /// The contacts a stream reported as changed and no read has caught up with, and the block
    /// of each change.
    async fn changes(&self) -> BTreeMap<Identifier, u64> {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets
            .info(&self.wallet.wallet_id())
            .managed(&identifier(OWNER))
            .dashpay()
            .contact_profile_changes
            .clone()
    }
}

/// A profile a contact changed is read at once, though its check is a moment old; a
/// stranger's profile change wakes nothing and marks nothing.
#[tokio::test(start_paused = true)]
async fn should_read_a_contact_profile_when_the_stream_reports_its_change() {
    let changed_at = LIVE_START + 20;
    let fixture = ContactWatch::new(changed_at).await;
    fixture
        .following(async {
            let script = &fixture.script;
            assert_eq!(script.asked(1).await, None, "the first stream starts live");
            script.checkpoint(CACHED_AT).await;
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));
            assert_eq!(
                fixture.dashpay_wake(),
                Some(true),
                "a stream that starts to work runs a whole pass"
            );
            assert_eq!(fixture.due_pass().await, 0, "checked a moment ago");
            assert_eq!(fixture.cached_name().await.as_deref(), Some("Bob"));

            let stranger = profile_replaced_by(identifier(STRANGER), "Mallory");
            script.deliver(changed_at - 1, stranger).await;
            assert_eq!(fixture.dashpay_wake(), None);
            let own = profile_replaced_by(identifier(OWNER), "Me");
            script.deliver(changed_at - 1, own).await;
            assert_eq!(
                fixture.dashpay_wake(),
                Some(true),
                "our own profile, changed elsewhere, is read by a whole pass"
            );
            assert!(fixture.changes().await.is_empty(), "it is no contact's");
            assert_eq!(fixture.due_pass().await, 0);

            let contact = profile_replaced_by(identifier(CONTACT), "Bobby");
            script.deliver(changed_at, contact).await;
            assert_eq!(
                fixture.changes().await,
                BTreeMap::from([(identifier(CONTACT), changed_at)])
            );
            assert_eq!(
                fixture.dashpay_wake(),
                Some(false),
                "only the contact-profile sweep is woken"
            );
            assert_eq!(fixture.due_pass().await, 1);
            assert_eq!(fixture.cached_name().await.as_deref(), Some("Bobby"));
            assert!(fixture.changes().await.is_empty());
            assert_eq!(
                fixture.manager.dashpay_sync().last_sync_unix_seconds(),
                None,
                "no whole DashPay pass ran"
            );
        })
        .await;
}

/// A pending sender's profile is kept too, so its change is read; a profile that is deleted
/// is a change as well.
#[tokio::test(start_paused = true)]
async fn should_mark_the_profile_of_a_pending_sender_and_a_deleted_profile() {
    let fixture = ContactWatch::new(LIVE_START).await;
    fixture
        .following(async {
            let script = &fixture.script;
            script.checkpoint(CACHED_AT).await;
            assert_eq!(fixture.dashpay_wake(), Some(true));

            let sender = created(identifier(PENDING_SENDER), PROFILE, renamed("Carol"));
            script.deliver(LIVE_START + 1, sender).await;
            assert_eq!(fixture.dashpay_wake(), Some(false));
            script
                .deliver(LIVE_START + 2, profile_deleted_by(identifier(CONTACT)))
                .await;
            assert_eq!(fixture.dashpay_wake(), Some(false));
            assert_eq!(
                fixture.changes().await,
                BTreeMap::from([
                    (identifier(CONTACT), LIVE_START + 2),
                    (identifier(PENDING_SENDER), LIVE_START + 1),
                ])
            );
        })
        .await;
}

/// A match the node sends again for a change the cached profile was already proved past wakes
/// nothing: the stream delivers at least once.
#[tokio::test(start_paused = true)]
async fn should_not_read_again_for_a_change_the_cached_profile_is_proved_past() {
    let fixture = ContactWatch::new(LIVE_START).await;
    fixture
        .following(async {
            let script = &fixture.script;
            script.checkpoint(CACHED_AT).await;
            assert_eq!(fixture.dashpay_wake(), Some(true));
            let replayed = profile_replaced_by(identifier(CONTACT), "Bob");
            script.deliver(CACHED_AT, replayed).await;
            assert_eq!(fixture.dashpay_wake(), None);
            assert!(fixture.changes().await.is_empty());
        })
        .await;
}

/// During an interruption the profile sweep uses its short window and the DashPay
/// coordinator polls at its normal pace. A stream that starts live again only covers
/// profile changes from its own first block.
#[tokio::test(start_paused = true)]
async fn should_say_profiles_are_streamed_only_while_the_stream_works() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let dashpay = fixture.manager.dashpay_sync();
    let streamed = || dashpay.sync_loop().trigger().is_streamed();
    fixture
        .following(async {
            let script = &fixture.script;
            script.asked(1).await;
            assert_eq!(fixture.profiles_streamed_from(), None, "nothing sent yet");
            assert!(!streamed());

            script.checkpoint(CACHED_AT).await;
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));
            assert_eq!(dashpay.sync_loop().pace(), Duration::from_secs(120));

            script.send(Ok(SubscriptionEvent::Interrupted)).await;
            assert_eq!(fixture.profiles_streamed_from(), None);
            assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());
            script.send(Ok(SubscriptionEvent::Resumed)).await;
            assert_eq!(
                fixture.profiles_streamed_from(),
                Some(LIVE_START),
                "what was committed in between follows, so there is no gap"
            );

            script.checkpoint(LIVE_START + 50).await;
            script.start_live_at(LIVE_START + 60);
            script
                .send(Err(dash_sdk::Error::Generic("ended".to_string())))
                .await;
            assert_eq!(script.asked(2).await, None, "after an error it starts live");
            assert_eq!(fixture.profiles_streamed_from(), None);
            assert!(!streamed());
            script.checkpoint(LIVE_START + 59).await;
            assert_eq!(
                fixture.profiles_streamed_from(),
                Some(LIVE_START + 60),
                "nothing delivered the blocks in between"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn should_keep_polling_while_acting_on_a_match_during_an_interruption() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let dashpay = fixture.manager.dashpay_sync();
    fixture
        .following(async {
            let script = &fixture.script;
            script.checkpoint(LIVE_START + 1).await;
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));

            script.send(Ok(SubscriptionEvent::Interrupted)).await;
            assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());
            assert_eq!(fixture.profiles_streamed_from(), None);

            // A lagging node can supply a match below the checkpoint while replay is stalled.
            let contact = identifier(CONTACT);
            script
                .deliver(LIVE_START, profile_replaced_by(contact, "Bobby"))
                .await;
            assert_eq!(
                fixture.changes().await,
                BTreeMap::from([(contact, LIVE_START)])
            );
            assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());
            assert_eq!(fixture.profiles_streamed_from(), None);
            assert!(!fixture.watch().is_streaming());

            script.send(Ok(SubscriptionEvent::Resumed)).await;
            assert!(fixture.watch().is_streaming());
            assert_eq!(dashpay.sync_loop().pace(), Duration::from_secs(120));
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));
        })
        .await;
}

/// A refused subscription, as below protocol version 16 or by a node that does not take a
/// filter, leaves every sync polling at its normal pace, and is tried again later.
#[tokio::test(start_paused = true)]
async fn should_keep_polling_at_the_normal_pace_when_the_subscription_is_refused() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let dashpay = fixture.manager.dashpay_sync();
    fixture
        .script
        .refuse_next(dash_sdk::Error::Generic("refused".to_string()));
    fixture
        .following(async {
            let script = &fixture.script;
            script.asked(1).await;
            let refused_at = tokio::time::Instant::now();
            assert_eq!(fixture.profiles_streamed_from(), None);
            assert!(!fixture.watch().is_streaming());
            assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());

            script.asked(2).await;
            assert_eq!(refused_at.elapsed(), FIRST_RESUBSCRIBE_DELAY);
            script.checkpoint(CACHED_AT).await;
            assert!(fixture.watch().is_streaming());
        })
        .await;
}

/// A stream opened at the resume height of the one before it, as after a change of what is
/// watched, goes on delivering profile changes without a gap: the block they are streamed from
/// stays the first stream's.
#[tokio::test(start_paused = true)]
async fn should_keep_the_block_profiles_are_streamed_from_across_a_resumed_stream() {
    let fixture = ContactWatch::new(LIVE_START).await;
    fixture
        .following(async {
            let script = &fixture.script;
            script.checkpoint(LIVE_START + 9).await;
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));

            fixture.watch().set_stream_platform_addresses(true);
            assert_eq!(script.asked(2).await, Some(LIVE_START + 10));
            assert_eq!(
                fixture.profiles_streamed_from(),
                None,
                "not proven to work yet"
            );
            script.checkpoint(LIVE_START + 10).await;
            assert_eq!(fixture.profiles_streamed_from(), Some(LIVE_START));
        })
        .await;
}

/// A match waits for the wallet's lock to mark its contact. A shutdown that comes meanwhile
/// ends the watch without waiting for whoever holds the lock.
#[tokio::test(start_paused = true)]
async fn should_stop_on_shutdown_while_a_match_waits_for_a_wallet() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let cancel = CancellationToken::new();
    let steps = async {
        let script = &fixture.script;
        script.checkpoint(CACHED_AT).await;
        let held = fixture.wallet.wallet_manager().write().await;
        let contact = profile_replaced_by(identifier(CONTACT), "Bobby");
        script.push(matched(LIVE_START + 5, contact)).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
        held
    };
    let stopped = tokio::time::timeout(Duration::from_secs(3600), async {
        tokio::join!(fixture.watch().follow(&cancel), steps)
    })
    .await;
    let ((), held) = stopped.expect("the watch stopped while the wallet was locked");
    drop(held);
    assert!(fixture.changes().await.is_empty(), "the mark was given up");
}

// ---- The wallets' own identities ----

fn credit_transfer(from: Identifier, to: Identifier) -> StateTransition {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: from,
            recipient_id: to,
            amount: 10,
            ..Default::default()
        },
    ))
}

fn dpns_document_of(owner_id: Identifier) -> StateTransition {
    batch_of(
        owner_id,
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: identifier(8u8),
                identity_contract_nonce: 1,
                document_type_name: "domain".to_string(),
                data_contract_id: SystemDataContract::DPNS.id(),
            }),
        })),
    )
}

/// A document of an ordinary contract whose creation costs a token.
fn document_paid_in_a_token_by(owner_id: Identifier) -> StateTransition {
    use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v1::DocumentBaseTransitionV1;
    use dash_sdk::dpp::tokens::token_payment_info::{v0::TokenPaymentInfoV0, TokenPaymentInfo};

    batch_of(
        owner_id,
        DocumentTransition::Create(DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: identifier(8u8),
                identity_contract_nonce: 1,
                document_type_name: "note".to_string(),
                data_contract_id: identifier(0x60),
                token_payment_info: Some(TokenPaymentInfo::V0(TokenPaymentInfoV0::default())),
            }),
            entropy: [0; 32],
            data: BTreeMap::new(),
            prefunded_voting_balance: None,
        })),
    )
}

/// Tokens moved from the identity's balance into the token's shielded pool.
fn token_shield_by(owner_id: Identifier) -> StateTransition {
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::token_shield_transition::{
        TokenShieldTransition, TokenShieldTransitionV0,
    };
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;

    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id,
        transitions: vec![BatchedTransition::Token(TokenTransition::Shield(
            TokenShieldTransition::V0(TokenShieldTransitionV0::default()),
        ))],
        ..Default::default()
    }))
}

fn token_burn_by(owner_id: Identifier) -> StateTransition {
    use dash_sdk::dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
    use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
    use dash_sdk::dpp::state_transition::batch_transition::token_burn_transition::{
        TokenBurnTransition, TokenBurnTransitionV0,
    };

    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id,
        transitions: vec![BatchedTransition::Token(TokenTransition::Burn(
            TokenBurnTransition::V0(TokenBurnTransitionV0 {
                base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                    identity_contract_nonce: 1,
                    token_contract_position: 0,
                    data_contract_id: identifier(0x60),
                    token_id: identifier(0x61),
                    using_group_info: None,
                }),
                burn_amount: 1,
                public_note: None,
            }),
        ))],
        ..Default::default()
    }))
}

fn on_a_smart_contract(owner_id: Identifier, action: SmartContractAction) -> StateTransition {
    StateTransition::SmartContract(SmartContractTransition::V0(SmartContractTransitionV0 {
        owner_id,
        data_contract_id: identifier(0x60),
        action,
        identity_contract_nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }))
}

fn own(identity_ids: &[u8]) -> OwnIdentities {
    OwnIdentities::of(
        identity_ids.iter().copied().map(identifier),
        PlatformVersion::latest(),
    )
}

fn reads_of(transition: &StateTransition, identity_ids: &[u8]) -> Reads {
    Reads::of(transition, &own(identity_ids), PlatformVersion::latest())
}

fn balance_of(identity_ids: &[u8]) -> Reads {
    Reads {
        identities: identity_ids
            .iter()
            .map(|id| (identifier(*id), false))
            .collect(),
        ..Default::default()
    }
}

/// The filter names the identities the wallets own, either side, 64 to a filter, after the
/// DashPay filters and before the addresses. An identity a wallet only observes is not named.
#[test]
fn should_watch_what_the_wallets_own_identities_sign_and_are_credited() {
    let watched = Watched {
        identities: identities(3),
        own_identities: identities(2),
        addresses: addresses(1),
        contact_profiles: true,
    };
    let filters = watched.filters();
    assert_eq!(
        kinds(&filters),
        [
            Covered::ContactRequests,
            Covered::ContactProfiles,
            Covered::OwnIdentities,
            Covered::PlatformAddresses,
        ]
    );
    assert_eq!(
        filters[2].0,
        StateTransitionFilter::Identities {
            identity_ids: identities(2).into_iter().collect(),
            role: Role::Any,
        }
    );
    assert!(resolves(&filters));

    let many = Watched {
        own_identities: many_identities(130),
        ..Default::default()
    };
    let sizes: Vec<usize> = many
        .filters()
        .iter()
        .map(|(filter, _)| match filter {
            StateTransitionFilter::Identities { identity_ids, .. } => identity_ids.len(),
            other => panic!("an identity filter, not {other:?}"),
        })
        .collect();
    assert_eq!(sizes, [64, 64, 2]);
}

/// Contact requests and profiles leave room for the filters of 896 own identities, and of fewer
/// when enough others are observed to need a second contact request filter. Own identities that
/// do not all fit are not watched, and are read when the app asks, as without a stream.
/// Addresses come last and take none of that room.
#[test]
fn should_watch_own_identities_only_when_they_all_fit_beside_contact_requests_and_profiles() {
    let watching = |own, observed| {
        kinds(
            &Watched {
                identities: many_identities(own + observed),
                own_identities: many_identities(own),
                addresses: addresses(1),
                contact_profiles: true,
            }
            .filters(),
        )
    };
    assert!(watching(896, 0).contains(&Covered::OwnIdentities));
    assert!(!watching(897, 0).contains(&Covered::OwnIdentities));
    assert!(watching(896, 304).contains(&Covered::OwnIdentities));
    assert!(!watching(896, 305).contains(&Covered::OwnIdentities));
    assert!(watching(832, 305).contains(&Covered::OwnIdentities));
}

/// What each kind of transition asks to be read: always the balance of the identity it
/// involves, and for the one that signed it what that kind changes.
#[test]
fn should_ask_for_what_each_kind_of_transition_may_have_changed() {
    use dash_sdk::dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
    use dash_sdk::dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
    use dash_sdk::dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
    use dash_sdk::dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use dash_sdk::dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dash_sdk::dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dash_sdk::dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

    let me = identifier(OWNER);
    let stranger = identifier(STRANGER);
    let mine = [OWNER];

    assert_eq!(
        reads_of(&credit_transfer(me, stranger), &mine),
        balance_of(&mine),
        "a transfer we signed: only the balance"
    );
    assert_eq!(
        reads_of(&credit_transfer(stranger, me), &mine),
        balance_of(&mine),
        "a transfer to us: only the balance"
    );
    assert_eq!(
        reads_of(&credit_transfer(me, identifier(CONTACT)), &[OWNER, CONTACT]),
        balance_of(&[OWNER, CONTACT]),
        "between two of our identities: both balances"
    );
    assert_eq!(
        reads_of(&credit_transfer(stranger, identifier(CONTACT)), &mine),
        Reads::default(),
        "not ours"
    );
    let top_up =
        StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            identity_id: me,
            ..Default::default()
        }));
    assert_eq!(
        reads_of(&top_up, &mine),
        balance_of(&mine),
        "a top-up says nothing about who paid: only the balance"
    );

    let dashpay = profile_replaced_by(me, "Me");
    assert_eq!(
        reads_of(&dashpay, &mine),
        Reads {
            dashpay: true,
            ..balance_of(&mine)
        }
    );
    assert_eq!(
        reads_of(&dpns_document_of(me), &mine),
        Reads {
            names: true,
            ..balance_of(&mine)
        }
    );
    assert_eq!(
        reads_of(&token_burn_by(me), &mine),
        Reads {
            tokens: BTreeSet::from([me]),
            ..balance_of(&mine)
        }
    );
    assert_eq!(
        reads_of(&document_paid_in_a_token_by(me), &mine),
        Reads {
            tokens: BTreeSet::from([me]),
            ..balance_of(&mine)
        },
        "its cost left the token balance"
    );
    assert_eq!(
        reads_of(&token_shield_by(me), &mine),
        Reads {
            tokens: BTreeSet::from([me]),
            shielded: true,
            ..balance_of(&mine)
        },
        "from the token balance into the token's pool"
    );
    let deposit = SmartContractAction::Deposit(ContractDeposit {
        bucket: "main".to_string(),
        amounts: vec![],
    });
    assert_eq!(
        reads_of(&on_a_smart_contract(me, deposit), &mine),
        Reads {
            tokens: BTreeSet::from([me]),
            ..balance_of(&mine)
        },
        "a contract may take and pay tokens"
    );
    let cancel = SmartContractAction::CancelPendingVersion { version: 2 };
    assert_eq!(
        reads_of(&on_a_smart_contract(me, cancel), &mine),
        balance_of(&mine),
        "about the contract's code: only the balance"
    );
    let with_keys = Reads {
        identities: BTreeMap::from([(me, true)]),
        ..Default::default()
    };
    let update =
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: me,
            ..Default::default()
        }));
    assert_eq!(reads_of(&update, &mine), with_keys);
    let limits = StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
        IdentityKeyLimitsUpdateTransitionV0 {
            identity_id: me,
            ..Default::default()
        },
    ));
    let for_limits = Reads {
        key_limits: true,
        ..with_keys.clone()
    };
    assert_eq!(reads_of(&limits, &mine), for_limits);
    assert_eq!(
        reads_of(&limits, &mine).after_own_result(),
        for_limits,
        "no later read shows raised limits the sender did not store"
    );
    assert_eq!(
        reads_of(&update, &mine).after_own_result(),
        balance_of(&mine),
        "the balance read shows an update by its revision"
    );
    let to_addresses = StateTransition::IdentityCreditTransferToAddresses(
        IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0 {
                identity_id: me,
                ..Default::default()
            },
        ),
    );
    assert_eq!(
        reads_of(&to_addresses, &mine),
        Reads {
            addresses: true,
            ..balance_of(&mine)
        }
    );
    for (sent, what) in [
        (token_burn_by(me), "a token balance"),
        (document_paid_in_a_token_by(me), "a document's cost"),
        (token_shield_by(me), "a token balance and pool"),
        (to_addresses, "the wallets' own Platform addresses"),
    ] {
        let reads = reads_of(&sent, &mine);
        assert_eq!(
            reads.clone().after_own_result(),
            reads,
            "{what}: no send stores it, only a coordinator does"
        );
    }
    assert_eq!(
        reads_of(&dashpay, &mine).after_own_result(),
        balance_of(&mine),
        "the sender stored its document"
    );
    let other_contract = created(me, "contactInfo", BTreeMap::new());
    assert!(reads_of(&other_contract, &mine).dashpay);
}

impl Script {
    /// [`Self::deliver`], of a transition with the id `transition_id`.
    async fn deliver_with_id(
        &self,
        block_height: u64,
        transition_id: [u8; 32],
        state_transition: StateTransition,
    ) {
        let mut event = matched(block_height, state_transition);
        if let Ok(SubscriptionEvent::StateTransition(event)) = &mut event {
            event.state_transition_hash = transition_id;
        }
        self.send(event).await;
    }
}

impl ContactWatch {
    /// Have the watch's first stream work, up to `checkpoint`, and take what it asks for then:
    /// a whole DashPay pass, and our identity read whole at the block before the stream's start.
    async fn open(&self, checkpoint: u64) {
        self.script.checkpoint(checkpoint).await;
        let asked = self.asked();
        assert_eq!(
            asked.identities,
            BTreeMap::from([(identifier(OWNER), (true, LIVE_START - 1))])
        );
        assert_eq!(asked.dashpay, Some(true));
        self.manager.dashpay_sync().forget_identities_marked_due();
    }

    /// What the coordinators were asked for and have not been given yet: the identities
    /// marked as due at the DashPay coordinator, each with whether its keys are, and the wake
    /// waiting at each coordinator (`Some(true)`: a whole pass).
    fn asked(&self) -> Asked {
        let wake = |trigger: &StreamTrigger| trigger.take_wake_for_test();
        Asked {
            identities: self
                .manager
                .dashpay_sync()
                .identities_marked_due()
                .into_iter()
                .map(|(id, read)| (id, (read.keys, read.changed_at)))
                .collect(),
            tokens: self.manager.identity_sync().tokens_marked_due(),
            dashpay: wake(self.manager.dashpay_sync().sync_loop().trigger()),
            tokens_wake: wake(self.manager.identity_sync().sync_loop().trigger()),
            names: wake(self.manager.dpns_sync().sync_loop().trigger()),
            addresses: wake(self.manager.platform_address_sync().sync_loop().trigger()),
        }
    }

    /// The wallet holds a balance of [`OWNER`] proved at `height`, as after its own send.
    async fn holds_balance_proved_at(&self, height: u64) {
        let mut wallets = self.wallet.wallet_manager().write().await;
        wallets
            .info_mut(&self.wallet.wallet_id())
            .managed_mut(&identifier(OWNER))
            .last_updated_balance_block_time = Some(crate::BlockTime::new(height, 0, 0));
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    identities: BTreeMap<Identifier, (bool, u64)>,
    tokens: BTreeMap<Identifier, u64>,
    dashpay: Option<bool>,
    tokens_wake: Option<bool>,
    names: Option<bool>,
    addresses: Option<bool>,
}

const SECOND: Duration = Duration::from_secs(1);

/// What our identity did on another device is read at once: its balance by the DashPay
/// coordinator's due pass, and whatever else the transition names by the coordinator that
/// keeps it. Matches that come before a pass make one read.
#[tokio::test(start_paused = true)]
async fn should_read_what_another_client_did_with_our_identity() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(CACHED_AT).await;

            let sent = credit_transfer(me, identifier(STRANGER));
            script.deliver(LIVE_START + 1, sent.clone()).await;
            script.deliver(LIVE_START + 2, sent).await;
            let received = credit_transfer(identifier(STRANGER), me);
            script.deliver(LIVE_START + 3, received).await;
            assert_eq!(
                fixture.asked(),
                Asked {
                    identities: BTreeMap::from([(me, (false, LIVE_START + 3))]),
                    dashpay: Some(false),
                    ..Default::default()
                },
                "three matches, one read, and no whole DashPay pass"
            );

            script
                .deliver(LIVE_START + 4, profile_replaced_by(me, "Me"))
                .await;
            script.deliver(LIVE_START + 5, dpns_document_of(me)).await;
            script.deliver(LIVE_START + 6, token_burn_by(me)).await;
            assert_eq!(
                fixture.asked(),
                Asked {
                    identities: BTreeMap::from([(me, (false, LIVE_START + 6))]),
                    tokens: BTreeMap::from([(me, LIVE_START + 6)]),
                    dashpay: Some(true),
                    tokens_wake: Some(false),
                    names: Some(true),
                    addresses: None,
                }
            );

            let stranger = credit_transfer(identifier(STRANGER), identifier(CONTACT));
            script.deliver(LIVE_START + 7, stranger).await;
            assert_eq!(fixture.asked().dashpay, None, "not our identity");
        })
        .await;
}

/// A subscription that ends with an error is followed by one that starts live. What our
/// identity did in the blocks between them is read whole, keys included: raised limits of a
/// key show in neither its balance nor its revision.
#[tokio::test(start_paused = true)]
async fn should_read_our_identity_whole_after_blocks_no_stream_delivered() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let ended = || dash_sdk::Error::Generic("ended".to_string());
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(LIVE_START + 9).await;
            fixture.watch().set_stream_platform_addresses(true);
            assert_eq!(script.asked(2).await, Some(LIVE_START + 10));
            script.checkpoint(LIVE_START + 10).await;
            assert!(
                fixture.asked().identities.is_empty(),
                "each stream goes on where the one before stopped"
            );

            // One ends, and the next subscribe is refused: the one after it still starts live.
            script.refuse_next(ended());
            script.start_live_at(LIVE_START + 60);
            script.send(Err(ended())).await;
            assert_eq!(script.asked(4).await, None);
            script.checkpoint(LIVE_START + 60).await;
            let asked = fixture.asked();
            assert_eq!(
                asked.identities,
                BTreeMap::from([(me, (true, LIVE_START + 59))])
            );
            assert_eq!(asked.dashpay, Some(true));

            // A stream that was to go on where the last one stopped is refused.
            script.refuse_next(ended());
            script.start_live_at(LIVE_START + 80);
            fixture.watch().set_stream_platform_addresses(false);
            assert_eq!(script.asked(5).await, Some(LIVE_START + 61));
            assert_eq!(script.asked(6).await, None);
            script.checkpoint(LIVE_START + 80).await;
            assert_eq!(
                fixture.asked().identities,
                BTreeMap::from([(me, (true, LIVE_START + 79))])
            );
        })
        .await;
}

/// A watch that starts does not know what happened before it: one stopped while it waited to
/// subscribe again, or a client that was offline when it first subscribed, leaves blocks no
/// stream delivered. The first stream that opens has our identity read whole.
#[tokio::test(start_paused = true)]
async fn should_read_our_identity_whole_when_a_new_watch_first_gets_a_stream() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let ended = || dash_sdk::Error::Generic("ended".to_string());
    let script = &fixture.script;
    fixture
        .following(async {
            fixture.open(LIVE_START + 9).await;
            script.push(Err(ended())).await;
            tokio::time::sleep(FIRST_RESUBSCRIBE_DELAY - SECOND).await;
        })
        .await;
    assert_eq!(
        fixture.asked().identities,
        BTreeMap::new(),
        "it was stopped"
    );

    script.refuse_next(ended());
    script.start_live_at(LIVE_START + 60);
    fixture
        .following(async {
            assert_eq!(script.asked(3).await, None);
            script.checkpoint(LIVE_START + 60).await;
            assert_eq!(
                fixture.asked().identities,
                BTreeMap::from([(me, (true, LIVE_START + 59))])
            );
        })
        .await;
}

/// The DashPay sync can stop while the stream opens. The read is asked for once, so it stays
/// owed for when the sync runs again.
#[tokio::test]
async fn should_owe_the_whole_read_while_the_dashpay_sync_is_stopped() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    // Without a script the watch asks the coordinators themselves, and none was started.
    *fixture.watch().script.lock().unwrap() = None;
    assert!(!fixture.watch().dashpay_sync_runs());
    fixture
        .watch()
        .read_missed(&BTreeSet::from([me]), LIVE_START);
    let asked = fixture.asked();
    assert_eq!(
        asked.identities,
        BTreeMap::from([(me, (true, LIVE_START - 1))])
    );
    assert_eq!(asked.dashpay, None);
}

/// A transition this wallet sent itself and was given the result of is not read again: once
/// its sender has stored the balance the result proved, nothing is left to read, though the
/// transition was a DashPay document.
#[tokio::test(start_paused = true)]
async fn should_not_read_again_what_this_wallet_sent_and_applied() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let id = [0x51; 32];
    let sdk = fixture.wallet.sdk().clone();
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(CACHED_AT).await;

            let sending = sdk.mock_own_submission(id);
            script
                .deliver_with_id(LIVE_START + 4, id, profile_replaced_by(me, "Me"))
                .await;
            tokio::time::sleep(5 * SECOND).await;
            assert_eq!(fixture.asked(), Asked::default(), "the result is awaited");

            sending.executed();
            tokio::time::sleep(SECOND).await;
            assert_eq!(
                fixture.asked(),
                Asked::default(),
                "the sender has just got the result, however long it waited for it"
            );
            fixture.holds_balance_proved_at(LIVE_START + 4).await;
            tokio::time::sleep(OWN_RESULT_SETTLE + SECOND).await;
            assert_eq!(
                fixture.asked(),
                Asked {
                    identities: BTreeMap::from([(me, (false, LIVE_START + 4))]),
                    dashpay: Some(false),
                    ..Default::default()
                },
                "only the balance is checked: no whole DashPay pass"
            );
            assert_eq!(fixture.due_pass().await, 0);
            assert_eq!(
                fixture.asked(),
                Asked::default(),
                "the wallet holds the balance of that block, so nothing was read"
            );
        })
        .await;
}

/// A match that arrives after the sender was given the result waits only for it to store
/// what the result proved.
#[tokio::test(start_paused = true)]
async fn should_wait_for_the_sender_to_store_a_result_it_already_has() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let id = [0x52; 32];
    fixture.wallet.sdk().mock_own_submission(id).executed();
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(CACHED_AT).await;
            let sent = credit_transfer(me, identifier(STRANGER));
            script.deliver_with_id(LIVE_START + 4, id, sent).await;
            assert_eq!(fixture.asked(), Asked::default());
            tokio::time::sleep(OWN_RESULT_SETTLE + SECOND).await;
            assert_eq!(
                fixture.asked().identities,
                BTreeMap::from([(me, (false, LIVE_START + 4))])
            );
        })
        .await;
}

/// A transition this wallet sent whose outcome it never learned (the wait failed, timed out,
/// or the caller gave up) is news like anyone else's: everything the match names is read, as
/// soon as the wait has ended.
#[tokio::test(start_paused = true)]
async fn should_read_everything_when_the_sender_never_learned_the_outcome() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let id = [0x53; 32];
    let sdk = fixture.wallet.sdk().clone();
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(CACHED_AT).await;

            let waiting = sdk.mock_own_submission(id);
            script
                .deliver_with_id(LIVE_START + 4, id, profile_replaced_by(me, "Me"))
                .await;
            tokio::time::sleep(5 * SECOND).await;
            assert_eq!(fixture.asked(), Asked::default());

            drop(waiting);
            tokio::time::sleep(2 * SECOND).await;
            assert_eq!(
                fixture.asked(),
                Asked {
                    identities: BTreeMap::from([(me, (false, LIVE_START + 4))]),
                    dashpay: Some(true),
                    ..Default::default()
                }
            );
        })
        .await;
}

/// A sender that is still waiting after the grace will not be waited for: everything is read.
/// So is every match that waits when the stream ends.
#[tokio::test(start_paused = true)]
async fn should_not_wait_for_a_sender_longer_than_the_grace_or_past_the_stream() {
    let fixture = ContactWatch::new(LIVE_START).await;
    let me = identifier(OWNER);
    let sdk = fixture.wallet.sdk().clone();
    fixture
        .following(async {
            let script = &fixture.script;
            fixture.open(CACHED_AT).await;
            let whole = Asked {
                identities: BTreeMap::from([(me, (false, LIVE_START + 4))]),
                dashpay: Some(true),
                ..Default::default()
            };

            let _slow = sdk.mock_own_submission([0x54; 32]);
            script
                .deliver_with_id(LIVE_START + 4, [0x54; 32], profile_replaced_by(me, "Me"))
                .await;
            tokio::time::sleep(OWN_WAIT_GRACE - 2 * SECOND).await;
            assert_eq!(fixture.asked(), Asked::default());
            tokio::time::sleep(3 * SECOND).await;
            assert_eq!(fixture.asked(), whole);
            fixture.manager.dashpay_sync().read_due_now().await;

            let _other = sdk.mock_own_submission([0x55; 32]);
            script
                .deliver_with_id(LIVE_START + 4, [0x55; 32], profile_replaced_by(me, "Me"))
                .await;
            script
                .send(Err(dash_sdk::Error::Generic("ended".to_string())))
                .await;
            script.asked(2).await;
            let asked = fixture.asked();
            assert_eq!(
                asked.identities,
                BTreeMap::from([(me, (true, LIVE_START + 4))]),
                "its keys too, as the next stream started live"
            );
            assert_eq!(asked.dashpay, Some(true));
        })
        .await;
}

fn address_transfer_to(recipient: PlatformAddress) -> StateTransition {
    StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
        AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(PlatformAddress::P2pqkh([0xEE; 32]), (1, 5000))]),
            outputs: BTreeMap::from([(recipient, 4000)]),
            ..Default::default()
        },
    ))
}

/// The addresses the `count`th subscribe call named.
async fn addresses_named(script: &Script, count: usize) -> BTreeSet<PlatformAddress> {
    script.asked(count).await;
    let state = script.state.lock().unwrap();
    state.calls[count - 1]
        .0
        .iter()
        .flat_map(|filter| match filter {
            StateTransitionFilter::Addresses { addresses, .. } => addresses.clone(),
            StateTransitionFilter::Documents(_) | StateTransitionFilter::Identities { .. } => {
                Vec::new()
            }
        })
        .collect()
}

/// The stream names the wallet's post-quantum addresses, so a credit to one runs a pass at
/// once. An address derived while it runs joins it at the next look at what the wallets hold.
#[tokio::test(start_paused = true)]
async fn should_run_an_address_pass_on_a_credit_to_a_post_quantum_address() {
    const SEED: [u8; 64] = [7; 64];
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let (manager, wallet) = WalletScenario::on(sdk)
        .seed(SEED)
        .persisting_to(Arc::new(P2pqkhStoringTestPersister))
        .build()
        .await;
    let watch = manager.state_transition_watch();
    let script = Script::new();
    *watch.script.lock().unwrap() = Some(Arc::clone(&script));
    watch.set_stream_platform_addresses(true);

    let platform = wallet.platform();
    let held = platform.p2pqkh_addresses();
    let trigger = watch.address_trigger();
    let steps = async {
        let named = addresses_named(&script, 1).await;
        assert!(named.iter().any(PlatformAddress::is_p2pkh));
        assert!(!held.is_empty());
        assert!(held.iter().all(|record| named.contains(&record.address())));

        script.checkpoint(LIVE_START).await;
        assert!(trigger.is_streamed());
        trigger.take_wake_for_test();
        let paid = held[0];
        script
            .deliver(LIVE_START + 1, address_transfer_to(paid.address()))
            .await;
        assert_eq!(trigger.take_wake_for_test(), Some(true));

        // The first address is used now, so the wallet derives one more.
        platform.p2pqkh_book_mut().apply_proven(
            &paid.hash,
            AddressFunds {
                balance: 4000,
                nonce: 0,
                as_of_height: LIVE_START + 1,
            },
        );
        let derived = platform
            .derive_p2pqkh_addresses(&SEED, DEFAULT_P2PQKH_KEY_TYPE)
            .await
            .unwrap();
        assert_eq!(derived.len(), 1);
        let new = derived[0].address();

        // From where the first stream was, so no block is left out between the two.
        assert_eq!(script.asked(2).await, Some(LIVE_START + 1));
        let named = addresses_named(&script, 2).await;
        assert!(named.contains(&new));
        assert!(!trigger.is_streamed(), "until the new stream works");
        script.checkpoint(LIVE_START + 2).await;
        assert!(trigger.is_streamed());
        trigger.take_wake_for_test();
        script
            .deliver(LIVE_START + 3, address_transfer_to(new))
            .await;
        assert_eq!(trigger.take_wake_for_test(), Some(true));
    };
    let cancel = CancellationToken::new();
    tokio::select! {
        biased;
        () = steps => {}
        () = watch.follow(&cancel) => panic!("the watch stopped following"),
    }
}
