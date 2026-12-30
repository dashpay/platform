use super::{structure::structure_refusal, LocalValidation};
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dash_context_provider::ContextProvider;
use dpp::dashcore::Network;
use dpp::state_transition::{split_form::StateTransitionForm, StateTransition};
use dpp::version::PlatformVersion;
use std::future::{ready, Future};
use tracing::warn;

pub(super) trait NetworkRules {
    fn validation_network(&self) -> Option<Network>;
}

impl NetworkRules for Sdk {
    fn validation_network(&self) -> Option<Network> {
        self.context_provider()
            .and_then(|provider| provider.network())
    }
}

/// A new batch may be signed in either form. Only refuse it if neither works.
pub(super) fn new_transition_refusal(
    transition: &StateTransition,
    network: Option<Network>,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    let judge = |form| structure_refusal(transition, form, network, platform_version);
    judge(StateTransitionForm::Legacy).filter(|_| {
        !matches!(transition, StateTransition::Batch(_))
            || judge(StateTransitionForm::Split).is_some()
    })
}

impl Sdk {
    /// Check a newly built transition against the rules the network runs.
    /// Single-key transitions may still be unsigned. If the current rules
    /// cannot be established, the node makes the decision.
    pub async fn ensure_valid_state_transition(
        &self,
        transition: &StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        let network = self.validation_network();
        self.refuse_unless_valid(
            settings,
            |version| ready(new_transition_refusal(transition, network, version)),
            self.version(),
        )
        .await
    }

    pub(crate) async fn refuse_unless_valid<'v, J, Fut>(
        &self,
        settings: Option<PutSettings>,
        judge: J,
        platform_version: &'v PlatformVersion,
    ) -> Result<(), Error>
    where
        J: Fn(&'v PlatformVersion) -> Fut,
        Fut: Future<Output = Option<Error>>,
    {
        if settings.is_some_and(|s| s.local_validation == LocalValidation::Skipped) {
            return Ok(());
        }
        let Some(refusal) = judge(platform_version).await else {
            return Ok(());
        };
        // Keep the probe and any repeated judgement off the common path.
        Box::pin(async move {
            let verified = self.query_settings().verified_protocol_version;
            let mut verified_refusal = None;
            if verified != platform_version.protocol_version {
                if let Some(version) = PlatformVersion::get_optional(verified) {
                    verified_refusal = judge(version).await;
                    if verified_refusal.is_none() {
                        return Ok(());
                    }
                }
            }
            if self.enforces_protocol_gate() && self.context_provider().is_none() {
                warn!("Cannot confirm a local refusal without a context provider");
                return Ok(());
            }
            let now = match self
                .network_protocol_version_now_with_settings(settings.map(Into::into))
                .await
            {
                Ok(now) => now,
                Err(_) if !self.enforces_protocol_gate() => return Err(refusal),
                Err(error) => {
                    warn!(%error, "Cannot confirm local refusal");
                    return Ok(());
                }
            };
            let Some(version) = PlatformVersion::get_optional(now) else {
                return Ok(());
            };
            // The pin and the network can refuse for different reasons.
            let confirmed = if now == platform_version.protocol_version {
                Some(refusal)
            } else if now == verified {
                verified_refusal
            } else {
                judge(version).await
            };
            confirmed.map_or(Ok(()), Err)
        })
        .await
    }
}
