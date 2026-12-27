//! Checks the local commitment tree against the chain after a scan, and has a wrong one rebuilt.

use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{MostRecentShieldedAnchor, NoParamQuery, ShieldedNotesCount};
use dash_sdk::Sdk;

use super::store::ShieldedStore;
use super::sync::EpochWatch;
use super::NetworkShieldedCoordinator;
use crate::error::PlatformWalletError;
use crate::WalletResult;

/// What earlier checks of this process found.
#[derive(Debug, Default)]
pub(super) struct TreeCheckState {
    /// The root last judged. A tree that still has it is not checked again.
    judged_root: Option<[u8; 32]>,
    /// A rebuild was asked for and no tree has matched the chain since. A second one would read
    /// the whole pool again for the same result.
    rebuild_unconfirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Matches,
    Differs,
    /// The answers do not describe the pool at the local tree's size.
    Unknown,
}

impl NetworkShieldedCoordinator {
    /// Compare the credit pool's local tree with the chain, and mark a restart due when it is
    /// wrong: the next pass then rebuilds the tree ([`Self::restart_scan`]). Returns whether it
    /// did.
    ///
    /// Platform never recorded the root of a wrong tree, so spends built from it fail, and no scan
    /// corrects it: a scan only appends. Best effort: a check that cannot be made is made
    /// again after the next scan. A tree that holds more leaves than the pool is judged once the
    /// pool has grown to its size.
    ///
    /// Call it under the pass lock, so no scan appends meanwhile.
    pub(super) async fn check_tree(&self, epoch: &EpochWatch<'_>) -> bool {
        match self.try_check_tree(epoch).await {
            Ok(restart_due) => restart_due,
            Err(e) => {
                tracing::debug!(error = %e, "Shielded tree not checked against the chain");
                false
            }
        }
    }

    async fn try_check_tree(&self, epoch: &EpochWatch<'_>) -> WalletResult<bool> {
        let (leaves, root) = {
            let store = self.store().read().await;
            let leaves = store
                .tree_size()
                .map_err(PlatformWalletError::shielded_store)?;
            let root = store
                .tree_anchor()
                .map_err(PlatformWalletError::shielded_store)?;
            (leaves, root)
        };
        if leaves == 0 || self.tree_check().judged_root == Some(root) {
            return Ok(false);
        }

        match judge(&self.sdk, leaves, root).await? {
            Verdict::Unknown => return Ok(false),
            Verdict::Matches => {
                *self.tree_check() = TreeCheckState {
                    judged_root: Some(root),
                    rebuild_unconfirmed: false,
                };
                return Ok(false);
            }
            Verdict::Differs => {}
        }

        // A restart empties the tree under the store's write lock.
        let store = self.store().read().await;
        if !epoch.tree_kept() {
            return Ok(false);
        }
        let mut state = self.tree_check();
        if state.rebuild_unconfirmed {
            tracing::error!(
                leaves,
                root = %hex::encode(root),
                "The rebuilt shielded commitment tree still differs from the chain's; not \
                 rebuilding it again"
            );
            state.judged_root = Some(root);
            return Ok(false);
        }
        store
            .mark_restart_due()
            .map_err(PlatformWalletError::shielded_store)?;
        state.rebuild_unconfirmed = true;
        tracing::warn!(
            leaves,
            root = %hex::encode(root),
            "The shielded commitment tree differs from the chain's; the next sync rebuilds it"
        );
        Ok(true)
    }
}

/// Whether a tree of `leaves` leaves with `root` is the pool's.
///
/// Platform records the pool's root at the end of each block that changed it and always keeps the
/// latest, so the latest root belongs to the pool at the height it is proved at. The pool only
/// grows. Two equal counts proved around that height therefore give the count at it, whichever
/// nodes answered.
pub(super) async fn judge(
    sdk: &Sdk,
    leaves: u64,
    root: [u8; 32],
) -> Result<Verdict, dash_sdk::Error> {
    // The usual case, in one request: only the right tree has a recorded root.
    if latest_root(sdk)
        .await?
        .is_some_and(|(latest, _)| latest == root)
    {
        return Ok(Verdict::Matches);
    }
    let (count_before, before) = notes_count(sdk).await?;
    if count_before != leaves {
        return Ok(Verdict::Unknown);
    }
    let Some((latest, height)) = latest_root(sdk).await? else {
        return Ok(Verdict::Unknown);
    };
    if latest == root {
        return Ok(Verdict::Matches);
    }
    let (count_after, after) = notes_count(sdk).await?;
    let is_root_at_this_size = count_after == leaves && before <= height && height <= after;
    Ok(if is_root_at_this_size {
        Verdict::Differs
    } else {
        Verdict::Unknown
    })
}

/// The pool's latest recorded root and the height it is proved at.
async fn latest_root(sdk: &Sdk) -> Result<Option<([u8; 32], u64)>, dash_sdk::Error> {
    let (latest, metadata) =
        MostRecentShieldedAnchor::fetch_with_metadata(sdk, NoParamQuery {}, None).await?;
    Ok(latest.map(|MostRecentShieldedAnchor(root)| (root, metadata.height)))
}

async fn notes_count(sdk: &Sdk) -> Result<(u64, u64), dash_sdk::Error> {
    let (ShieldedNotesCount(count), metadata) =
        ShieldedNotesCount::fetch_current_with_metadata(sdk).await?;
    Ok((count, metadata.height))
}
