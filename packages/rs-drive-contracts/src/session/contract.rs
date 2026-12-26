//! What a contract may do about itself, and what it may ask about roles.

use super::{Interrupt, Session};
use dashvm::abi::host::{HashFunction, HostResponse};
use dashvm::abi::manifest::UpdatePolicy;
use dashvm::abi::Id;
use dpp::platform_value::Bytes32;
use dpp::prelude::Identifier;
use dpp::smart_contract::message::ContractMessage;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::smart_contract::state::ContractExecutionStateV0;
use dpp::util::hash::hash_single;
use drive::fees::op::{FunctionOp, HashFunction as PricedHash, LowLevelDriveOperation};
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;

/// What both hash functions take in at a time.
const HASH_BLOCK_BYTES: usize = 64;
/// What is hashed with a published message to make a leaf: a prefix and its contract.
const LEAF_OVERHEAD_BYTES: usize = 33;
/// What is hashed for a node of the tree of messages: a prefix and two hashes.
const NODE_BYTES: usize = 65;

impl Session<'_, '_> {
    pub(super) fn set_frozen(&mut self, frozen: bool) -> Result<HostResponse, Interrupt> {
        self.require_active_version()?;
        self.change_state(|state| state.frozen_by_contract = frozen)
    }

    pub(super) fn approve_update(
        &mut self,
        manifest_hash: Option<Id>,
    ) -> Result<HostResponse, Interrupt> {
        self.require_active_version()?;
        if self.frame()?.manifest.policy().update != UpdatePolicy::OwnerWithContractApproval {
            return Err(Refusal::PolicyForbids.into());
        }
        self.change_state(|state| state.approved_manifest = manifest_hash.map(Bytes32::new))
    }

    /// What all versions share is up to the active one. Users can call older versions too, whose
    /// rules it may have replaced.
    pub(super) fn require_active_version(&self) -> Result<(), Interrupt> {
        let frame = self.frame()?;
        if frame.state.v0().active_version == Some(frame.version) {
            Ok(())
        } else {
            Err(Refusal::PolicyForbids.into())
        }
    }

    fn change_state(
        &mut self,
        change: impl FnOnce(&mut ContractExecutionStateV0),
    ) -> Result<HostResponse, Interrupt> {
        let contract_id = self.own_id()?;
        let previous = self.frame()?.state.clone();
        let mut state = previous.clone();
        change(state.v0_mut());
        if state != previous {
            self.write(vec![DriveOperation::SmartContractOperation(
                SmartContractOperationType::SetState {
                    contract_id,
                    previous: Some(Box::new(previous)),
                    state: Box::new(state.clone()),
                },
            )])?;
            self.frame_mut()?.state = state;
        }
        Ok(HostResponse::Done)
    }

    pub(super) fn delete_receipt(&mut self, receipt_id: Id) -> Result<HostResponse, Interrupt> {
        let contract_id = self.own_id()?;
        let receipt_id = Identifier::new(receipt_id);
        let stored = self.read(|env, operations| {
            env.drive.fetch_contract_receipt(
                contract_id,
                receipt_id,
                Some(env.transaction),
                operations,
                env.platform_version,
            )
        })?;
        let Some(receipt) = stored else {
            return Ok(HostResponse::Flag(false));
        };
        self.write(vec![DriveOperation::SmartContractOperation(
            SmartContractOperationType::RemoveReceipt {
                contract_id,
                receipt_id,
                receipt: Box::new(receipt),
            },
        )])?;
        Ok(HostResponse::Flag(true))
    }

    pub(super) fn holds_role(
        &mut self,
        contract_id: Option<Id>,
        role: &str,
        identity_id: Id,
    ) -> Result<HostResponse, Interrupt> {
        let own_id = self.own_id()?;
        let contract = match contract_id.map(Identifier::new) {
            Some(contract_id) if contract_id != own_id => self.contract(contract_id)?,
            _ => self.frame()?.contract.clone(),
        };
        let left = self.meter.left();
        let judged = self
            .env
            .native
            .holds_role(&contract.contract, role, identity_id.into(), left);
        self.judged(judged)?
            .map(HostResponse::Flag)
            .ok_or_else(|| Refusal::InvalidRole.into())
    }

    pub(super) fn hash(
        &mut self,
        function: HashFunction,
        data: &[u8],
    ) -> Result<HostResponse, Interrupt> {
        let (priced, hash) = match function {
            HashFunction::Sha256 => (PricedHash::Sha256, hash_single(data)),
            HashFunction::Blake3 => (PricedHash::Blake3, blake3::hash(data).into()),
        };
        self.charge_hash(priced, data.len())?;
        Ok(HostResponse::Id(hash))
    }

    /// Publishes a message with the result of the transition, which a scheduled call does not
    /// have.
    pub(super) fn publish_message(&mut self, message: Vec<u8>) -> Result<HostResponse, Interrupt> {
        let limits = &self.limits.call;
        if self.purpose.signer.is_none() {
            return Err(Refusal::Unavailable.into());
        }
        if message.len() > limits.max_published_message_bytes as usize {
            return Err(Refusal::TooLong.into());
        }
        if self.messages.len() >= usize::from(limits.max_published_messages) {
            return Err(Refusal::TooManyWrites.into());
        }
        for bytes in hashed_with(message.len(), self.messages.len()) {
            self.charge_hash(PricedHash::Sha256, bytes)?;
        }
        let contract_id = self.own_id()?;
        self.messages.push(ContractMessage {
            contract_id,
            message,
        });
        Ok(HostResponse::Done)
    }

    fn charge_hash(&mut self, function: PricedHash, bytes: usize) -> Result<(), Interrupt> {
        let blocks = u32::try_from(bytes / HASH_BLOCK_BYTES + 1).unwrap_or(u32::MAX);
        let operation = LowLevelDriveOperation::FunctionOperation(
            FunctionOp::new_with_round_count(function, blocks),
        );
        let fee = self.env.fee_of(vec![operation])?;
        self.meter.charge(fee)
    }
}

/// How long the inputs of the hashes are that a message adds to the tree of those before it. A tree
/// has one node less than it has leaves.
fn hashed_with(message_bytes: usize, messages_before: usize) -> impl Iterator<Item = usize> {
    let node = (messages_before > 0).then_some(NODE_BYTES);
    [message_bytes + LEAF_OVERHEAD_BYTES]
        .into_iter()
        .chain(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_count_every_leaf_and_every_node_of_the_tree_of_messages() {
        let hashed = |lengths: &[usize]| -> Vec<usize> {
            let messages = lengths.iter().enumerate();
            messages
                .flat_map(|(before, bytes)| hashed_with(*bytes, before))
                .collect()
        };
        assert_eq!(hashed(&[32]), [65]);
        assert_eq!(hashed(&[0, 31, 1_024]), [33, 64, 65, 1_057, 65]);
        assert_eq!(hashed(&[32; 16]).len(), 16 + 15);
    }
}
