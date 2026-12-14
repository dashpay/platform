use super::*;
use dash_sdk::dpp::data_contract::TokenConfiguration;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::QuorumKeySource;
use std::sync::atomic::Ordering;

fn set(bytes: &[u8]) -> Arc<HashSet<[u8; 32]>> {
    Arc::new(bytes.iter().map(|b| [*b; 32]).collect())
}

#[test]
fn should_reject_a_cache_proved_by_another_sdk() {
    let first = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let other = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let cache = RecordedAnchorCache::new();
    assert!(cache.for_sdk(&first).is_some());
    cache.insert(set(&[1]), cache.stamp(), 10, 100);
    assert!(cache.for_sdk(&other).is_none());
    assert_eq!(cache.for_sdk(&first).unwrap().get(10).unwrap().1, 100);
    drop(first);
    assert!(cache.for_sdk(&other).is_none());
    assert!(cache.get(10).is_none(), "the proving SDK is gone");
}

#[derive(Default)]
struct SwitchingProvider {
    revision: std::sync::atomic::AtomicU64,
    busy: std::sync::atomic::AtomicBool,
}

impl ContextProvider for SwitchingProvider {
    fn get_data_contract(
        &self,
        _: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(None)
    }

    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _: u32,
        _: [u8; 32],
        _: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Ok([0; 48])
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(0)
    }

    fn quorum_source(&self) -> Option<QuorumKeySource> {
        panic!("the cache must not probe source readiness")
    }

    fn policy_revision(&self) -> Option<u64> {
        (!self.busy.load(Ordering::SeqCst)).then(|| self.revision.load(Ordering::SeqCst))
    }
}

fn sdk_with(provider: Arc<SwitchingProvider>) -> Arc<dash_sdk::Sdk> {
    Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_context_provider_arc(provider)
            .build()
            .unwrap(),
    )
}

#[test]
fn should_drop_a_set_verified_before_the_provider_changed_policy() {
    let provider = Arc::new(SwitchingProvider::default());
    let sdk = sdk_with(Arc::clone(&provider));
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(set(&[1]), cache.stamp(), 10, 100);
    assert!(cache.get(10).is_some());

    provider.revision.fetch_add(1, Ordering::SeqCst);

    assert!(cache.get(10).is_none());
}

#[test]
fn should_drop_a_set_verified_by_a_replaced_context_provider() {
    let sdk = sdk_with(Arc::new(SwitchingProvider::default()));
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(set(&[1]), cache.stamp(), 10, 100);

    sdk.set_context_provider(SwitchingProvider::default())
        .unwrap();

    assert!(cache.get(10).is_none());
}

#[test]
fn should_not_store_a_fetch_that_spanned_two_policy_changes() {
    let provider = Arc::new(SwitchingProvider::default());
    let sdk = sdk_with(Arc::clone(&provider));
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    let sent = cache.stamp();

    provider.revision.fetch_add(2, Ordering::SeqCst);
    cache.insert(set(&[1]), sent, 10, 100);
    assert!(cache.get(10).is_none());

    cache.insert(set(&[2]), cache.stamp(), 10, 100);
    assert!(
        cache.get(10).is_some(),
        "a fetch sent after the change is stored"
    );
}

#[test]
fn should_bypass_the_cache_while_the_policy_cannot_be_read() {
    let provider = Arc::new(SwitchingProvider::default());
    let sdk = sdk_with(Arc::clone(&provider));
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(set(&[1]), cache.stamp(), 10, 100);

    provider.busy.store(true, Ordering::SeqCst);
    assert!(cache.get(10).is_none());
    let sent = cache.stamp();
    provider.busy.store(false, Ordering::SeqCst);
    cache.insert(set(&[2]), sent, 10, 100);

    let hit = cache.get(10).expect("the earlier set's policy still holds");
    assert!(hit.0.contains(&[1; 32]) && !hit.0.contains(&[2; 32]));
}

#[test]
fn should_never_cache_against_a_mutex_wrapped_provider() {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_context_provider_arc(Arc::new(Mutex::new(SwitchingProvider::default())))
            .build()
            .unwrap(),
    );
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(set(&[1]), cache.stamp(), 10, 100);
    assert!(cache.get(10).is_none());

    let plain = sdk_with(Arc::new(SwitchingProvider::default()));
    let control = RecordedAnchorCache::new();
    let control = control.for_sdk(&plain).unwrap();
    control.insert(set(&[1]), control.stamp(), 10, 100);
    assert!(control.get(10).is_some());
}

#[test]
fn should_report_reuse_only_with_a_ttl_and_a_readable_policy() {
    let provider = Arc::new(SwitchingProvider::default());
    let sdk = sdk_with(Arc::clone(&provider));
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    assert!(cache.can_reuse());

    provider.busy.store(true, Ordering::SeqCst);
    assert!(!cache.can_reuse(), "the policy cannot be read");
    provider.busy.store(false, Ordering::SeqCst);

    let unreported = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_context_provider_arc(Arc::new(Mutex::new(SwitchingProvider::default())))
            .build()
            .unwrap(),
    );
    let never = RecordedAnchorCache::new();
    assert!(
        !never.for_sdk(&unreported).unwrap().can_reuse(),
        "the provider reports no revision"
    );

    let zero_ttl = RecordedAnchorCache::with_ttl(Duration::ZERO);
    assert!(!zero_ttl.for_sdk(&sdk).unwrap().can_reuse(), "a zero TTL");
}

#[test]
fn should_drop_a_fetch_stamped_before_the_cache_was_bound() {
    let sdk = sdk_with(Arc::new(SwitchingProvider::default()));
    let cache = RecordedAnchorCache::new();
    let sent = cache.stamp();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(set(&[1]), sent, 10, 100);
    assert!(cache.get(10).is_none());
}

#[test]
fn should_cap_a_custom_ttl_at_the_default() {
    let cache = RecordedAnchorCache::with_ttl(Duration::from_secs(3600));
    cache.insert(set(&[1]), FetchStamp::ago(Duration::from_secs(31)), 10, 100);
    assert!(cache.get(10).is_none());
}

#[test]
fn should_return_a_fresh_set_for_the_same_tree_size() {
    let cache = RecordedAnchorCache::new();
    assert!(cache.get(10).is_none(), "an empty cache has nothing");

    cache.insert(set(&[1, 2]), FetchStamp::now(), 10, 100);

    let hit = cache.get(10).expect("fresh set for the pinned tree size");
    assert!(hit.0.contains(&[1; 32]) && hit.0.contains(&[2; 32]));
    assert_eq!(hit.1, 100, "the set retains its own proved height");
}

#[test]
fn should_miss_when_the_tree_grew_since_the_fetch() {
    let cache = RecordedAnchorCache::new();
    cache.insert(set(&[1]), FetchStamp::now(), 10, 100);

    assert!(
        cache.get(11).is_none(),
        "a sync appended after the fetch: the set may lack the newest checkpoint"
    );
}

#[test]
fn should_expire_after_the_ttl() {
    let cache = RecordedAnchorCache::with_ttl(Duration::from_secs(30));
    cache.insert(set(&[1]), FetchStamp::ago(Duration::from_secs(31)), 10, 100);

    assert!(cache.get(10).is_none(), "never used past the TTL");
}

/// The monotonic clock stops while a phone sleeps: a set fetched before
/// hours of sleep reads as seconds old on it. The wall clock must still
/// expire it.
#[test]
fn should_expire_across_device_sleep_by_the_wall_clock() {
    let cache = RecordedAnchorCache::with_ttl(Duration::from_secs(30));
    let slept = FetchStamp {
        monotonic: Instant::now(),
        wall: SystemTime::now() - Duration::from_secs(3 * 60 * 60),
        ..FetchStamp::now()
    };
    cache.insert(set(&[1]), slept, 10, 100);

    assert!(cache.get(10).is_none(), "hours of wall time have passed");
}

/// A wall clock set backwards past the stamp gives no trustworthy age:
/// treat the set as expired rather than as fresh.
#[test]
fn should_expire_when_the_wall_clock_moved_backwards() {
    let cache = RecordedAnchorCache::with_ttl(Duration::from_secs(30));
    let future_wall = FetchStamp {
        monotonic: Instant::now(),
        wall: SystemTime::now() + Duration::from_secs(60 * 60),
        ..FetchStamp::now()
    };
    cache.insert(set(&[1]), future_wall, 10, 100);

    assert!(cache.get(10).is_none());
}

#[test]
fn should_never_hit_with_a_zero_ttl() {
    let cache = RecordedAnchorCache::with_ttl(Duration::ZERO);
    cache.insert(set(&[1]), FetchStamp::now(), 10, 100);

    assert!(cache.get(10).is_none());
}

#[test]
fn should_keep_the_most_recently_sent_fetch() {
    let cache = RecordedAnchorCache::new();
    let now = FetchStamp::now();
    let earlier = FetchStamp::ago(Duration::from_secs(1));

    cache.insert(set(&[2]), now, 10, 100);
    // A slower request sent earlier completes afterwards: it must not
    // overwrite the newer snapshot.
    cache.insert(set(&[1]), earlier, 10, 100);

    let hit = cache.get(10).expect("newer set retained");
    assert!(hit.0.contains(&[2; 32]) && !hit.0.contains(&[1; 32]));
}

#[test]
fn should_drop_the_set_on_invalidate() {
    let cache = RecordedAnchorCache::new();
    cache.insert(set(&[1]), FetchStamp::now(), 10, 100);

    cache.invalidate();

    assert!(cache.get(10).is_none());
}

/// A fetch sent before a failed spend invalidated the cache may return
/// the very anchor that spend had rejected: it must not refill the cache.
#[test]
fn should_drop_a_fetch_sent_before_invalidate() {
    let cache = RecordedAnchorCache::new();
    let in_flight = FetchStamp::now();

    cache.invalidate();
    cache.insert(set(&[1]), in_flight, 10, 100);
    assert!(cache.get(10).is_none(), "stale in-flight fetch dropped");

    std::thread::sleep(Duration::from_millis(1));
    cache.insert(set(&[2]), FetchStamp::now(), 10, 100);
    assert!(cache.get(10).is_some(), "a fetch sent afterwards is kept");
}
