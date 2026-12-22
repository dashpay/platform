use super::code::open_poll;
use super::subject::{refused, Stop, Subject};
use crate::execution::platform_events::smart_contracts::recovery_obstacle;
use dpp::consensus::state::smart_contract::ContractNetworkActionNotApplicableError;
use dpp::smart_contract::network_action::{ContractActionObstacle, ContractNetworkAction};
use dpp::smart_contract::poll::ContractPollSubject;
use dpp::ProtocolError;
use drive::state_transition_action::contract::smart_contract::SmartContractEffect;

impl Subject<'_, '_> {
    /// Has the evonodes vote on an action against the contract. Anybody may propose one, as long
    /// as it could be done now.
    pub(super) fn propose_network_action(
        &mut self,
        action: &ContractNetworkAction,
    ) -> Result<SmartContractEffect, Stop> {
        let obstacle = match &self.state {
            None => Some(ContractActionObstacle::NoCode),
            Some(state) => action.obstacle(state),
        };
        let obstacle = match (obstacle, action) {
            (None, ContractNetworkAction::RecoverTokens { recovery }) => {
                let (obstacle, fee) = recovery_obstacle(
                    self.drive,
                    self.id(),
                    recovery,
                    self.block_info,
                    self.transaction,
                    self.platform_version,
                )?;
                self.fees.push(fee);
                obstacle
            }
            (obstacle, _) => obstacle,
        };
        if let Some(obstacle) = obstacle {
            return Err(refused(ContractNetworkActionNotApplicableError::new(
                self.id(),
                action.to_string(),
                obstacle,
            )));
        }
        let limits = drive_contracts::profile::limits(self.platform_version)?;
        let opened_at_ms = self.block_info.time_ms;
        let closes_at_ms = opened_at_ms
            .checked_add(limits.polls.action_window_ms)
            .ok_or(ProtocolError::Overflow("the deadline of a contract poll"))?;
        let subject = ContractPollSubject::NetworkAction {
            proposer_id: self.signer_id,
            nonce: self.nonce,
            action: action.clone(),
        };
        let fees = &self.platform_version.fee_version.smart_contract;
        Ok(SmartContractEffect::Records {
            operations: vec![open_poll(
                self.id(),
                subject,
                opened_at_ms,
                Some(closes_at_ms),
            )?],
            fixed_fee: fees.network_action_proposal_fee,
        })
    }
}
