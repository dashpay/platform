use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::{
    role_leaf_holds, RoleLeafReads,
};
use crate::execution::validation::state_transition::batch::charge_list_reads;
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::{
    read_aggregates, VersionData,
};
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::permissions::{RoleTarget, SubjectResolver, TotalsMoment};
use dpp::data_contract::document_type::DocumentPropertyReferenceTarget;
use dpp::data_contract::document_type::property_constraints::{
    AggregateRead, DocumentSystemValues, PropertyConstraint,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::{Identifier, Value};
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use std::collections::{BTreeMap, BTreeSet};

/// The versions of the acted-on document a total is read against, as a total is read once the
/// action is done: the one the action leaves (`None` once a delete removes it) and the one it
/// replaces or removes (`None` on a create). Where the trees already leave the document out, as
/// after the delete an erase follows, both are the same version.
#[derive(Clone, Copy)]
pub(crate) struct ActedOnVersions<'a> {
    pub(crate) written: Option<VersionData<'a>>,
    pub(crate) stored: Option<VersionData<'a>>,
}

/// The reads one permission decision makes of state for one document action, each billed to
/// the transition as it is made and kept for the rest of the decision: whether the actor holds
/// a role leaf, and the totals a rule's `when` reads at a moment. The decision is also charged
/// for the list elements each `when` it judges may look through.
///
/// A leaf in the grammar `ownerRefersTo` takes is resolved by document reference validation's
/// walk, with the actor as the value the leaf finds by and in its writer positions, and the
/// stored owner as the lookup owner, which no role reads. A by-id leaf is resolved as the
/// reference to the document whose id the acted-on document holds. A leaf the actor does not
/// hold, its found document missing or past its `ttl`, its contract or type missing, or its
/// `where` unmet, is not held. From protocol version 16 a lookup no index can serve
/// finds no document, so the leaf is not held. Other Drive errors propagate.
pub(crate) struct DocumentPermissionResolver<'a> {
    platform: &'a PlatformStateRef<'a>,
    block_info: &'a BlockInfo,
    contract: &'a DataContract,
    document_type: DocumentTypeRef<'a>,
    acted_on_system: &'a DocumentSystemValues,
    versions: ActedOnVersions<'a>,
    leaves: Vec<(RoleTarget, bool)>,
    leaf_reads: RoleLeafReads,
    totals: BTreeMap<(AggregateRead, TotalsMoment), i128>,
    execution_context: &'a mut StateTransitionExecutionContext,
    transaction: TransactionArg<'a, 'a>,
    platform_version: &'a PlatformVersion,
}

impl<'a> DocumentPermissionResolver<'a> {
    /// A resolver for an action on a document of `document_type` (of `contract`), whose
    /// referring system values are `acted_on_system` and whose versions a total reads are
    /// `versions`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        platform: &'a PlatformStateRef<'a>,
        block_info: &'a BlockInfo,
        contract: &'a DataContract,
        document_type: DocumentTypeRef<'a>,
        acted_on_system: &'a DocumentSystemValues,
        versions: ActedOnVersions<'a>,
        execution_context: &'a mut StateTransitionExecutionContext,
        transaction: TransactionArg<'a, 'a>,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        DocumentPermissionResolver {
            platform,
            block_info,
            contract,
            document_type,
            acted_on_system,
            versions,
            leaves: Vec::new(),
            leaf_reads: RoleLeafReads::default(),
            totals: BTreeMap::new(),
            execution_context,
            transaction,
            platform_version,
        }
    }

    /// Whether the actor holds the leaf `leaf` of the role `role_name`, resolved once for the
    /// decision.
    fn holds_leaf(
        &mut self,
        role_name: &str,
        leaf: &RoleTarget,
        acted_on: &BTreeMap<String, Value>,
        actor_id: Identifier,
        owner_id: Identifier,
    ) -> Result<bool, Error> {
        if let Some((_, held)) = self.leaves.iter().find(|(resolved, _)| resolved == leaf) {
            return Ok(*held);
        }
        let held = match leaf {
            RoleTarget::Lookup(target) => role_leaf_holds(
                self.contract,
                self.document_type,
                acted_on,
                owner_id,
                actor_id,
                self.acted_on_system,
                target,
                actor_id.to_buffer(),
                role_name,
                &mut self.leaf_reads,
                self.platform,
                self.block_info,
                self.transaction,
                self.execution_context,
                self.platform_version,
            )?,
            RoleTarget::ById(by_id) => {
                // The document the acted-on document names by id; none named, none held
                match acted_on.get_optional_identifier_at_path(&by_id.id_property) {
                    Ok(Some(document_id)) => role_leaf_holds(
                        self.contract,
                        self.document_type,
                        acted_on,
                        owner_id,
                        actor_id,
                        self.acted_on_system,
                        &DocumentPropertyReferenceTarget::DeletableDocument {
                            contract_id: by_id.contract_id,
                            document_type_name: by_id.document_type_name.clone(),
                            property_agreement: by_id.property_agreement.clone(),
                            where_conditions: by_id.where_conditions.clone(),
                        },
                        document_id,
                        role_name,
                        &mut self.leaf_reads,
                        self.platform,
                        self.block_info,
                        self.transaction,
                        self.execution_context,
                        self.platform_version,
                    )?,
                    Ok(None) | Err(_) => false,
                }
            }
            RoleTarget::AnyOf(_) | RoleTarget::AllOf(_) => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a role expression is walked operand by operand, never resolved as a leaf",
                )))
            }
        };
        self.leaves.push((leaf.clone(), held));
        Ok(held)
    }
}

impl SubjectResolver for DocumentPermissionResolver<'_> {
    type Error = Error;

    /// An `anyOf` is held through its first operand the actor holds and an `allOf` up to its
    /// first operand the actor does not hold, in declared order, each leaf read as it is
    /// reached: the reads, and so the fee, follow the author's order. Registration bounds the
    /// nesting by `SystemLimits::max_reference_expression_depth`.
    fn holds_role(
        &mut self,
        role_name: &str,
        role: &RoleTarget,
        acted_on: &BTreeMap<String, Value>,
        actor_id: Identifier,
        owner_id: Identifier,
    ) -> Result<bool, Self::Error> {
        match role {
            RoleTarget::AnyOf(operands) => {
                for operand in operands.operands() {
                    if self.holds_role(role_name, operand, acted_on, actor_id, owner_id)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            RoleTarget::AllOf(operands) => {
                for operand in operands.operands() {
                    if !self.holds_role(role_name, operand, acted_on, actor_id, owner_id)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            leaf => self.holds_leaf(role_name, leaf, acted_on, actor_id, owner_id),
        }
    }

    /// The totals `condition` reads at `moment`: after the action, the trees as they will be
    /// once it is done; before a replace, as they are now. A total already read at the same
    /// moment for this decision is not read again.
    fn totals(
        &mut self,
        _rule_name: &str,
        condition: &PropertyConstraint,
        moment: TotalsMoment,
    ) -> Result<BTreeMap<AggregateRead, i128>, Self::Error> {
        let reads = condition.aggregate_reads();
        let unread: BTreeSet<&AggregateRead> = reads
            .iter()
            .copied()
            .filter(|read| !self.totals.contains_key(&((*read).clone(), moment)))
            .collect();
        if !unread.is_empty() {
            let (written, stored) = match moment {
                TotalsMoment::AfterTheAction => (self.versions.written, self.versions.stored),
                // The document as it stands, as both the version written and the one it
                // replaces: the trees as they are
                TotalsMoment::BeforeTheReplace => (self.versions.stored, self.versions.stored),
            };
            let totals = read_aggregates(
                self.platform.drive,
                self.contract,
                self.document_type,
                unread,
                written,
                stored,
                self.block_info,
                self.execution_context,
                self.transaction,
                self.platform_version,
            )?;
            for (read, total) in totals {
                self.totals.insert((read, moment), total);
            }
        }
        Ok(reads
            .into_iter()
            .filter_map(|read| {
                self.totals
                    .get(&(read.clone(), moment))
                    .map(|total| (read.clone(), *total))
            })
            .collect())
    }

    /// The decision is charged for the list elements a `when` may look through, before it is
    /// judged, as a write is for those of the rules judging it.
    fn list_elements_read(&mut self, elements: u64) -> Result<(), Self::Error> {
        charge_list_reads(elements, self.execution_context, self.platform_version);
        Ok(())
    }
}
