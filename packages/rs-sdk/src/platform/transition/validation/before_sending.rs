use super::{refusal::NetworkRules, structure::structure_refusal, LocalValidation};
use crate::platform::transition::put_settings::PutSettings;
use crate::sdk::min_protocol_version;
use crate::{Error, Sdk};
use dpp::state_transition::{split_form::StateTransitionForm, StateTransition};
use dpp::version::{PlatformVersion, LATEST_VERSION};
use tracing::warn;

/// Retained bytes can predate a pin or an upgrade. Synthetic versions have
/// no real predecessors, so visit them individually outside the real range.
fn candidates(
    ends: impl Iterator<Item = u32> + Clone,
) -> impl Iterator<Item = &'static PlatformVersion> {
    let known = ends.filter_map(PlatformVersion::get_optional);
    let (low, high) = known
        .clone()
        .map(|v| v.protocol_version)
        .filter(|&v| v <= LATEST_VERSION)
        .fold((LATEST_VERSION, 0), |(low, high), v| {
            (low.min(v), high.max(v))
        });
    (low..=high)
        .filter_map(PlatformVersion::get_optional)
        .chain(known.filter(|v| v.protocol_version > LATEST_VERSION))
}

impl Sdk {
    /// The check every send runs before it dispatches anything. An error means this SDK would
    /// not send `transition`; a caller that tracks delivery runs it first, because the error of
    /// a refused send reads like a node's refusal.
    pub async fn ensure_sendable(
        &self,
        transition: &StateTransition,
        form: StateTransitionForm,
        settings: Option<PutSettings>,
        built_at: Option<&PlatformVersion>,
    ) -> Result<(), Error> {
        if !self.enforces_send_check()
            || settings.is_some_and(|s| s.local_validation == LocalValidation::Skipped)
        {
            return Ok(());
        }
        let network = self.validation_network();
        let ends = [
            min_protocol_version(self.network),
            self.protocol_version_number(),
            built_at.map_or(0, |v| v.protocol_version),
            self.query_settings().verified_protocol_version,
        ];
        let mut refusals = Vec::new();
        for version in candidates(ends.into_iter()) {
            let Some(error) = structure_refusal(transition, form, network, version) else {
                return Ok(());
            };
            refusals.push((version.protocol_version, error));
        }

        // Keep the proof query out of the futures of ordinary sends.
        let now = match Box::pin(
            self.network_protocol_version_now_with_settings(settings.map(Into::into)),
        )
        .await
        {
            Ok(now) if PlatformVersion::get_optional(now).is_some() => now,
            Ok(_) => return Ok(()),
            Err(error) => {
                warn!(%error, "Cannot confirm refusal before sending");
                return Ok(());
            }
        };
        // The network may be below even the SDK's initial version. Recompute
        // both bounds and check every newly reachable version, including now.
        for version in candidates(ends.into_iter().chain([now])) {
            if refusals.iter().any(|(v, _)| *v == version.protocol_version) {
                continue;
            }
            let Some(error) = structure_refusal(transition, form, network, version) else {
                return Ok(());
            };
            refusals.push((version.protocol_version, error));
        }
        match refusals.into_iter().find(|(v, _)| *v == now) {
            Some((_, error)) => Err(error),
            None => Ok(()),
        }
    }
}
