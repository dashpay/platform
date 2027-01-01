use std::time::Duration;

use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use rs_dapi_client::RequestSettings;

/// The options when putting something to platform
#[derive(Debug, Clone, Copy, Default)]
pub struct PutSettings {
    pub request_settings: RequestSettings,
    pub identity_nonce_stale_time_s: Option<u64>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// Soft limit of total time to wait for state transition to be executed (included in a block).
    ///
    /// This is an upper limit, and other settings may affect the actual wait time
    /// (like DAPI timeouts, [RequestSettings::timeout], [RequestSettings::retries], etc.).
    /// If you want to use `wait_timeout`, tune `retries` accordingly.
    ///
    /// It can be exceeded due to execution of non-cancellable parts of the Sdk.
    // TODO: Simplify timeout logic when waiting for response in Sdk, as having 3 different timeouts is confusing.
    pub wait_timeout: Option<Duration>,
    /// Whether a wait asks for the proof of the transition's keys at the block before the one
    /// that executed it, returned as
    /// [`StateTransitionWaitResult::state_before_block`](super::broadcast::StateTransitionWaitResult::state_before_block).
    /// `None` (the default) and `Some(true)` ask, from protocol version 16; `Some(false)` does
    /// not. Below protocol version 16 no wait asks, as no node proves it there.
    pub prove_state_before_block: Option<bool>,
}

impl PutSettings {
    /// The fee increase a transition is signed with at these settings: none unless one is set.
    pub fn effective_user_fee_increase(settings: Option<&Self>) -> UserFeeIncrease {
        settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default()
    }

    /// Whether a wait with these settings asks for the state before the transition's block,
    /// where the network proves it.
    pub(crate) fn asks_state_before_block(settings: Option<&Self>) -> bool {
        settings
            .and_then(|settings| settings.prove_state_before_block)
            .unwrap_or(true)
    }
}

impl From<PutSettings> for RequestSettings {
    fn from(settings: PutSettings) -> Self {
        settings.request_settings
    }
}
