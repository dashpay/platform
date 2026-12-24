use super::{
    refusal::{new_transition_refusal, NetworkRules},
    LocalValidation,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dpp::consensus::{basic::BasicError, ConsensusError};
use dpp::dashcore::Network;
use dpp::data_contract::DataContract;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::future::Future;
use std::sync::LazyLock;
use tracing::instrument::WithSubscriber;
use tracing::level_filters::LevelFilter;
use tracing::span::{Attributes, Id, Record};
use tracing::{debug, Dispatch, Event, Metadata, Subscriber};

// Register the silent subscriber once. With an unregistered Dispatch::none(),
// a callsite first seen here can stay disabled for the real build as well.
static PLACEHOLDER_DISPATCH: LazyLock<Dispatch> =
    LazyLock::new(|| Dispatch::new(PlaceholderSubscriber));

struct PlaceholderSubscriber;

impl Subscriber for PlaceholderSubscriber {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        false
    }

    // An unspecified hint would enable TRACE level checks process-wide.
    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::OFF)
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Why a transition built with [`PLACEHOLDER_NONCE`](super::PLACEHOLDER_NONCE) is refused.
///
/// A proposer's group action id commits to the identity contract nonce, so an id the caller
/// supplied cannot be judged under the placeholder: the real transition answers for it.
fn preview_refusal(
    preview: &StateTransition,
    network: Option<Network>,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    new_transition_refusal(preview, network, platform_version).filter(|refusal| {
        !matches!(
            refusal.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::InvalidActionIdError(_)
            ))
        )
    })
}

impl Sdk {
    /// Check a new transition before reserving a nonce or asking for a signature.
    ///
    /// The constructor must use placeholder signatures and no external state. It
    /// may run again for another version. Only consensus errors are verdicts,
    /// so the real build still reports missing keys and other local failures.
    pub async fn ensure_valid_before_signing<'v, F, Fut>(
        &self,
        settings: Option<PutSettings>,
        build: F,
        platform_version: &'v PlatformVersion,
    ) -> Result<(), Error>
    where
        F: Fn(&'v PlatformVersion) -> Fut,
        Fut: Future<Output = Result<StateTransition, Error>>,
    {
        self.ensure_valid_before_signing_with_contract(settings, None, build, platform_version)
            .await
    }

    // Reuse the placeholder batch for property validation before the nonce read.
    pub(crate) async fn ensure_valid_before_signing_with_contract<'v, F, Fut>(
        &self,
        settings: Option<PutSettings>,
        held: Option<&DataContract>,
        build: F,
        platform_version: &'v PlatformVersion,
    ) -> Result<(), Error>
    where
        F: Fn(&'v PlatformVersion) -> Fut,
        Fut: Future<Output = Result<StateTransition, Error>>,
    {
        let network = self.validation_network();
        let preview = self
            .check_preview(
                settings,
                build,
                |transition, version| preview_refusal(transition, network, version),
                platform_version,
            )
            .await?;
        if let Some(transition @ StateTransition::Batch(_)) = &preview {
            self.ensure_documents_valid(transition, held, settings)
                .await?;
        }
        Ok(())
    }

    /// Confirm a refusal against both the original preview and the transition
    /// rebuilt for the network. Return the preview for any further checks.
    pub(crate) async fn check_preview<'v, F, Fut>(
        &self,
        settings: Option<PutSettings>,
        build: F,
        judge: impl Fn(&StateTransition, &PlatformVersion) -> Option<Error>,
        platform_version: &'v PlatformVersion,
    ) -> Result<Option<StateTransition>, Error>
    where
        F: Fn(&'v PlatformVersion) -> Fut,
        Fut: Future<Output = Result<StateTransition, Error>>,
    {
        if settings.is_some_and(|s| s.local_validation == LocalValidation::Skipped) {
            return Ok(None);
        }
        // Some constructors log that they signed a transition. Silence only the
        // placeholder build, including synchronous work creating its future.
        let build = &build;
        let build = |version| {
            async move { build(version).await }.with_subscriber(PLACEHOLDER_DISPATCH.clone())
        };
        let original = match build(platform_version).await {
            Ok(transition) => Ok(transition),
            Err(Error::Protocol(ProtocolError::ConsensusError(error))) => Err(error),
            Err(error) => {
                debug!(%error, "Cannot preview the transition; the real build answers for it");
                return Ok(None);
            }
        };
        let (preview, build, judge) = (&original, &build, &judge);
        self.refuse_unless_valid(
            settings,
            |version| async move {
                // A pinned SDK can still send the original build. An unpinned
                // SDK can rebuild after the probe raises its version.
                let refusal = match preview {
                    Ok(transition) => judge(transition, version),
                    Err(error) => Some(Error::Protocol(ProtocolError::ConsensusError(
                        error.clone(),
                    ))),
                };
                if version.protocol_version == platform_version.protocol_version {
                    return refusal;
                }
                let rebuilt = match build(version).await {
                    Ok(transition) => judge(&transition, version),
                    Err(error @ Error::Protocol(ProtocolError::ConsensusError(_))) => Some(error),
                    Err(error) => {
                        debug!(%error, "Cannot preview the transition at the network's version");
                        None
                    }
                };
                // When both refuse, report the error from the current version.
                refusal.and(rebuilt)
            },
            platform_version,
        )
        .await?;
        Ok(original.ok())
    }
}

#[cfg(test)]
mod tests {
    use super::{PlaceholderSubscriber, PLACEHOLDER_DISPATCH};
    use tracing::{level_filters::LevelFilter, Subscriber};

    #[test]
    fn should_not_raise_the_tracing_level_for_placeholder_builds() {
        let subscriber = PLACEHOLDER_DISPATCH
            .downcast_ref::<PlaceholderSubscriber>()
            .unwrap();
        assert_eq!(subscriber.max_level_hint(), Some(LevelFilter::OFF));
    }
}
