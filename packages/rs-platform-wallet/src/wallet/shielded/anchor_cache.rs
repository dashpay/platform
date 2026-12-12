//! Short-lived cache of Platform's recorded shielded-anchor set.
//!
//! Avoids re-fetching `ShieldedAnchors` before proving on every spend while
//! guaranteeing reuse only when:
//! - the entry is younger than [`RECORDED_ANCHOR_CACHE_TTL`] on both monotonic
//!   and wall clocks (covering device sleep and backwards wall-clock jumps),
//! - the local commitment tree still has the exact leaf count read before the
//!   fetch started, and
//! - the SDK's [`ContextProvider`] identity and `policy_revision` are unchanged
//!   since the request was stamped (providers reporting no revision are never
//!   cached against).
//!
//! The stranded-reservation release pass never reads this cache; it only warms
//! it from its own fresh fetch.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::ContextProvider;
use dash_sdk::query_types::ShieldedAnchors;
use dash_sdk::Sdk;

use crate::util::lock_unpoisoned;

/// Maximum reuse window for a fetched recorded-anchor set.
pub const RECORDED_ANCHOR_CACHE_TTL: Duration = Duration::from_secs(30);

/// Recorded-anchor set shared by the spend path. See module docs.
#[derive(Debug)]
pub struct RecordedAnchorCache {
    ttl: Duration,
    sdk: OnceLock<Weak<Sdk>>,
    state: Mutex<CacheState>,
}

#[derive(Debug, Clone)]
struct ProofPolicy {
    provider: Weak<dyn ContextProvider>,
    revision: u64,
}

impl ProofPolicy {
    fn of(sdk: &Sdk) -> Option<Self> {
        let provider = sdk.context_provider_arc();
        Some(Self {
            revision: provider.policy_revision()?,
            provider: Arc::downgrade(&provider),
        })
    }
}

impl PartialEq for ProofPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.provider.ptr_eq(&other.provider) && self.revision == other.revision
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PolicyKey {
    Unbound,
    Bound(ProofPolicy),
}

#[derive(Debug, Default)]
struct CacheState {
    entry: Option<CachedAnchorSet>,
    invalidated_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct CachedAnchorSet {
    anchors: Arc<HashSet<[u8; 32]>>,
    fetch_started: FetchStamp,
    tree_size: u64,
    height: u64,
    policy: PolicyKey,
}

/// Request start timestamp on both monotonic and wall clocks, paired with the
/// verification policy active when the request was sent.
#[derive(Debug, Clone)]
pub(crate) struct FetchStamp {
    monotonic: Instant,
    wall: SystemTime,
    policy: Option<PolicyKey>,
}

impl FetchStamp {
    /// Stamp a request to an unbound cache, about to be sent.
    #[cfg(test)]
    pub(crate) fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
            policy: Some(PolicyKey::Unbound),
        }
    }

    /// Stamp `age` in the past on both clocks.
    #[cfg(test)]
    pub(crate) fn ago(age: Duration) -> Self {
        Self {
            monotonic: Instant::now()
                .checked_sub(age)
                .expect("monotonic clock is past the requested age"),
            wall: SystemTime::now()
                .checked_sub(age)
                .expect("wall clock is past the requested age"),
            policy: Some(PolicyKey::Unbound),
        }
    }

    fn is_younger_than(&self, ttl: Duration) -> bool {
        self.monotonic.elapsed() < ttl && self.wall.elapsed().is_ok_and(|wall_age| wall_age < ttl)
    }
}

impl Default for RecordedAnchorCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordedAnchorCache {
    /// Empty cache using [`RECORDED_ANCHOR_CACHE_TTL`].
    pub fn new() -> Self {
        Self::with_ttl(RECORDED_ANCHOR_CACHE_TTL)
    }

    /// Empty cache with a custom TTL capped at [`RECORDED_ANCHOR_CACHE_TTL`].
    /// A zero TTL disables reuse.
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl: ttl.min(RECORDED_ANCHOR_CACHE_TTL),
            sdk: OnceLock::new(),
            state: Mutex::new(CacheState::default()),
        }
    }

    /// Bind this cache to `sdk`; returns `None` if already bound to a different SDK.
    pub(crate) fn for_sdk(&self, sdk: &Arc<Sdk>) -> Option<&Self> {
        let owner = self.sdk.get_or_init(|| Arc::downgrade(sdk));
        owner.ptr_eq(&Arc::downgrade(sdk)).then_some(self)
    }

    fn current_policy(&self) -> Option<PolicyKey> {
        match self.sdk.get() {
            None => Some(PolicyKey::Unbound),
            Some(sdk) => {
                let sdk = sdk.upgrade()?;
                ProofPolicy::of(&sdk).map(PolicyKey::Bound)
            }
        }
    }

    /// Whether a cached set could be reused now (non-zero TTL and readable policy).
    pub(crate) fn can_reuse(&self) -> bool {
        !self.ttl.is_zero() && self.current_policy().is_some()
    }

    /// Stamp a request about to be sent.
    pub(crate) fn stamp(&self) -> FetchStamp {
        FetchStamp {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
            policy: self.current_policy(),
        }
    }

    /// Return the cached set if fresh on both clocks, pinned to `tree_size`,
    /// and verified under the current proof policy.
    pub(crate) fn get(&self, tree_size: u64) -> Option<(Arc<HashSet<[u8; 32]>>, u64)> {
        let policy = self.current_policy()?;
        let state = lock_unpoisoned(&self.state);
        state
            .entry
            .as_ref()
            .filter(|e| {
                e.tree_size == tree_size
                    && e.policy == policy
                    && e.fetch_started.is_younger_than(self.ttl)
            })
            .map(|e| (Arc::clone(&e.anchors), e.height))
    }

    /// Store a freshly fetched set unless invalidated, superseded by a newer
    /// request, or invalidated by a proof-policy change since `fetch_started`.
    pub(crate) fn insert(
        &self,
        anchors: Arc<HashSet<[u8; 32]>>,
        fetch_started: FetchStamp,
        tree_size: u64,
        height: u64,
    ) {
        let Some(policy) = fetch_started.policy.clone() else {
            return;
        };
        if self.current_policy().as_ref() != Some(&policy) {
            return;
        }
        let mut state = lock_unpoisoned(&self.state);
        let sent = fetch_started.monotonic;
        if state.invalidated_at.is_some_and(|at| sent <= at)
            || state
                .entry
                .as_ref()
                .is_some_and(|current| current.fetch_started.monotonic > sent)
        {
            return;
        }
        state.entry = Some(CachedAnchorSet {
            anchors,
            fetch_started,
            tree_size,
            height,
            policy,
        });
    }

    /// Drop any cached set and reject any fetch stamped before now.
    pub fn invalidate(&self) {
        let mut state = lock_unpoisoned(&self.state);
        state.entry = None;
        state.invalidated_at = Some(Instant::now());
    }
}

/// Fetch and proof-verify Platform's current recorded anchor set for the credit pool.
pub(crate) async fn fetch_recorded_anchor_set(
    sdk: &Sdk,
) -> Result<(HashSet<[u8; 32]>, u64), dash_sdk::Error> {
    let (ShieldedAnchors(anchors), metadata) =
        ShieldedAnchors::fetch_current_with_metadata(sdk).await?;
    Ok((anchors.into_iter().collect(), metadata.height))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use dash_sdk::dpp::data_contract::TokenConfiguration;
    use dash_sdk::dpp::prelude::{DataContract, Identifier};
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::QuorumKeySource;
    use dash_sdk::SdkBuilder;

    use super::*;

    fn set(bytes: &[u8]) -> Arc<HashSet<[u8; 32]>> {
        Arc::new(bytes.iter().map(|b| [*b; 32]).collect())
    }

    #[derive(Default)]
    struct SwitchingProvider {
        revision: AtomicU64,
        busy: AtomicBool,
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

    fn sdk_with(provider: Arc<dyn ContextProvider>) -> Arc<Sdk> {
        Arc::new(
            SdkBuilder::new_mock()
                .with_context_provider_arc(provider)
                .build()
                .unwrap(),
        )
    }

    #[test]
    fn should_reject_a_cache_proved_by_another_sdk() {
        let first = Arc::new(SdkBuilder::new_mock().build().unwrap());
        let other = Arc::new(SdkBuilder::new_mock().build().unwrap());
        let cache = RecordedAnchorCache::new();
        assert!(cache.for_sdk(&first).is_some());
        cache.insert(set(&[1]), cache.stamp(), 10, 100);
        assert!(cache.for_sdk(&other).is_none());
        assert_eq!(cache.for_sdk(&first).unwrap().get(10).unwrap().1, 100);
        drop(first);
        assert!(cache.for_sdk(&other).is_none());
        assert!(cache.get(10).is_none(), "the proving SDK is gone");
    }

    #[test]
    fn should_enforce_proof_policy_and_provider_identity() {
        // Policy revision change invalidates cached entry.
        let provider = Arc::new(SwitchingProvider::default());
        let sdk = sdk_with(Arc::clone(&provider) as Arc<dyn ContextProvider>);
        let cache = RecordedAnchorCache::new();
        let bound = cache.for_sdk(&sdk).unwrap();
        bound.insert(set(&[1]), bound.stamp(), 10, 100);
        assert!(bound.get(10).is_some());
        provider.revision.fetch_add(1, Ordering::SeqCst);
        assert!(bound.get(10).is_none());

        // Fetch spanning policy changes is dropped; post-change fetch is stored.
        let sent = bound.stamp();
        provider.revision.fetch_add(2, Ordering::SeqCst);
        bound.insert(set(&[1]), sent, 10, 100);
        assert!(bound.get(10).is_none());
        bound.insert(set(&[1]), bound.stamp(), 10, 100);
        assert!(bound.get(10).is_some());

        // Unreadable policy bypasses cache without clobbering earlier entry.
        provider.busy.store(true, Ordering::SeqCst);
        assert!(!bound.can_reuse());
        assert!(bound.get(10).is_none());
        let during_busy = bound.stamp();
        provider.busy.store(false, Ordering::SeqCst);
        assert!(bound.can_reuse());
        bound.insert(set(&[2]), during_busy, 10, 100);
        let hit = bound.get(10).expect("earlier set's policy still holds");
        assert!(hit.0.contains(&[1; 32]) && !hit.0.contains(&[2; 32]));

        // Replaced context provider drops cached entry.
        sdk.set_context_provider(SwitchingProvider::default())
            .unwrap();
        assert!(bound.get(10).is_none());

        // Mutex-wrapped provider (no revision) never caches and reports !can_reuse.
        let unreported = sdk_with(Arc::new(Mutex::new(SwitchingProvider::default())));
        let never = RecordedAnchorCache::new();
        let never_bound = never.for_sdk(&unreported).unwrap();
        assert!(!never_bound.can_reuse());
        never_bound.insert(set(&[1]), never_bound.stamp(), 10, 100);
        assert!(never_bound.get(10).is_none());

        // Fetch stamped before SDK binding is dropped once bound.
        let pre_bind = RecordedAnchorCache::new();
        let pre_stamp = pre_bind.stamp();
        let pre_bound = pre_bind.for_sdk(&sdk).unwrap();
        pre_bound.insert(set(&[1]), pre_stamp, 10, 100);
        assert!(pre_bound.get(10).is_none());

        // Zero TTL disables reuse even with a readable policy.
        let zero_ttl = RecordedAnchorCache::with_ttl(Duration::ZERO);
        assert!(!zero_ttl.for_sdk(&sdk).unwrap().can_reuse());
    }

    #[test]
    fn should_enforce_ttl_tree_size_and_clock_guards() {
        let cache = RecordedAnchorCache::new();
        assert!(cache.get(10).is_none(), "empty cache misses");
        cache.insert(set(&[1, 2]), FetchStamp::now(), 10, 100);
        let hit = cache.get(10).expect("fresh set for pinned tree size");
        assert!(hit.0.contains(&[1; 32]) && hit.0.contains(&[2; 32]));
        assert_eq!(hit.1, 100);
        assert!(cache.get(11).is_none(), "tree growth invalidates entry");

        // Custom TTL capped at default; expired / slept / backwards-clock / zero-TTL all miss.
        let cases = [
            (
                Duration::from_secs(3600),
                FetchStamp::ago(Duration::from_secs(31)),
                "ttl capped at default",
            ),
            (
                Duration::from_secs(30),
                FetchStamp::ago(Duration::from_secs(31)),
                "past ttl",
            ),
            (
                Duration::from_secs(30),
                FetchStamp {
                    monotonic: Instant::now(),
                    wall: SystemTime::now() - Duration::from_secs(3 * 60 * 60),
                    ..FetchStamp::now()
                },
                "device sleep wall clock",
            ),
            (
                Duration::from_secs(30),
                FetchStamp {
                    monotonic: Instant::now(),
                    wall: SystemTime::now() + Duration::from_secs(60 * 60),
                    ..FetchStamp::now()
                },
                "wall clock moved backwards",
            ),
            (Duration::ZERO, FetchStamp::now(), "zero ttl"),
        ];
        for (ttl, stamp, label) in cases {
            let c = RecordedAnchorCache::with_ttl(ttl);
            c.insert(set(&[1]), stamp, 10, 100);
            assert!(c.get(10).is_none(), "{label}");
        }
    }

    #[test]
    fn should_handle_invalidation_and_out_of_order_fetches() {
        let cache = RecordedAnchorCache::new();
        let now = FetchStamp::now();
        let earlier = FetchStamp::ago(Duration::from_secs(1));
        cache.insert(set(&[2]), now, 10, 100);
        cache.insert(set(&[1]), earlier, 10, 100);
        let hit = cache.get(10).expect("newer set retained");
        assert!(hit.0.contains(&[2; 32]) && !hit.0.contains(&[1; 32]));

        let in_flight = FetchStamp::now();
        cache.invalidate();
        assert!(cache.get(10).is_none(), "invalidate drops cached set");
        cache.insert(set(&[1]), in_flight, 10, 100);
        assert!(cache.get(10).is_none(), "stale in-flight fetch dropped");

        std::thread::sleep(Duration::from_millis(1));
        cache.insert(set(&[2]), FetchStamp::now(), 10, 100);
        assert!(cache.get(10).is_some(), "post-invalidate fetch kept");
    }
}
