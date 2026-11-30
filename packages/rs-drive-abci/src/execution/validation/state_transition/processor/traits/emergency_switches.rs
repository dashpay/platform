use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::PartialIdentity;
use dpp::prelude::TimestampMillis;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// The check that refuses a state transition an emergency switch gates.
pub(crate) trait StateTransitionEmergencySwitchValidationV0 {
    /// Refuses the state transition when an emergency switch that gates it is paused or off
    /// at `time_ms`. Which switches gate a transition is decided by
    /// [`StateTransition::gating_emergency_switches`]; where each stands is read from the
    /// platform state, so nothing is read from storage. The refusal is not charged: check tx
    /// gives it, a proposer leaves the transition out and a block holding it is rejected.
    ///
    /// Not active before protocol version 16, where no switch exists: every transition
    /// passes.
    ///
    /// # Parameters
    /// - `signing_identity`: the identity whose key signed the transition, with that key
    ///   loaded, when the caller has verified the identity's signature. `None` otherwise: the
    ///   switches of the key types then do not apply to the signing key.
    /// - `platform_state`: the platform state holding where each switch stands.
    /// - `time_ms`: the time of the block the transition is validated for; in check tx, of
    ///   the last committed block.
    /// - `platform_version`: the platform version.
    fn validate_emergency_switches(
        &self,
        signing_identity: Option<&PartialIdentity>,
        platform_state: &PlatformState,
        time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl StateTransitionEmergencySwitchValidationV0 for StateTransition {
    fn validate_emergency_switches(
        &self,
        signing_identity: Option<&PartialIdentity>,
        platform_state: &PlatformState,
        time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .validate_emergency_switches
        {
            None => Ok(SimpleConsensusValidationResult::new()),
            Some(0) => {
                let statuses = platform_state.emergency_switch_statuses();
                // No switch was ever flipped: nothing to look up.
                if statuses.is_empty() {
                    return Ok(SimpleConsensusValidationResult::new());
                }
                let signing_key_type = signing_identity.and_then(|identity| {
                    self.signature_public_key_id()
                        .and_then(|key_id| identity.loaded_public_keys.get(&key_id))
                        .map(|key| key.key_type())
                });
                for switch in self.gating_emergency_switches(signing_key_type) {
                    // A switch this protocol version does not have gates nothing.
                    if !switch.exists(platform_version)? {
                        continue;
                    }
                    let Some(status) = statuses.get(&switch) else {
                        continue;
                    };
                    if status.blocks_at(time_ms) {
                        // An off feature has no pause end to report.
                        let paused_until_ms = if status.is_off() {
                            None
                        } else {
                            status.paused_until_ms()
                        };
                        return Ok(SimpleConsensusValidationResult::new_with_error(
                            StateTransitionRefusedByEmergencySwitchError::new(
                                switch,
                                paused_until_ms,
                            )
                            .into(),
                        ));
                    }
                }
                Ok(SimpleConsensusValidationResult::new())
            }
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "StateTransition::validate_emergency_switches".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
