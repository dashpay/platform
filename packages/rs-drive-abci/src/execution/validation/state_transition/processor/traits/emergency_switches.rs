use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::processor::identity_based_signature::StateTransitionIdentityBasedSignatureValidationV0;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, PartialIdentity};
use dpp::prelude::TimestampMillis;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::drive::identity::key::fetch::IdentityKeysRequest;
use drive::drive::Drive;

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

    /// The identity that signed the transition, with only its signing key loaded, read for a
    /// recheck so the switch of the key's type can evict a transition the mempool admitted
    /// before the switch was flipped.
    ///
    /// A recheck verifies no signature and loads no signing key, so the key is read here, and
    /// only while the switch of some key type refuses at `time_ms`: outside that a recheck
    /// reads nothing more than it did, a pause of withdrawals or of platform address spends
    /// included. `None` when no key type is refused, when the transition is a vote on an
    /// emergency switch (no switch gates it), when it is not signed with an identity key, or
    /// when the identity or the key is gone, which the block's signature check refuses.
    ///
    /// # Parameters
    /// - `drive`: Drive, read at the committed state.
    /// - `platform_state`: the platform state holding where each switch stands.
    /// - `time_ms`: the time of the last committed block.
    /// - `platform_version`: the platform version.
    fn emergency_switch_signing_identity_for_recheck(
        &self,
        drive: &Drive,
        platform_state: &PlatformState,
        time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PartialIdentity>, Error>;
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

    fn emergency_switch_signing_identity_for_recheck(
        &self,
        drive: &Drive,
        platform_state: &PlatformState,
        time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PartialIdentity>, Error> {
        if platform_version
            .drive_abci
            .validation_and_processing
            .validate_emergency_switches
            .is_none()
        {
            return Ok(None);
        }
        // A vote on an emergency switch is gated by nothing: its signing key is of no use.
        if self.is_exempt_from_emergency_switches() {
            return Ok(None);
        }
        // Only the switch of a key type depends on the signing key. A pause of anything else
        // (withdrawals, platform address spends) is checked without it.
        let statuses = platform_state.emergency_switch_statuses();
        let a_key_type_is_refused = !statuses.is_empty()
            && KeyType::all_key_types().into_iter().any(|key_type| {
                statuses
                    .get(&EmergencySwitch::for_key_type(key_type))
                    .is_some_and(|status| status.blocks_at(time_ms))
            });
        if !a_key_type_is_refused
            || !self.uses_identity_in_state()
            || !self.validates_signature_based_on_identity_info()
        {
            return Ok(None);
        }
        let (Some(owner_id), Some(key_id)) = (self.owner_id(), self.signature_public_key_id())
        else {
            return Ok(None);
        };
        Ok(drive.fetch_identity_keys_as_partial_identity(
            IdentityKeysRequest::new_specific_key_query(owner_id.as_bytes(), key_id),
            None,
            platform_version,
        )?)
    }
}
