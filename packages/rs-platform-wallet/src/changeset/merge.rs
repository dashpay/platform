//! The [`Merge`] trait and reusable merge-algebra helpers for composing changeset deltas.
//!
//! Changeset merging is ordered and associative, NOT commutative: `self` is the earlier delta and
//! `other` is the later delta. Callers must preserve production order.

#[cfg(feature = "shielded")]
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::Hash;

/// Combine two changesets in production order (`self` earlier, `other` later).
pub trait Merge: Default {
    /// Merge `other` (the later delta) into `self`.
    fn merge(&mut self, other: Self);

    /// Returns `true` if this changeset contains no changes.
    fn is_empty(&self) -> bool;

    /// Take the changeset if non-empty, leaving `Default` in place.
    fn take(&mut self) -> Option<Self>
    where
        Self: Sized,
    {
        if self.is_empty() {
            None
        } else {
            Some(std::mem::take(self))
        }
    }
}

impl<K: Ord, V: Merge + Clone> Merge for BTreeMap<K, V> {
    fn merge(&mut self, other: Self) {
        for (key, value) in other {
            self.entry(key)
                .and_modify(|existing| existing.merge(value.clone()))
                .or_insert(value);
        }
    }

    fn is_empty(&self) -> bool {
        self.is_empty()
    }
}

impl<T: Ord + Clone> Merge for BTreeSet<T> {
    fn merge(&mut self, other: Self) {
        self.extend(other);
    }

    fn is_empty(&self) -> bool {
        self.is_empty()
    }
}

impl<T: Merge> Merge for Option<T> {
    fn merge(&mut self, other: Self) {
        match (self.as_mut(), other) {
            (Some(existing), Some(incoming)) => existing.merge(incoming),
            (None, incoming @ Some(_)) => *self = incoming,
            _ => {}
        }
    }

    fn is_empty(&self) -> bool {
        self.as_ref().is_none_or(Merge::is_empty)
    }
}

impl<T: Clone> Merge for Vec<T> {
    fn merge(&mut self, other: Self) {
        self.extend(other);
    }

    fn is_empty(&self) -> bool {
        self.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Reusable merge-algebra helpers
// ---------------------------------------------------------------------------

/// Last-operation-wins reconciliation between an upsert map and its opposing tombstone set.
///
/// Keys removed in `other_removed` evict earlier upserts; keys upserted in `other_entries` evict
/// earlier tombstones, keeping the two collections disjoint.
pub(crate) fn merge_map_tombstone<K: Ord, V>(
    entries: &mut BTreeMap<K, V>,
    removed: &mut BTreeSet<K>,
    other_entries: BTreeMap<K, V>,
    other_removed: BTreeSet<K>,
) {
    for key in &other_removed {
        entries.remove(key);
    }
    for key in other_entries.keys() {
        removed.remove(key);
    }
    entries.extend(other_entries);
    removed.extend(other_removed);
}

/// Last-operation-wins reconciliation between an add set and its opposing tombstone set.
pub(crate) fn merge_set_tombstone<K: Ord>(
    entries: &mut BTreeSet<K>,
    removed: &mut BTreeSet<K>,
    other_entries: BTreeSet<K>,
    other_removed: BTreeSet<K>,
) {
    for key in &other_removed {
        entries.remove(key);
    }
    for key in &other_entries {
        removed.remove(key);
    }
    entries.extend(other_entries);
    removed.extend(other_removed);
}

/// Append items from `incoming` whose `key` is not already present in `target` (first-seen wins,
/// preserving arrival order).
pub(crate) fn extend_dedup_by_key<T, K: Hash + Eq>(
    target: &mut Vec<T>,
    incoming: Vec<T>,
    key: impl Fn(&T) -> K,
) {
    if incoming.is_empty() {
        return;
    }
    let mut seen: HashSet<K> = target.iter().map(&key).collect();
    for item in incoming {
        if seen.insert(key(&item)) {
            target.push(item);
        }
    }
}

/// Monotonic-max merge for optional watermarks (`None` never overwrites `Some`).
pub(crate) fn merge_max_opt<T: Ord>(target: &mut Option<T>, incoming: Option<T>) {
    if let Some(v) = incoming {
        *target = Some(match target.take() {
            Some(existing) => existing.max(v),
            None => v,
        });
    }
}

/// Replace `*target` whenever `incoming` is `Some` (last-write-wins for `Option<T>`).
pub(crate) fn merge_opt_replace<T>(target: &mut Option<T>, incoming: Option<T>) {
    if incoming.is_some() {
        *target = incoming;
    }
}

/// Extend each per-key `Vec` in `target` with the matching `Vec` from `incoming` (no cloning).
#[cfg(feature = "shielded")]
pub(crate) fn merge_map_vec_extend<K: Ord, V>(
    target: &mut BTreeMap<K, Vec<V>>,
    incoming: BTreeMap<K, Vec<V>>,
) {
    for (k, v) in incoming {
        target.entry(k).or_default().extend(v);
    }
}

/// Monotonic-max merge per key in a `BTreeMap<K, V>`.
#[cfg(feature = "shielded")]
pub(crate) fn merge_map_max<K: Ord, V: Ord>(target: &mut BTreeMap<K, V>, incoming: BTreeMap<K, V>) {
    for (k, v) in incoming {
        match target.entry(k) {
            Entry::Occupied(mut e) => {
                if *e.get() < v {
                    *e.get_mut() = v;
                }
            }
            Entry::Vacant(e) => {
                e.insert(v);
            }
        }
    }
}

/// Generate `impl Merge for $ty` from declarative per-field merge strategies, automatically
/// keeping `merge` and `is_empty` in lockstep.
macro_rules! impl_merge_fields {
    (
        $ty:ty {
            $( @pre $pre:expr; )?
            $( $kind:ident : $field:ident ),* $(,)?
        }
    ) => {
        impl $crate::changeset::merge::Merge for $ty {
            fn merge(&mut self, other: Self) {
                $( ($pre)(self, &other); )?
                $( $crate::changeset::merge::impl_merge_fields!(@merge $kind, self.$field, other.$field); )*
            }

            fn is_empty(&self) -> bool {
                $(
                    if !$crate::changeset::merge::impl_merge_fields!(@empty $kind, self.$field) {
                        return false;
                    }
                )*
                true
            }
        }
    };
    (@merge merge, $a:expr, $b:expr) => { $crate::changeset::merge::Merge::merge(&mut $a, $b); };
    (@merge extend, $a:expr, $b:expr) => { $a.extend($b); };
    (@merge opt_replace, $a:expr, $b:expr) => { $crate::changeset::merge::merge_opt_replace(&mut $a, $b); };
    (@merge map_vec, $a:expr, $b:expr) => { $crate::changeset::merge::merge_map_vec_extend(&mut $a, $b); };
    (@merge map_max, $a:expr, $b:expr) => { $crate::changeset::merge::merge_map_max(&mut $a, $b); };
    (@merge opt_map_extend, $a:expr, $b:expr) => {
        if let Some(m) = $b {
            $a.get_or_insert_with(Default::default).extend(m);
        }
    };
    (@merge payment_overlay, $a:expr, $b:expr) => {
        if let Some(m) = $b {
            $crate::changeset::changeset::merge_payment_overlays(
                $a.get_or_insert_with(Default::default),
                m,
            );
        }
    };
    (@merge scan_state, $a:expr, $b:expr) => {
        if let Some(scan) = $b {
            $a = Some(match $a.take() {
                Some(prev) => scan.superseding(&prev),
                None => scan,
            });
        }
    };
    (@merge dedup_vec, $a:expr, $b:expr) => {
        for item in $b {
            if !$a.contains(&item) {
                $a.push(item);
            }
        }
    };

    (@empty merge, $a:expr) => { $crate::changeset::merge::Merge::is_empty(&$a) };
    (@empty extend, $a:expr) => { $a.is_empty() };
    (@empty opt_replace, $a:expr) => { $a.is_none() };
    (@empty map_vec, $a:expr) => { $a.is_empty() };
    (@empty map_max, $a:expr) => { $a.is_empty() };
    (@empty opt_map_extend, $a:expr) => { $a.as_ref().is_none_or(|m| m.is_empty()) };
    (@empty payment_overlay, $a:expr) => { $a.as_ref().is_none_or(|m| m.is_empty()) };
    (@empty scan_state, $a:expr) => { $a.is_none() };
    (@empty dedup_vec, $a:expr) => { $a.is_empty() };
}

pub(crate) use impl_merge_fields;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stdlib_merge_impls_and_take() {
        let mut s: BTreeSet<u32> = [1, 2, 3].into_iter().collect();
        s.merge([3, 4, 5].into_iter().collect());
        assert_eq!(s, [1, 2, 3, 4, 5].into_iter().collect());

        let mut opt = Some(vec![1, 2]);
        opt.merge(Some(vec![3, 4]));
        assert_eq!(opt, Some(vec![1, 2, 3, 4]));
        opt.merge(None);
        assert_eq!(opt, Some(vec![1, 2, 3, 4]));
        let mut none: Option<Vec<u32>> = None;
        none.merge(Some(vec![3, 4]));
        assert_eq!(none, Some(vec![3, 4]));

        let mut v: Vec<u32> = Vec::new();
        assert!(v.take().is_none());
        v.merge(vec![1, 2, 3]);
        assert_eq!(v.take(), Some(vec![1, 2, 3]));
        assert!(v.is_empty());

        let mut a = BTreeMap::from([("x", vec![1])]);
        Merge::merge(&mut a, BTreeMap::from([("x", vec![2]), ("y", vec![3])]));
        assert_eq!(a, BTreeMap::from([("x", vec![1, 2]), ("y", vec![3])]));
    }

    #[test]
    fn test_merge_algebra_helpers() {
        let mut map = BTreeMap::from([(1, "a"), (2, "b")]);
        let mut rem = BTreeSet::from([3]);
        merge_map_tombstone(
            &mut map,
            &mut rem,
            BTreeMap::from([(3, "c")]),
            BTreeSet::from([1]),
        );
        assert_eq!(map, BTreeMap::from([(2, "b"), (3, "c")]));
        assert_eq!(rem, BTreeSet::from([1]));

        let mut set = BTreeSet::from([1, 2]);
        let mut srem = BTreeSet::from([3]);
        merge_set_tombstone(
            &mut set,
            &mut srem,
            BTreeSet::from([3]),
            BTreeSet::from([1]),
        );
        assert_eq!(set, BTreeSet::from([2, 3]));
        assert_eq!(srem, BTreeSet::from([1]));

        let mut items = vec![(1, "first"), (2, "keep")];
        extend_dedup_by_key(&mut items, vec![(1, "dup"), (3, "new")], |&(k, _)| k);
        assert_eq!(items, vec![(1, "first"), (2, "keep"), (3, "new")]);

        let mut h = None;
        merge_max_opt(&mut h, Some(5));
        merge_max_opt(&mut h, Some(3));
        merge_max_opt(&mut h, Some(8));
        merge_max_opt(&mut h, None);
        assert_eq!(h, Some(8));
    }
}
