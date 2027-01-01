//! An identity as the network proves it, with the height of the block its proof is of, for
//! the readers of private document entries: an entry is checked against identities proved at or
//! after the block that appended it, never an older snapshot.

use crate::error::StaleNodeError;
use crate::platform::types::identity_with_keys::fetch_large_identity;
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::identity::Identity;
use futures::{StreamExt, TryStreamExt};
use rs_dapi_client::RequestSettings;
use std::collections::BTreeMap;

/// An identity a private entry is checked against, as fetched: `None` when it does not exist,
/// and the height of the block its proof is of. An entry is checked against a snapshot proved
/// at or after the block that appended it, so a key disabled in that block shows as disabled.
#[derive(Clone, Debug, PartialEq)]
pub struct ProvedIdentity {
    /// The identity, `None` when the proof shows it does not exist.
    pub identity: Option<Identity>,
    /// The height of the block the proof is of.
    pub proved_at_height: u64,
}

/// A proved read of an identity, or of some of its keys, with the height of the block its
/// proof is of: what [`fetch_proved_each`] holds to the height of the entry it checks.
pub(crate) trait ProvedAtHeight {
    /// The height of the block the proof is of.
    fn proved_at_height(&self) -> u64;
}

impl ProvedAtHeight for ProvedIdentity {
    fn proved_at_height(&self) -> u64 {
        self.proved_at_height
    }
}

/// The error for an identity proved at `received_height`, before the block `expected_height` of
/// an entry it checks: the node's snapshot is older than the entry, so fetching it again, from
/// another node or later, may succeed ([`StaleNodeError::Height`], which `can_retry` takes as
/// retryable).
pub(crate) fn stale_identity(expected_height: u64, received_height: u64) -> Error {
    Error::StaleNode(StaleNodeError::Height {
        expected_height,
        received_height,
        tolerance_blocks: 0,
    })
}

/// The identity `identity_id` as the network proves it, with the height of the block its proof
/// is of: one fetch, with `settings` over the SDK's, which a node may serve from the block before
/// the latest, within the SDK's height tolerance.
///
/// The identity is that of anyone who wrote an entry, and one read that fails holds up every
/// other entry of its page, so it is read as [`fetch_large_identity`] does.
pub(crate) async fn fetch_proved_identity(
    sdk: &Sdk,
    identity_id: Identifier,
    settings: Option<RequestSettings>,
) -> Result<ProvedIdentity, Error> {
    let (identity, metadata) = fetch_large_identity(sdk, identity_id, settings).await?;
    Ok(ProvedIdentity {
        identity,
        proved_at_height: metadata.height,
    })
}

/// How many identities [`fetch_proved_identities`] fetches at once.
const PROVED_IDENTITY_FETCHES: usize = 4;

/// `identity_id` proved at or after `height` with `fetch`: fetched once more when a node served
/// a proof from an earlier block, then the retryable `Error::StaleNode(StaleNodeError::Height)`.
/// A failed fetch fails with its own error.
async fn prove_at_least<T, F, Fut>(
    identity_id: Identifier,
    height: u64,
    fetch: &F,
) -> Result<T, Error>
where
    T: ProvedAtHeight,
    F: Fn(Identifier) -> Fut,
    Fut: std::future::Future<Output = Result<T, Error>>,
{
    let mut proved = fetch(identity_id).await?;
    if proved.proved_at_height() < height {
        proved = fetch(identity_id).await?;
    }
    if proved.proved_at_height() < height {
        tracing::debug!(
            identity = %identity_id,
            proved_at = proved.proved_at_height(),
            needed = height,
            "an identity was proved twice before the block of an entry it checks"
        );
        return Err(stale_identity(height, proved.proved_at_height()));
    }
    Ok(proved)
}

/// The identities `needed` lists, with `fetch` proving one identity: each is fetched, a few at
/// a time, until proved at or after its height, twice at most. A stale second proof fails the
/// whole fetch with the retryable `Error::StaleNode(StaleNodeError::Height)`, and a failed
/// fetch with its own error. The private contact request reader
/// (`Sdk::fetch_private_contact_request_identities`) proves the identities it checks entries
/// against with it; the key exchange reader reads keys the same way ([`fetch_proved_each`]).
pub(crate) async fn fetch_proved_identities<F, Fut>(
    needed: &BTreeMap<Identifier, u64>,
    fetch: F,
) -> Result<BTreeMap<Identifier, ProvedIdentity>, Error>
where
    F: Fn(Identifier) -> Fut + Sync,
    Fut: std::future::Future<Output = Result<ProvedIdentity, Error>> + Send,
{
    let needed = needed
        .iter()
        .map(|(identity_id, height)| (*identity_id, *height, ()))
        .collect();
    fetch_proved_each(needed, |identity_id, _: &()| fetch(identity_id)).await
}

/// [`fetch_proved_identities`] with `fetch` given what to read of each identity, `what`, as
/// `needed` lists it beside the identity and its height, and giving any proved read of it: the
/// key exchange reader reads only the keys an entry names (`Sdk::fetch_key_exchange_keys`).
/// The same batching, a few at a time, and the same rule for a stale proof, for every reader.
pub(crate) async fn fetch_proved_each<W, T, F, Fut>(
    needed: Vec<(Identifier, u64, W)>,
    fetch: F,
) -> Result<BTreeMap<Identifier, T>, Error>
where
    W: Send + Sync,
    T: ProvedAtHeight + Send,
    F: Fn(Identifier, &W) -> Fut + Sync,
    Fut: std::future::Future<Output = Result<T, Error>> + Send,
{
    let fetch = &fetch;
    // Owned entries: a future borrowing a map's entries through the stream's closure is not
    // `Send` (rust-lang/rust#100013), and hosts spawn this one.
    futures::stream::iter(needed)
        .map(|(identity_id, height, what)| async move {
            let read = |identity_id| fetch(identity_id, &what);
            Ok((
                identity_id,
                prove_at_least(identity_id, height, &read).await?,
            ))
        })
        .buffer_unordered(PROVED_IDENTITY_FETCHES)
        .try_collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::v0::IdentityV0;
    use rs_dapi_client::CanRetry;

    fn identity(id: Identifier) -> Identity {
        Identity::V0(IdentityV0 {
            id,
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    /// The fetch of the identities refetches a stale proof once, keeps the second, fails on two
    /// stale proofs or a failed fetch, and keeps a proof that the identity does not exist.
    #[tokio::test]
    async fn should_fetch_identities_proved_after_their_entries() {
        let id = Identifier::from([7; 32]);
        let needed = BTreeMap::from([(id, 10)]);
        let scripted = |answers: Vec<Result<ProvedIdentity, Error>>| {
            let answers = std::sync::Mutex::new(answers.into_iter());
            move |_| {
                let answer = answers
                    .lock()
                    .expect("answers")
                    .next()
                    .expect("no more fetches than answers");
                async move { answer }
            }
        };
        let proved = |identity: Option<Identity>, height| {
            Ok(ProvedIdentity {
                identity,
                proved_at_height: height,
            })
        };

        let fetched = fetch_proved_identities(
            &needed,
            scripted(vec![proved(None, 9), proved(Some(identity(id)), 10)]),
        )
        .await
        .expect("the second proof is recent enough");
        assert_eq!(
            fetched.get(&id),
            Some(&ProvedIdentity {
                identity: Some(identity(id)),
                proved_at_height: 10,
            })
        );
        let twice_stale = fetch_proved_identities(
            &needed,
            scripted(vec![
                proved(Some(identity(id)), 9),
                proved(Some(identity(id)), 9),
            ]),
        )
        .await
        .expect_err("two stale proofs");
        assert!(
            matches!(
                twice_stale,
                Error::StaleNode(StaleNodeError::Height {
                    expected_height: 10,
                    received_height: 9,
                    tolerance_blocks: 0,
                })
            ),
            "{twice_stale:?}"
        );
        assert!(
            twice_stale.can_retry(),
            "a later fetch may be recent enough"
        );
        assert!(fetch_proved_identities(
            &needed,
            scripted(vec![Err(Error::Generic("unreachable".to_string()))]),
        )
        .await
        .is_err());
        assert_eq!(
            fetch_proved_identities(&needed, scripted(vec![proved(None, 11)]))
                .await
                .expect("a recent proof of absence"),
            BTreeMap::from([(
                id,
                ProvedIdentity {
                    identity: None,
                    proved_at_height: 11,
                },
            )])
        );
    }
}
