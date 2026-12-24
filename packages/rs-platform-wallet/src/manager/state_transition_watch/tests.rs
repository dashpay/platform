use super::*;
use crate::test_support::fixtures::{identifier, FixtureWallets};
use crate::test_support::scenario::WalletScenario;
use crate::test_support::test_platform_wallet_manager;
use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact,
};
use dash_sdk::dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dash_sdk::dpp::identity::{v0::IdentityV0, Identity};
use dash_sdk::dpp::{
    state_transition::{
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
    },
    system_data_contracts::load_system_data_contract,
};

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

#[test]
fn should_send_the_same_filters_when_only_left_out_addresses_change() {
    let identities = many_identities(2400);
    let before = Watched {
        addresses: addresses(13 * MAX_ADDRESSES_PER_FILTER),
        identities: identities.clone(),
        contact_profiles: true,
    };
    let after = Watched {
        addresses: addresses(13 * MAX_ADDRESSES_PER_FILTER + 1),
        identities,
        contact_profiles: true,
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
        self.manager
            .dashpay_sync()
            .sync_contact_profiles_now()
            .await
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

/// A profile a contact changed is read at once, though its check is a moment old; anyone
/// else's profile change wakes nothing and marks nothing.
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
            assert_eq!(fixture.dashpay_wake(), None);
            assert!(fixture.changes().await.is_empty());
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

/// While the stream does not work, no stream delivers profile changes, so the sweep polls at
/// its short window, and the DashPay coordinator at its normal pace; a stream that had to start
/// again live delivers them only from its own first block.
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
