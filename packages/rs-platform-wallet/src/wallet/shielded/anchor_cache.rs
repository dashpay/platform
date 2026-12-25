//! Short-lived cache of Platform's recorded shielded-anchor set.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::ContextProvider;

/// How long a fetched recorded-anchor set may be reused by the spend path.
///
/// At most a few percent of the 1000-block retention window even at one block
/// per second, and the same order as a spend's own proving time, so it does
/// not change which anchors can expire mid-send.
pub const RECORDED_ANCHOR_CACHE_TTL: Duration = Duration::from_secs(30);

/// Recorded-anchor set shared by the spend path. See the module docs.
#[derive(Debug)]
pub struct RecordedAnchorCache {
    ttl: Duration,
    sdk: OnceLock<Weak<dash_sdk::Sdk>>,
    state: Mutex<CacheState>,
}

/// What verifies the SDK's proofs: the installed context provider and its
/// policy revision, which advances on every policy change.
#[derive(Debug, Clone)]
struct ProofPolicy {
    provider: Weak<dyn ContextProvider>,
    revision: u64,
}

impl ProofPolicy {
    fn of(sdk: &dash_sdk::Sdk) -> Option<Self> {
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

/// The policy a set is bound to: its SDK's [`ProofPolicy`], or none for a
/// cache never bound with [`RecordedAnchorCache::for_sdk`].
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

/// When a recorded-anchor request was sent, on two clocks.
#[derive(Debug, Clone)]
pub(crate) struct FetchStamp {
    monotonic: Instant,
    wall: SystemTime,
    policy: Option<PolicyKey>,
}

impl FetchStamp {
    #[cfg(test)]
    pub(crate) fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
            policy: Some(PolicyKey::Unbound),
        }
    }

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
    /// An empty cache with the default [`RECORDED_ANCHOR_CACHE_TTL`].
    pub fn new() -> Self {
        Self::with_ttl(RECORDED_ANCHOR_CACHE_TTL)
    }

    /// An empty cache with a shorter TTL, capped at
    /// [`RECORDED_ANCHOR_CACHE_TTL`].
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl: ttl.min(RECORDED_ANCHOR_CACHE_TTL),
            sdk: OnceLock::new(),
            state: Mutex::new(CacheState::default()),
        }
    }

    /// Bind the cache to `sdk`, whose proofs every cached set must have been
    /// verified by. `None` when it is bound to another SDK.
    pub(crate) fn for_sdk(&self, sdk: &Arc<dash_sdk::Sdk>) -> Option<&Self> {
        let owner = self.sdk.get_or_init(|| Arc::downgrade(sdk));
        owner.ptr_eq(&Arc::downgrade(sdk)).then_some(self)
    }

    fn current_policy(&self) -> Option<PolicyKey> {
        match self.sdk.get() {
            None => Some(PolicyKey::Unbound),
            Some(sdk) => ProofPolicy::of(&*sdk.upgrade()?).map(PolicyKey::Bound),
        }
    }

    pub(crate) fn can_reuse(&self) -> bool {
        !self.ttl.is_zero() && self.current_policy().is_some()
    }

    pub(crate) fn stamp(&self) -> FetchStamp {
        FetchStamp {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
            policy: self.current_policy(),
        }
    }

    pub(crate) fn get(&self, tree_size: u64) -> Option<(Arc<HashSet<[u8; 32]>>, u64)> {
        let policy = self.current_policy()?;
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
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
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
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

    /// Drop any cached set, and any still in flight; the next spend fetches
    /// a fresh one.
    pub fn invalidate(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.entry = None;
        state.invalidated_at = Some(Instant::now());
    }
}

pub(crate) async fn fetch_recorded_anchor_set(
    sdk: &dash_sdk::Sdk,
) -> Result<(HashSet<[u8; 32]>, u64), dash_sdk::Error> {
    let (dash_sdk::query_types::ShieldedAnchors(anchors), metadata) =
        dash_sdk::query_types::ShieldedAnchors::fetch_current_with_metadata(sdk).await?;
    Ok((anchors.into_iter().collect(), metadata.height))
}

#[cfg(test)]
mod tests;
