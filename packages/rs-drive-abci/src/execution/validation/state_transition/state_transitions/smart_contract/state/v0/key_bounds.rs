use super::subject::{refused, Stop, Subject};
use crate::execution::types::signing_key_bounds::SigningKeyBounds;
use dpp::consensus::signature::ContractBoundedKeyOutOfBoundsError;
use dpp::identity::contract_bounds::BatchedTransitionBoundsCheck;
use dpp::prelude::Identifier;
use dpp::smart_contract::action::ContractMethodCall;
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use drive::drive::contract_groups::types::ContractGroupMembershipsForContract;
use std::collections::btree_map::{BTreeMap, Entry};

/// The contract group memberships read so far, each contract's once.
type Memberships = BTreeMap<Identifier, ContractGroupMembershipsForContract>;

impl Subject<'_, '_> {
    /// A call signed with a contract-bound key stays inside its bounds: the contract that is
    /// called, and every token it is given or may take. What the call hands over is also the most
    /// the contracts called in turn get of the signer's.
    pub(super) fn require_within_key_bounds(
        &mut self,
        key: &SigningKeyBounds,
        call: &ContractMethodCall,
    ) -> Result<(), Stop> {
        let out_of_bounds = || refused(ContractBoundedKeyOutOfBoundsError::new(key.key_id));
        let mut memberships = Memberships::new();

        let contract = key.bounds.check_contract_call(self.id());
        if !self.is_allowed(contract, &mut memberships)? {
            return Err(out_of_bounds());
        }
        for token_id in call.tokens() {
            let info = self.drive.fetch_token_contract_info_operations(
                token_id.to_buffer(),
                true,
                self.transaction,
                &mut self.reads,
                self.platform_version,
            )?;
            let Some(info) = info else {
                return Err(out_of_bounds());
            };
            let token = key
                .bounds
                .check_token_operation(info.contract_id(), info.token_contract_position());
            if !self.is_allowed(token, &mut memberships)? {
                return Err(out_of_bounds());
            }
        }
        Ok(())
    }

    fn is_allowed(
        &mut self,
        check: BatchedTransitionBoundsCheck,
        memberships: &mut Memberships,
    ) -> Result<bool, Stop> {
        let (group_id, contract_id, member) = match check {
            BatchedTransitionBoundsCheck::Allowed => return Ok(true),
            BatchedTransitionBoundsCheck::Denied => return Ok(false),
            BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                contract_group_id,
                contract_id,
                member,
            } => (contract_group_id, contract_id, member),
        };
        let memberships = match memberships.entry(contract_id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unread) => unread.insert(
                self.drive
                    .fetch_contract_group_memberships_for_contract_add_to_operations(
                        contract_id,
                        self.transaction,
                        &mut self.reads,
                        self.platform_version,
                    )?,
            ),
        };
        Ok(memberships.group_covers(&group_id, &member))
    }
}
