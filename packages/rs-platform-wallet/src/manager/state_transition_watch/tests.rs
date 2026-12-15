use super::*;
use crate::test_support::test_platform_wallet_manager;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_create_transition::v0::DocumentCreateTransitionV0;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dash_sdk::dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dash_sdk::dpp::system_data_contracts::load_system_data_contract;

fn identities(count: u8) -> BTreeSet<Identifier> {
    (0..count).map(|n| Identifier::from([n; 32])).collect()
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

/// Whether a node resolves `filters` against the DashPay contract, as it does before it
/// serves them.
fn resolves(filters: &[(StateTransitionFilter, Covered)]) -> bool {
    let platform_version = PlatformVersion::latest();
    let dashpay = Arc::new(
        load_system_data_contract(SystemDataContract::Dashpay, platform_version)
            .expect("the DashPay contract loads"),
    );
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
    assert_eq!(kinds(&filters), [Covered::DashPay]);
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
    assert_eq!(kinds(&filters), [Covered::DashPay]);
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

#[test]
fn should_put_addresses_after_contact_requests_256_per_filter() {
    let watched = Watched {
        addresses: addresses(300),
        identities: identities(2),
    };
    let filters = watched.filters();
    assert_eq!(
        kinds(&filters),
        [
            Covered::DashPay,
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
            StateTransitionFilter::Documents(_) | StateTransitionFilter::IdentityRecipients(_) => 0,
        })
        .sum();
    assert_eq!(watched_addresses, 300);
    assert!(resolves(&filters));
}

/// Addresses that do not fit the filters left are not watched at all, so platform address
/// sync keeps its own pace rather than missing some of them.
#[test]
fn should_leave_out_addresses_that_do_not_fit_whole() {
    let watched = Watched {
        addresses: addresses((MAX_FILTERS - 1) * MAX_ADDRESSES_PER_FILTER + 1),
        identities: identities(1),
    };
    assert_eq!(kinds(&watched.filters()), [Covered::DashPay]);
    let only_addresses = Watched {
        identities: BTreeSet::new(),
        ..watched
    };
    assert_eq!(only_addresses.filters().len(), MAX_FILTERS);
}

/// Filters that fit the count a node takes can still make a request larger than it
/// decodes: the addresses are then left out whole and the contact requests kept.
#[test]
fn should_leave_out_addresses_beyond_the_request_size() {
    let watched = Watched {
        addresses: addresses(14 * MAX_ADDRESSES_PER_FILTER),
        identities: (0..2400u32)
            .map(|n| {
                let mut id = [0u8; 32];
                id[..4].copy_from_slice(&n.to_be_bytes());
                Identifier::from(id)
            })
            .collect(),
    };
    assert_eq!(
        watched.contact_request_filters().len() + watched.address_filters().len(),
        MAX_FILTERS,
        "the count alone would fit"
    );
    let filters = watched.filters();
    assert_eq!(kinds(&filters), [Covered::DashPay, Covered::DashPay]);
    assert!(fits(&filters));
}

/// Addresses left out for the request size can change without changing what is sent, so
/// the subscription is kept: only a change to the filters sent replaces it.
#[test]
fn should_send_the_same_filters_when_only_left_out_addresses_change() {
    let identities: BTreeSet<Identifier> = (0..2400u32)
        .map(|n| {
            let mut id = [0u8; 32];
            id[..4].copy_from_slice(&n.to_be_bytes());
            Identifier::from(id)
        })
        .collect();
    let before = Watched {
        addresses: addresses(14 * MAX_ADDRESSES_PER_FILTER),
        identities: identities.clone(),
    };
    let after = Watched {
        addresses: addresses(14 * MAX_ADDRESSES_PER_FILTER + 1),
        identities,
    };
    assert_ne!(before, after);
    assert_eq!(before.filters(), after.filters());
}

/// Turning address streaming on or off tells the running watch at once, so it drops a
/// subscription built with the old setting; setting it to what it is tells nothing.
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
    assert!(told().await.is_err(), "unchanged");
    watch.set_stream_platform_addresses(true);
    assert!(told().await.is_ok(), "turned on");
    watch.set_stream_platform_addresses(false);
    assert!(told().await.is_ok(), "turned off");
    let _ = manager.shutdown().await;
}

/// Turning address streaming on or off ends a wait between attempts, so the next attempt
/// uses the new setting at once rather than after the wait.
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

/// A contact request creating a document for `recipient`, signed by another identity.
fn contact_request_to(recipient: Identifier) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([9u8; 32]),
        transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
            DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                    id: Identifier::from([8u8; 32]),
                    identity_contract_nonce: 1,
                    document_type_name: "contactRequest".to_string(),
                    data_contract_id: SystemDataContract::Dashpay.id(),
                }),
                entropy: [0; 32],
                data: [(
                    CONTACT_REQUEST_RECIPIENT.to_string(),
                    Value::from(recipient),
                )]
                .into(),
                prefunded_voting_balance: None,
            }),
        ))],
        ..Default::default()
    }))
}

/// A node's word on which filters a transition matched is not taken: only a transition the
/// watch's own filters match wakes a coordinator.
#[test]
fn should_wake_only_on_matches_checked_here() {
    let platform_version = PlatformVersion::latest();
    let watched = Watched {
        identities: identities(3),
        ..Default::default()
    };
    let (filters, wakes): (Vec<_>, Vec<_>) = watched.filters().into_iter().unzip();
    let resolved = resolve(&filters, platform_version).expect("the filters resolve");

    let to_watched = contact_request_to(Identifier::from([1u8; 32]));
    assert_eq!(
        woken(&resolved, &wakes, &to_watched, platform_version),
        BTreeSet::from([Covered::DashPay])
    );
    let to_another = contact_request_to(Identifier::from([7u8; 32]));
    assert!(woken(&resolved, &wakes, &to_another, platform_version).is_empty());
    let unrelated = StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([1u8; 32]),
            recipient_id: Identifier::from([2u8; 32]),
            amount: 10,
            ..Default::default()
        },
    ));
    assert!(woken(&resolved, &wakes, &unrelated, platform_version).is_empty());
}

/// The wallets' platform addresses are streamed only once turned on: naming them to the
/// nodes reveals more than platform address sync does.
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

/// A wallet's platform addresses are watched while platform address sync runs, and its
/// identities only while DashPay sync runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_read_what_the_running_coordinators_sync() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    assert_eq!(watch.read_watched(false, false).await, Watched::default());
    let watched = watch.read_watched(true, false).await;
    assert!(
        !watched.addresses.is_empty(),
        "the wallet's platform payment account has addresses"
    );
    assert!(watched.identities.is_empty());
    let _ = manager.shutdown().await;
}

/// Covering a coordinator slows its timer, and no longer covering it restores the timer;
/// the watch reports streaming while it covers one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_pace_only_the_coordinators_the_stream_covers() {
    let (manager, _) = test_platform_wallet_manager().await;
    let watch = manager.state_transition_watch();
    let addresses = manager.platform_address_sync_arc();
    let dashpay = manager.dashpay_sync_arc();
    let interval = addresses.interval();

    watch.set_streamed(&BTreeSet::from([Covered::PlatformAddresses]));
    assert!(watch.is_streaming());
    assert_eq!(
        addresses.sync_loop().pace(),
        interval.max(Duration::from_secs(120))
    );
    assert_eq!(dashpay.sync_loop().pace(), dashpay.interval());

    watch.set_streamed(&BTreeSet::new());
    assert!(!watch.is_streaming());
    assert_eq!(addresses.sync_loop().pace(), interval);
    let _ = manager.shutdown().await;
}
