use crate::drive::contract::DataContractFetchInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use moka::ops::compute::Op;
use moka::policy::EvictionPolicy;
use moka::sync::Cache;
use parking_lot::RwLock;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// How many blocks the cache had seen committed when the snapshot was taken.
///
/// A committed-state reader takes one **before** it reads state and hands it back together
/// with the copy it read; [`DataContractCache::insert_committed`] drops the copy if a block
/// was committed in between, because the copy may then predate a rewrite that block made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommittedGeneration(u64);

/// DataContract cache that handles both global and block data.
///
/// Two kinds of reader share this cache, and neither may be served the other's view of a
/// contract:
///
/// * **Block execution** reads through the block transaction, on the single consensus
///   thread. Its reads and rewrites land in the block cache, which is cleared when a block
///   starts ([`Self::clear_block_cache`]) and promoted into the global cache once the block
///   is committed ([`Self::merge_and_clear_block_cache`]).
/// * **Committed-state readers** read with no transaction, concurrently with block
///   execution: the query threads, which populate the global cache with what they read, and
///   `check_tx`, most of whose reads leave the cache alone, while some (its fee estimation)
///   populate the global cache as a query does. Neither writes the block cache.
///
/// CONSENSUS-CRITICAL. Block execution serializes documents and validates transitions
/// against whatever contract definition this cache hands it. If two honest validators
/// resolve the same contract differently while executing the same block, they write
/// different bytes and produce different app hashes. Two mechanisms keep a transactional
/// read from ever resolving to a definition older than the one its transaction holds:
///
/// * [`Self::mark_modified_in_block`]: once the block transaction rewrites a contract, a
///   transactional read of it never falls back to the global cache. The global copy is
///   committed state, which a committed-state reader may legitimately have (re)inserted
///   after the rewrite, and which the transaction has moved past. A block-cache miss for
///   such a contract goes to state through the transaction instead.
/// * [`CommittedGeneration`]: a committed-state copy enters the global cache only if no block
///   was committed between the read that produced it and the insert. Without this, a query
///   thread that read a contract, was descheduled across the block's commit and promotion,
///   and inserted afterwards would clobber the promoted definition with the pre-block one.
///
/// A third keeps a reader from protocol version 15 on from being served what a reader of
/// another protocol version parsed. A contract is parsed under the protocol version of the
/// reader that loaded it, and two versions may parse the same stored contract differently. A
/// committed-state reader reads at the version of the platform state it loaded, which on the
/// first block of a protocol version, and for a reader that loaded it just before the block's
/// state was published, is still the previous version. Every entry records the version that
/// parsed it (`DataContractFetchInfo::parsed_under_protocol_version`), and from protocol
/// version 15 `Drive::get_contract_with_fetch_info` (generation 1) reads through
/// [`Self::get_parsed_under`], which returns only entries parsed under the reader's version.
/// Entries are keyed by contract alone, so a lookup from another version is a miss: the reader
/// reads state as a node with an empty cache does, and replaces the entry with its own parse if
/// it may cache.
///
/// Readers at protocol version 14 and earlier (generation 0) still read through the
/// version-blind [`Self::get`], so a committed-state reader that lags behind an upgrade can be
/// served an entry a later version parsed. No block is affected: block execution reads at the
/// block's version, never behind it. `Drive::get_cached_contract_with_fetch_info` is
/// version-blind as well; read through it only what no parse changes, such as the contract's
/// version.
pub struct DataContractCache {
    global_cache: Cache<[u8; 32], Arc<DataContractFetchInfo>>,
    block_cache: Cache<[u8; 32], Arc<DataContractFetchInfo>>,
    /// Contracts the block transaction rewrote since the block cache was last cleared.
    ///
    /// This is a record of what the transaction changed, not a cache: [`Self::clear`] leaves
    /// it alone. It is reset with the block cache at block start and drained at promotion.
    block_modified: RwLock<HashSet<[u8; 32]>>,
    /// How often a block transaction rewrote a contract, for whoever has to know whether
    /// something did.
    block_rewrites: AtomicU64,
    /// Bumped once per promotion, that is once per committed block.
    committed_generation: AtomicU64,
}

/// How many contracts of ordinary size a contract stands for. The largest ones take tens of
/// megabytes, which follows what building them costs and how many patterns they may come to keep
/// compiled: a few megabytes for each step at most.
fn weight(_: &[u8; 32], fetch_info: &Arc<DataContractFetchInfo>) -> u32 {
    const COST_STEP: Credits = 500_000;
    const PATTERN_STEP: u64 = 4;
    let contract = &fetch_info.contract;
    let cost = contract
        .cost_to_build(PlatformVersion::latest())
        .unwrap_or(Credits::MAX);
    let patterns = contract.count_patterns() as u64;
    let steps = cost
        .div_ceil(COST_STEP)
        .saturating_add(patterns / PATTERN_STEP);
    u32::try_from(steps).unwrap_or(u32::MAX)
}

impl DataContractCache {
    /// Create a new DataContract cache instance. Each capacity is a number of contracts of ordinary
    /// size, see [`weight`]. A full cache drops what was not read for longest: one that went by how
    /// often something is read would turn a new contract away, however much the block goes on
    /// reading it.
    pub fn new(global_cache_max_capacity: u64, block_cache_max_capacity: u64) -> Self {
        let cache = |capacity| {
            Cache::builder()
                .max_capacity(capacity)
                .weigher(weight)
                .eviction_policy(EvictionPolicy::lru())
                .build()
        };
        Self {
            global_cache: cache(global_cache_max_capacity),
            block_cache: cache(block_cache_max_capacity),
            block_modified: RwLock::new(HashSet::new()),
            block_rewrites: AtomicU64::new(0),
            committed_generation: AtomicU64::new(0),
        }
    }

    /// The snapshot a committed-state reader must take **before** reading state, to pass to
    /// [`Self::insert_committed`] with what it read.
    pub fn committed_generation(&self) -> CommittedGeneration {
        CommittedGeneration(self.committed_generation.load(Ordering::SeqCst))
    }

    /// Inserts a contract read or rewritten through the block transaction into the block
    /// cache.
    ///
    /// Only the consensus thread writes the block cache, so its inserts are sequential; the
    /// insert is nevertheless skipped if the block cache already holds the same contract at
    /// a strictly higher version, as defense in depth. Contract versions increase strictly
    /// monotonically (the update transition enforces `new == old + 1`, token configuration
    /// updates and system contract migrations bump the version), so a lower version is never
    /// fresh information. Same-version inserts overwrite: generation 0 of
    /// `Drive::get_contract_with_fetch_info` re-inserts an identical contract with the fee it
    /// calculated on a cache hit.
    pub fn insert_block(&self, fetch_info: Arc<DataContractFetchInfo>) {
        let data_contract_id_bytes = fetch_info.contract.id().to_buffer();

        self.block_cache
            .entry(data_contract_id_bytes)
            .and_compute_with(|existing| match existing {
                Some(entry) if entry.value().contract.version() > fetch_info.contract.version() => {
                    Op::Nop
                }
                _ => Op::Put(Arc::clone(&fetch_info)),
            });
    }

    /// Inserts a contract read from committed state into the global cache, unless a block
    /// was committed since `observed` was taken.
    ///
    /// The generation is compared inside moka's per-key compute closure, which runs and
    /// applies its write under the key-level lock, and every write that must be ordered
    /// against this insert ([`Self::merge_and_clear_block_cache`],
    /// [`Self::replace_committed`]) goes through that same lock. A promotion therefore either
    /// runs before this insert reaches the lock, in which case the insert sees the new
    /// generation and is dropped, or after it, in which case the promotion overwrites what
    /// was inserted. There is no interleaving in which an insert approved under the old
    /// generation lands after the promotion. The same-contract version guard of
    /// [`Self::insert_block`] applies as well.
    pub fn insert_committed(
        &self,
        fetch_info: Arc<DataContractFetchInfo>,
        observed: CommittedGeneration,
    ) {
        let data_contract_id_bytes = fetch_info.contract.id().to_buffer();

        self.global_cache
            .entry(data_contract_id_bytes)
            .and_compute_with(|existing| {
                if self.committed_generation.load(Ordering::SeqCst) != observed.0 {
                    return Op::Nop;
                }
                match existing {
                    Some(entry)
                        if entry.value().contract.version() > fetch_info.contract.version() =>
                    {
                        Op::Nop
                    }
                    _ => Op::Put(Arc::clone(&fetch_info)),
                }
            });
    }

    /// Seeds the copy a rewrite of the contract in state produced.
    ///
    /// When the rewrite went through the block transaction (`in_block_transaction`), the
    /// contract is marked as modified in the block and the copy goes to the block cache, see
    /// [`Self::mark_modified_in_block`]. Otherwise the rewrite is committed already and the
    /// copy replaces the global entry through [`Self::replace_committed`].
    pub fn insert_rewritten(
        &self,
        fetch_info: Arc<DataContractFetchInfo>,
        in_block_transaction: bool,
    ) {
        let contract_id = fetch_info.contract.id().to_buffer();
        if in_block_transaction {
            self.mark_modified_in_block(contract_id);
            self.insert_block(fetch_info);
        } else {
            self.replace_committed(contract_id, Some(fetch_info));
        }
    }

    /// Records a rewrite of the contract in committed state, made outside any block
    /// transaction, and replaces the global entry with `fetch_info`, or removes it when
    /// `None`.
    ///
    /// Such a rewrite is a commit like any other: a committed-state reader that took its
    /// snapshot before it may hold the pre-write copy. The generation is advanced first, so
    /// that reader inserts nothing, and the replacement goes through the per-key compute
    /// lock that [`Self::insert_committed`] evaluates its check under, so a reader whose
    /// insert was already approved lands it before, not after, the replacement. Block
    /// execution never takes this path; it exists for direct callers that write outside a
    /// block.
    pub fn replace_committed(
        &self,
        contract_id: [u8; 32],
        fetch_info: Option<Arc<DataContractFetchInfo>>,
    ) {
        self.committed_generation.fetch_add(1, Ordering::SeqCst);
        self.block_cache.remove(&contract_id);
        self.global_cache
            .entry(contract_id)
            .and_compute_with(|_| match fetch_info {
                Some(fetch_info) => Op::Put(fetch_info),
                None => Op::Remove,
            });
    }

    /// Tries to get a data contract from the block cache if the read is transactional, then
    /// from the global cache.
    ///
    /// A transactional read of a contract the block transaction rewrote
    /// ([`Self::mark_modified_in_block`]) does not fall back to the global cache: on a
    /// block-cache miss it returns `None`, and the caller reads state through the
    /// transaction. A read with no transaction only consults the global cache.
    ///
    /// The entry may have been parsed under any protocol version. Generation 0 of
    /// `Drive::get_contract_with_fetch_info`, which protocol versions up to 14 select, reads
    /// through this, and so do readers that only use what no parse changes, such as the
    /// contract's version. A reader that uses the parsed contract reads through
    /// [`Self::get_parsed_under`].
    pub fn get(
        &self,
        contract_id: [u8; 32],
        is_block_cache: bool,
    ) -> Option<Arc<DataContractFetchInfo>> {
        if is_block_cache {
            if let Some(fetch_info) = self.block_cache.get(&contract_id) {
                return Some(fetch_info);
            }
            if self.block_modified.read().contains(&contract_id) {
                return None;
            }
        }

        self.global_cache.get(&contract_id)
    }

    /// [`Self::get`] for a reader at `platform_version`: an entry parsed under another protocol
    /// version makes the lookup a miss.
    ///
    /// Such an entry in the block cache is a miss with no fallback to the global cache: the
    /// caller reads through the transaction, as for a rewritten contract. Block execution
    /// parses at the block's version, so this is not expected in a block, and a miss is correct
    /// whatever made the entry. Such an entry in the global cache is what a query at the
    /// previous protocol version leaves: the caller then reads state itself, as a node with an
    /// empty cache does.
    pub fn get_parsed_under(
        &self,
        contract_id: [u8; 32],
        is_block_cache: bool,
        platform_version: &PlatformVersion,
    ) -> Option<Arc<DataContractFetchInfo>> {
        let parsed_under_the_reader = |fetch_info: &Arc<DataContractFetchInfo>| {
            fetch_info.parsed_under_protocol_version == platform_version.protocol_version
        };

        if is_block_cache {
            if let Some(fetch_info) = self.block_cache.get(&contract_id) {
                return parsed_under_the_reader(&fetch_info).then_some(fetch_info);
            }
            if self.block_modified.read().contains(&contract_id) {
                return None;
            }
        }

        self.global_cache
            .get(&contract_id)
            .filter(parsed_under_the_reader)
    }

    /// Remove contract from both block and global cache
    pub fn remove(&self, contract_id: [u8; 32]) {
        self.block_cache.remove(&contract_id);
        self.global_cache.remove(&contract_id);
    }

    /// Records that the block transaction rewrote `contract_id`.
    ///
    /// From now until the block cache is cleared or promoted, a transactional read of this
    /// contract is served from the block cache or from state through the transaction, never
    /// from the global cache. Callers seed the post-write copy with [`Self::insert_block`]
    /// so that the next read is a hit; the mark is what makes an eviction or a rollback safe.
    pub fn mark_modified_in_block(&self, contract_id: [u8; 32]) {
        self.block_rewrites.fetch_add(1, Ordering::SeqCst);
        self.block_modified.write().insert(contract_id);
    }

    /// How often a block transaction rewrote a contract so far. Only a difference means something.
    pub fn block_rewrites(&self) -> u64 {
        self.block_rewrites.load(Ordering::SeqCst)
    }

    /// Whether the block transaction rewrote `contract_id` since the block cache was cleared.
    pub fn is_modified_in_block(&self, contract_id: [u8; 32]) -> bool {
        self.block_modified.read().contains(&contract_id)
    }

    /// Drops from the block cache every contract the block transaction rewrote, keeping the
    /// contracts marked as modified.
    ///
    /// For after a savepoint rollback: the rollback reverted the rewrites in state, but the
    /// block cache still holds the post-write copies seeded when they were applied. Dropping
    /// them makes the next transactional read go to state, which now holds whatever the
    /// rollback restored. Entries the block only read stay: nothing rewrote what they hold.
    pub fn drop_block_modified_entries(&self) {
        for contract_id in self.block_modified.read().iter() {
            self.block_cache.remove(contract_id);
        }
    }

    /// Promotes the block cache into the global cache and clears it.
    ///
    /// Call this once the block transaction is **committed**, never before: from this call
    /// on, committed-state readers are served the block's definitions, and a reader that
    /// took its [`CommittedGeneration`] snapshot before this call can no longer insert. Both
    /// are only correct once state itself holds what the block wrote.
    ///
    /// Promotion is unconditional: everything the block read or rewrote through its
    /// transaction is committed state now, and nothing else could have written state in the
    /// meantime. A rewritten contract that is no longer in the block cache (evicted, or
    /// dropped by a rollback and not read again) is removed from the global cache instead,
    /// because a committed-state reader may have inserted the pre-block definition there
    /// while the block was executing.
    ///
    /// Every global-cache write here goes through moka's per-key compute lock, the lock
    /// [`Self::insert_committed`] evaluates its generation check under. A reader whose
    /// closure already approved its insert holds that lock until the insert is applied, so
    /// the promotion waits for it and then overwrites (or removes) it; a reader that reaches
    /// the lock afterwards sees the new generation and inserts nothing. moka's plain
    /// `insert` and `remove` do not take that lock and would let an approved insert of the
    /// pre-block definition land after the promotion.
    pub fn merge_and_clear_block_cache(&self) {
        // Bumping first closes the door on committed-state readers that read before the
        // commit: their inserts are dropped from here on, and any that already landed, or
        // are about to under the key lock, are overwritten or removed below.
        self.committed_generation.fetch_add(1, Ordering::SeqCst);

        let modified = std::mem::take(&mut *self.block_modified.write());
        for contract_id in modified {
            if !self.block_cache.contains_key(&contract_id) {
                self.global_cache
                    .entry(contract_id)
                    .and_compute_with(|_| Op::Remove);
            }
        }

        for (contract_id, fetch_info) in self.block_cache.iter() {
            self.global_cache
                .entry(*contract_id)
                .and_compute_with(|_| Op::Put(fetch_info));
        }
        self.block_cache.invalidate_all();
    }

    /// Clears the block cache and the record of what the block transaction rewrote.
    ///
    /// For the start of a block: a fresh transaction sees exactly committed state, which is
    /// what the global cache mirrors, so nothing needs protecting yet.
    pub fn clear_block_cache(&self) {
        self.block_cache.invalidate_all();
        self.block_modified.write().clear();
    }

    /// Drops every cached entry from both caches.
    ///
    /// The record of what the block transaction rewrote is kept: it is not a cache, and a
    /// clear in the middle of a block (a migration that rewrote contracts in state and wants
    /// every reader to reload them) must not let transactional reads fall back to the
    /// global cache again.
    pub fn clear(&self) {
        self.block_cache.invalidate_all();
        self.global_cache.invalidate_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::fee::fee_result::FeeResult;
    use dpp::platform_value::{platform_value, Value};
    use dpp::version::PlatformVersion;
    use std::sync::Barrier;
    use std::thread;
    use std::time::Duration;

    /// Two copies of the SAME contract (same id) at the given versions. The fixture generates
    /// a fresh contract id per call, so both copies must derive from a single fixture.
    fn same_contract_at_versions(
        first: u32,
        second: u32,
    ) -> (Arc<DataContractFetchInfo>, Arc<DataContractFetchInfo>) {
        let fetch_info = DataContractFetchInfo::dpns_contract_fixture(
            PlatformVersion::latest().protocol_version,
        );
        let mut first_info = fetch_info.clone();
        first_info.contract.set_version(first);
        let mut second_info = fetch_info;
        second_info.contract.set_version(second);
        (Arc::new(first_info), Arc::new(second_info))
    }

    /// A contract with an id of its own, as small as most.
    fn small(index: u16) -> Arc<DataContractFetchInfo> {
        let mut fetch_info = DataContractFetchInfo::dpns_contract_fixture(
            PlatformVersion::latest().protocol_version,
        );
        let mut id = [7; 32];
        id[..2].copy_from_slice(&index.to_be_bytes());
        fetch_info.contract.set_id(id.into());
        Arc::new(fetch_info)
    }

    /// The contract with this many document types of thirty texts more, all under a pattern or none.
    fn large(
        index: u16,
        document_types: usize,
        pattern: Option<&str>,
    ) -> Arc<DataContractFetchInfo> {
        let properties: Vec<_> = (0..30)
            .map(|position: u64| {
                let mut property =
                    platform_value!({ "type": "string", "maxLength": 63, "position": position });
                if let Some(pattern) = pattern {
                    property
                        .set_value("pattern", pattern.into())
                        .expect("expected a map");
                }
                (Value::Text(format!("p{position}")), property)
            })
            .collect();
        let schema = platform_value!({
            "type": "object",
            "properties": Value::Map(properties),
            "additionalProperties": false
        });
        let mut fetch_info = Arc::unwrap_or_clone(small(index));
        for index in 0..document_types {
            fetch_info
                .contract
                .set_document_schema(
                    &format!("wide{index}"),
                    schema.clone(),
                    true,
                    &mut vec![],
                    PlatformVersion::latest(),
                )
                .expect("expected a document type");
        }
        Arc::new(fetch_info)
    }

    #[test]
    fn should_count_a_large_contract_as_several() {
        let weight = |fetch_info| weight(&[0; 32], &fetch_info);
        assert_eq!(weight(small(0)), 1);
        assert_eq!(weight(large(0, 1, None)), 1);
        assert!(weight(large(0, 100, None)) > 3);
        assert!(weight(large(0, 1, Some("^[a-z]*$"))) > 3);
    }

    /// Asks for a contract twenty times, and returns how often it had to be built.
    fn times_built(
        cache: &DataContractCache,
        entries: &Cache<[u8; 32], Arc<DataContractFetchInfo>>,
        wanted: &Arc<DataContractFetchInfo>,
        insert: impl Fn(Arc<DataContractFetchInfo>),
        is_transactional: bool,
    ) -> usize {
        let id = wanted.contract.id().to_buffer();
        (0..20)
            .filter(|_| {
                let is_missing = cache.get(id, is_transactional).is_none();
                if is_missing {
                    insert(Arc::clone(wanted));
                }
                entries.run_pending_tasks();
                is_missing
            })
            .count()
    }

    #[test]
    fn should_keep_the_contract_a_block_reads_when_the_block_cache_is_full() {
        const CAPACITY: u16 = 20;
        let cache = DataContractCache::new(100, u64::from(CAPACITY));
        for index in 0..CAPACITY {
            cache.insert_block(small(index));
        }
        for _ in 0..3 {
            for index in 0..CAPACITY {
                cache.get(small(index).contract.id().to_buffer(), true);
            }
            cache.block_cache.run_pending_tasks();
        }
        let wanted = large(100, 1, Some("^[a-z]*$"));
        let built = times_built(
            &cache,
            &cache.block_cache,
            &wanted,
            |contract| cache.insert_block(contract),
            true,
        );
        assert_eq!(built, 1);
    }

    #[test]
    fn should_not_let_a_few_large_contracts_keep_the_global_cache_to_themselves() {
        let insert = |cache: &DataContractCache, contract| {
            cache.insert_committed(contract, cache.committed_generation());
        };
        let step = u64::from(weight(&[0; 32], &large(0, 1, Some("^[a-z]*$"))));
        let cache = DataContractCache::new(4 * step, 1);
        for index in 0..4 {
            insert(&cache, large(index, 1, Some("^[a-z]*$")));
        }
        for _ in 0..20 {
            for index in 0..4 {
                cache.get(small(index).contract.id().to_buffer(), false);
            }
            cache.global_cache.run_pending_tasks();
        }
        let built = times_built(
            &cache,
            &cache.global_cache,
            &small(100),
            |contract| insert(&cache, contract),
            false,
        );
        assert_eq!(built, 1);
    }

    mod get {
        use super::*;

        #[test]
        fn test_get_from_global_cache_when_block_cache_is_not_requested() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;

            // Create global contract
            let fetch_info_global = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));

            let contract_id = fetch_info_global.contract.id().to_buffer();

            data_contract_cache
                .global_cache
                .insert(contract_id, Arc::clone(&fetch_info_global));

            // Create transactional contract with a new version
            let mut fetch_info_block =
                DataContractFetchInfo::dpns_contract_fixture(protocol_version);

            fetch_info_block.contract.increment_version();

            let fetch_info_block_boxed = Arc::new(fetch_info_block);

            data_contract_cache
                .block_cache
                .insert(contract_id, Arc::clone(&fetch_info_block_boxed));

            let fetch_info_from_cache = data_contract_cache
                .get(contract_id, false)
                .expect("should be present");

            assert_eq!(fetch_info_from_cache, fetch_info_global)
        }

        #[test]
        fn test_get_from_global_cache_when_block_cache_does_not_have_contract() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;

            let fetch_info_global = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));

            let contract_id = fetch_info_global.contract.id().to_buffer();

            data_contract_cache
                .global_cache
                .insert(contract_id, Arc::clone(&fetch_info_global));

            let fetch_info_from_cache = data_contract_cache
                .get(contract_id, true)
                .expect("should be present");

            assert_eq!(fetch_info_from_cache, fetch_info_global)
        }

        #[test]
        fn test_get_from_block_cache() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;

            let fetch_info_block = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));

            let contract_id = fetch_info_block.contract.id().to_buffer();

            data_contract_cache
                .block_cache
                .insert(contract_id, Arc::clone(&fetch_info_block));

            let fetch_info_from_cache = data_contract_cache
                .get(contract_id, true)
                .expect("should be present");

            assert_eq!(fetch_info_from_cache, fetch_info_block)
        }

        /// The report's interleaving at the cache level: the block rewrote the contract and
        /// the block cache no longer holds it, while a committed-state reader has since put
        /// the committed (pre-rewrite) copy into the global cache. A transactional read must
        /// miss, so that the caller reads state through the transaction, rather than be
        /// handed the committed copy.
        #[test]
        fn test_get_in_block_does_not_fall_back_to_global_for_a_modified_contract() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, _) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            assert!(
                data_contract_cache.get(contract_id, true).is_none(),
                "a transactional read of a rewritten contract must not be served the committed copy"
            );
        }

        #[test]
        fn test_get_in_block_reads_block_cache_for_a_modified_contract() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            let cached = data_contract_cache
                .get(contract_id, true)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 2);
        }

        /// Committed-state readers are unaffected by the block's rewrite until it commits.
        #[test]
        fn test_get_committed_still_reads_global_for_a_modified_contract() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            let cached = data_contract_cache
                .get(contract_id, false)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 1);
        }
    }

    mod get_parsed_under {
        use super::*;

        /// A copy of `fetch_info` as a reader at `protocol_version` would have parsed it.
        fn parsed_under(
            fetch_info: &Arc<DataContractFetchInfo>,
            protocol_version: u32,
        ) -> Arc<DataContractFetchInfo> {
            let mut copy = Arc::clone(fetch_info);
            Arc::make_mut(&mut copy).parsed_under_protocol_version = protocol_version;
            copy
        }

        fn other_protocol_version() -> u32 {
            PlatformVersion::latest().protocol_version - 1
        }

        #[test]
        fn should_return_a_global_entry_parsed_under_the_reader_s_protocol_version() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let platform_version = PlatformVersion::latest();
            let (fetch_info, _) = same_contract_at_versions(1, 1);
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache.insert_committed(
                Arc::clone(&fetch_info),
                data_contract_cache.committed_generation(),
            );

            for is_block_cache in [false, true] {
                let cached = data_contract_cache
                    .get_parsed_under(contract_id, is_block_cache, platform_version)
                    .expect("should be present");
                assert!(Arc::ptr_eq(&cached, &fetch_info));
            }
        }

        /// What a query at the previous protocol version cached is not served to a reader at
        /// the current one, with or without a transaction; `get` still returns it.
        #[test]
        fn should_not_return_a_global_entry_parsed_under_another_protocol_version() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let platform_version = PlatformVersion::latest();
            let (fetch_info, _) = same_contract_at_versions(1, 1);
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache.insert_committed(
                parsed_under(&fetch_info, other_protocol_version()),
                data_contract_cache.committed_generation(),
            );

            for is_block_cache in [false, true] {
                assert!(data_contract_cache
                    .get_parsed_under(contract_id, is_block_cache, platform_version)
                    .is_none());
                assert!(data_contract_cache
                    .get(contract_id, is_block_cache)
                    .is_some());
            }
        }

        /// A block-cache entry parsed under another protocol version makes a transactional
        /// read a miss, even when the global cache holds a copy parsed under the reader's: the
        /// caller reads through the transaction rather than trusting either.
        #[test]
        fn should_miss_on_a_block_entry_parsed_under_another_protocol_version() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let platform_version = PlatformVersion::latest();
            let (fetch_info, _) = same_contract_at_versions(1, 1);
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache.insert_committed(
                Arc::clone(&fetch_info),
                data_contract_cache.committed_generation(),
            );
            data_contract_cache.insert_block(parsed_under(&fetch_info, other_protocol_version()));

            assert!(data_contract_cache
                .get_parsed_under(contract_id, true, platform_version)
                .is_none());
            // A read with no transaction does not consult the block cache.
            assert!(data_contract_cache
                .get_parsed_under(contract_id, false, platform_version)
                .is_some());
        }

        #[test]
        fn should_return_a_block_entry_parsed_under_the_reader_s_protocol_version() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let platform_version = PlatformVersion::latest();
            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            let cached = data_contract_cache
                .get_parsed_under(contract_id, true, platform_version)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 2);
        }

        /// The rewritten-contract rule holds as for `get`: no fallback to the global cache.
        #[test]
        fn should_not_fall_back_to_global_for_a_modified_contract() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let platform_version = PlatformVersion::latest();
            let (committed, _) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            assert!(data_contract_cache
                .get_parsed_under(contract_id, true, platform_version)
                .is_none());
        }
    }

    mod insert_block {
        use super::*;

        /// A lower version must not clobber a higher one already in the block cache.
        #[test]
        fn test_insert_does_not_overwrite_newer_version_with_older() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (stale, newer) = same_contract_at_versions(1, 2);
            let contract_id = newer.contract.id().to_buffer();
            data_contract_cache.insert_block(newer);

            data_contract_cache.insert_block(stale);

            let cached = data_contract_cache
                .get(contract_id, true)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 2);
        }

        /// Same-version inserts must overwrite: generation 0 of
        /// `Drive::get_contract_with_fetch_info` re-inserts the same contract with the fee it
        /// calculated on a cache hit.
        #[test]
        fn test_insert_overwrites_same_version() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (mut original, mut with_fee) = same_contract_at_versions(1, 1);
            let contract_id = original.contract.id().to_buffer();
            Arc::make_mut(&mut original).fee = None;
            data_contract_cache.insert_block(original);

            Arc::make_mut(&mut with_fee).fee = Some(FeeResult::new_from_processing_fee(1));
            data_contract_cache.insert_block(with_fee);

            let cached = data_contract_cache
                .get(contract_id, true)
                .expect("should be present");
            assert!(cached.fee.is_some(), "same-version insert must overwrite");
        }
    }

    mod insert_committed {
        use super::*;

        #[test]
        fn test_insert_with_a_current_snapshot_is_stored() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (fetch_info, _) = same_contract_at_versions(1, 1);
            let contract_id = fetch_info.contract.id().to_buffer();

            let observed = data_contract_cache.committed_generation();
            data_contract_cache.insert_committed(fetch_info, observed);

            assert!(data_contract_cache.get(contract_id, false).is_some());
        }

        /// A delayed insert carrying an older contract version must not clobber a newer
        /// entry, even when the reader's snapshot is current (nothing committed in between
        /// and the newer copy was inserted by another committed-state reader).
        #[test]
        fn test_insert_does_not_overwrite_newer_version_with_older() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (stale, newer) = same_contract_at_versions(1, 2);
            let contract_id = newer.contract.id().to_buffer();
            let observed = data_contract_cache.committed_generation();
            data_contract_cache.insert_committed(newer, observed);

            data_contract_cache.insert_committed(stale, observed);

            let cached = data_contract_cache
                .get(contract_id, false)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 2);
        }

        /// The full race, end to end: a query thread snapshots the generation and reads the
        /// pre-block contract from committed state, block execution rewrites the contract
        /// and seeds the block cache, the block commits and promotes, and only then does the
        /// query thread perform its insert. The promoted contract must survive.
        #[test]
        fn test_insert_with_a_snapshot_taken_before_a_promotion_is_dropped() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (stale, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = stale.contract.id().to_buffer();

            // The query thread snapshots and reads committed state, then is descheduled.
            let observed_before_the_block = data_contract_cache.committed_generation();

            // Block execution rewrites the contract; the block commits and promotes.
            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache.merge_and_clear_block_cache();

            // The query thread wakes up and performs its stale insert.
            data_contract_cache.insert_committed(stale, observed_before_the_block);

            let cached = data_contract_cache
                .get(contract_id, false)
                .expect("should be present");
            assert_eq!(
                cached.contract.version(),
                2,
                "the promoted contract must survive a delayed stale insert"
            );
        }

        /// The same delayed insert when the rewrite did not bump the contract version (an
        /// in-place migration such as the schema property strip) and the promoted entry is
        /// no longer resident. The version guard has nothing to compare against here; only
        /// the generation check stops the stale copy from sticking.
        #[test]
        fn test_same_version_insert_with_a_snapshot_taken_before_a_promotion_is_dropped() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (mut stale, mut rewritten) = same_contract_at_versions(1, 1);
            let contract_id = stale.contract.id().to_buffer();
            Arc::make_mut(&mut stale).fee = None;
            Arc::make_mut(&mut rewritten).fee = Some(FeeResult::new_from_processing_fee(1));

            let observed_before_the_block = data_contract_cache.committed_generation();

            // The block rewrote the contract but nothing read it afterwards, so the block
            // cache has no copy to promote and the global entry is removed instead.
            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.merge_and_clear_block_cache();

            data_contract_cache.insert_committed(stale, observed_before_the_block);

            assert!(
                data_contract_cache.get(contract_id, false).is_none(),
                "a committed-state copy read before the commit must not enter the global cache after it"
            );
        }
    }

    mod replace_committed {
        use super::*;

        /// A rewrite outside any block transaction is a commit: a reader that read the
        /// pre-write contract before it must not be able to put it back afterwards, whether
        /// the rewrite published its replacement or only evicted the superseded copy.
        #[test]
        fn test_a_reader_that_read_before_the_rewrite_cannot_insert_after_it() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let (pre_write, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = pre_write.contract.id().to_buffer();

            let observed_before_the_rewrite = data_contract_cache.committed_generation();
            data_contract_cache.replace_committed(contract_id, Some(rewritten));
            data_contract_cache
                .insert_committed(Arc::clone(&pre_write), observed_before_the_rewrite);
            assert_eq!(
                data_contract_cache
                    .get(contract_id, false)
                    .expect("should be present")
                    .contract
                    .version(),
                2
            );

            let observed_before_the_eviction = data_contract_cache.committed_generation();
            data_contract_cache.replace_committed(contract_id, None);
            data_contract_cache.insert_committed(pre_write, observed_before_the_eviction);
            assert!(
                data_contract_cache.get(contract_id, false).is_none(),
                "an evicted contract must not be re-admitted by a reader that read before the rewrite"
            );
        }

        #[test]
        fn test_replaces_the_block_cache_copy_as_well() {
            let data_contract_cache = DataContractCache::new(10, 10);
            let (stale, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = stale.contract.id().to_buffer();

            data_contract_cache.insert_block(stale);
            data_contract_cache.replace_committed(contract_id, Some(rewritten));

            assert_eq!(
                data_contract_cache
                    .get(contract_id, true)
                    .expect("should be present")
                    .contract
                    .version(),
                2
            );
        }
    }

    mod remove {
        use super::*;

        #[test]
        fn test_remove_clears_global_cache_entry() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;
            let fetch_info = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache
                .insert_committed(fetch_info, data_contract_cache.committed_generation());
            data_contract_cache.remove(contract_id);

            assert!(data_contract_cache.get(contract_id, false).is_none());
        }

        #[test]
        fn test_remove_clears_entry_from_both_caches() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;
            let fetch_info_global = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));
            let contract_id = fetch_info_global.contract.id().to_buffer();
            let fetch_info_block = Arc::clone(&fetch_info_global);

            data_contract_cache.insert_committed(
                fetch_info_global,
                data_contract_cache.committed_generation(),
            );
            data_contract_cache.insert_block(fetch_info_block);
            data_contract_cache.remove(contract_id);

            assert!(data_contract_cache.block_cache.get(&contract_id).is_none());
            assert!(data_contract_cache.global_cache.get(&contract_id).is_none());
        }
    }

    mod drop_block_modified_entries {
        use super::*;

        /// After a rollback the post-write copies must go, but the contracts stay marked so
        /// that the next transactional read still bypasses the global cache.
        #[test]
        fn test_drops_modified_entries_from_block_cache_and_keeps_them_marked() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());
            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);

            data_contract_cache.drop_block_modified_entries();

            assert!(data_contract_cache.block_cache.get(&contract_id).is_none());
            assert!(data_contract_cache.is_modified_in_block(contract_id));
            assert!(
                data_contract_cache.get(contract_id, true).is_none(),
                "the transactional read must go to state, not to the committed copy"
            );
        }

        #[test]
        fn test_leaves_unmodified_block_entries_in_place() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (only_read, _) = same_contract_at_versions(1, 1);
            let contract_id = only_read.contract.id().to_buffer();
            data_contract_cache.insert_block(only_read);

            data_contract_cache.drop_block_modified_entries();

            assert!(data_contract_cache.get(contract_id, true).is_some());
        }
    }

    mod merge_and_clear_block_cache {
        use super::*;

        #[test]
        fn test_merge_moves_block_items_to_global_cache() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;
            let fetch_info = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache.insert_block(fetch_info);
            data_contract_cache.merge_and_clear_block_cache();

            assert!(data_contract_cache.global_cache.get(&contract_id).is_some());
        }

        #[test]
        fn test_merge_clears_block_cache() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;
            let fetch_info = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));
            let contract_id = fetch_info.contract.id().to_buffer();

            data_contract_cache.insert_block(fetch_info);
            data_contract_cache.merge_and_clear_block_cache();

            assert!(data_contract_cache.block_cache.get(&contract_id).is_none());
        }

        /// A committed-state reader put the pre-block copy into the global cache while the
        /// block was executing. Promotion must replace it with what the block wrote.
        #[test]
        fn test_merge_promotes_a_rewritten_contract_over_the_committed_copy() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            data_contract_cache.merge_and_clear_block_cache();

            let cached = data_contract_cache
                .get(contract_id, false)
                .expect("should be present");
            assert_eq!(cached.contract.version(), 2);
        }

        /// Same, but the block cache no longer holds the rewritten copy (evicted, or dropped
        /// by a rollback and not read again). There is nothing to promote, so the committed
        /// copy a reader inserted during the block must be removed: it is stale now.
        #[test]
        fn test_merge_removes_the_committed_copy_of_a_rewritten_contract_missing_from_the_block_cache(
        ) {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (committed, _) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache
                .insert_committed(committed, data_contract_cache.committed_generation());

            data_contract_cache.merge_and_clear_block_cache();

            assert!(data_contract_cache.get(contract_id, false).is_none());
        }

        #[test]
        fn test_merge_clears_modified_marks() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (_, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = rewritten.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);

            data_contract_cache.merge_and_clear_block_cache();

            assert!(!data_contract_cache.is_modified_in_block(contract_id));
        }

        /// A committed-state reader whose insert has passed its generation check and is about
        /// to be applied when the block is promoted. The reader holds moka's per-key lock from
        /// the moment its closure runs until its write lands; a promotion through plain
        /// `insert` would slip in between and be overwritten by the reader's pre-block copy.
        /// The promotion must wait for the reader and overwrite it instead. The reader is
        /// modelled with the entry API directly, paused inside its closure, which is exactly
        /// the state `insert_committed` is in once its check has passed.
        #[test]
        fn test_merge_overwrites_a_committed_insert_approved_before_the_promotion() {
            let data_contract_cache = Arc::new(DataContractCache::new(10, 10));
            let (committed, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);

            let final_version =
                promote_while_a_committed_insert_is_paused(&data_contract_cache, committed);

            assert_eq!(
                final_version,
                Some(2),
                "the promoted contract must survive a committed insert approved before the promotion"
            );
        }

        /// Same interleaving when the rewritten contract is no longer in the block cache: the
        /// promotion removes the global entry, and the reader's pre-block copy must not
        /// reappear behind it.
        #[test]
        fn test_merge_removal_wins_over_a_committed_insert_approved_before_the_promotion() {
            let data_contract_cache = Arc::new(DataContractCache::new(10, 10));
            let (committed, _) = same_contract_at_versions(1, 2);
            let contract_id = committed.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);

            let final_version =
                promote_while_a_committed_insert_is_paused(&data_contract_cache, committed);

            assert_eq!(
                final_version, None,
                "a rewritten contract absent from the block cache must not be resurrected by a committed insert approved before the promotion"
            );
        }

        /// Runs a committed insert of `committed` on another thread, pauses it inside its
        /// compute closure (after the point where `insert_committed` has approved the put),
        /// promotes the block cache while it is paused, then lets it finish. Returns the
        /// version left in the global cache.
        fn promote_while_a_committed_insert_is_paused(
            data_contract_cache: &Arc<DataContractCache>,
            committed: Arc<DataContractFetchInfo>,
        ) -> Option<u32> {
            let contract_id = committed.contract.id().to_buffer();
            let reader_is_inside = Arc::new(Barrier::new(2));
            let release_reader = Arc::new(Barrier::new(2));

            let reader = {
                let data_contract_cache = Arc::clone(data_contract_cache);
                let reader_is_inside = Arc::clone(&reader_is_inside);
                let release_reader = Arc::clone(&release_reader);
                thread::spawn(move || {
                    data_contract_cache
                        .global_cache
                        .entry(contract_id)
                        .and_compute_with(|_| {
                            reader_is_inside.wait();
                            release_reader.wait();
                            Op::Put(committed)
                        });
                })
            };
            reader_is_inside.wait();

            let promotion = {
                let data_contract_cache = Arc::clone(data_contract_cache);
                thread::spawn(move || data_contract_cache.merge_and_clear_block_cache())
            };
            // Let the promotion reach the key. With the per-key lock it blocks there until
            // the reader is released; without it, it would write now and lose.
            thread::sleep(Duration::from_millis(100));
            release_reader.wait();

            reader.join().expect("the reader must finish");
            promotion.join().expect("the promotion must finish");

            data_contract_cache
                .get(contract_id, false)
                .map(|fetch_info| fetch_info.contract.version())
        }

        #[test]
        fn test_merge_advances_the_committed_generation() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let before = data_contract_cache.committed_generation();
            data_contract_cache.merge_and_clear_block_cache();

            assert_ne!(before, data_contract_cache.committed_generation());
        }
    }

    mod clear {
        use super::*;

        #[test]
        fn test_clear_empties_global_and_block_caches() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let protocol_version = PlatformVersion::latest().protocol_version;
            let fetch_info_global = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
                protocol_version,
            ));
            let contract_id = fetch_info_global.contract.id().to_buffer();
            let fetch_info_block = Arc::clone(&fetch_info_global);

            data_contract_cache.insert_committed(
                fetch_info_global,
                data_contract_cache.committed_generation(),
            );
            data_contract_cache.insert_block(fetch_info_block);
            data_contract_cache.clear();

            assert!(data_contract_cache.get(contract_id, false).is_none());
            assert!(data_contract_cache.block_cache.get(&contract_id).is_none());
        }

        /// A mid-block clear (the schema property strip migration) must not let
        /// transactional reads of the rewritten contracts fall back to the global cache.
        #[test]
        fn test_clear_keeps_modified_marks() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (_, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = rewritten.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache.clear();

            assert!(data_contract_cache.is_modified_in_block(contract_id));
        }

        #[test]
        fn test_clear_block_cache_clears_modified_marks() {
            let data_contract_cache = DataContractCache::new(10, 10);

            let (_, rewritten) = same_contract_at_versions(1, 2);
            let contract_id = rewritten.contract.id().to_buffer();

            data_contract_cache.mark_modified_in_block(contract_id);
            data_contract_cache.insert_block(rewritten);
            data_contract_cache.clear_block_cache();

            assert!(!data_contract_cache.is_modified_in_block(contract_id));
            assert!(data_contract_cache.block_cache.get(&contract_id).is_none());
        }
    }
}
