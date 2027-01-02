use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::{
    DocumentCreationNotAllowedError, DocumentReferencePreimageInvalidError, InvalidDocumentTypeError,
};
use dpp::data_contract::document_type::first_unrevealable_lookup_key;
use dpp::consensus::state::document::document_contest_index_mismatch_error::DocumentContestIndexMismatchError;
use dpp::consensus::state::document::document_contest_not_paid_for_error::DocumentContestNotPaidForError;
use dpp::consensus::state::document::document_contest_not_required_error::DocumentContestNotRequiredError;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::{DocumentTypeBasicMethods, DocumentTypeV0Methods};
use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::identifier::Identifier;
use dpp::validation::{SimpleConsensusValidationResult};
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::{DocumentCreateTransitionAction, DocumentCreateTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use crate::error::Error;

/// How the poll a contested create names is compared with the poll its document type expects
/// of its data.
#[derive(Clone, Copy)]
pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation)
enum ContestPollComparison {
    /// The whole polls, index values included: version 1.
    Whole,
    /// What names the index: the contract, the document type and the index name. Version 2,
    /// where a contender joining a contest opened at an earlier protocol version has its index
    /// values written as that version wrote them
    /// (`Drive::fetch_contest_opening_protocol_version`), which the expected poll, written by
    /// the block's protocol version, does not.
    ByIndex,
}

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentCreateTransitionActionStructureValidationV1 {
    fn validate_structure_v1(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    /// Version 1's checks, comparing the poll a contested create names with the expected one
    /// as `contest_poll_comparison` tells.
    fn validate_structure_v1_comparing_contest_polls(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        contest_poll_comparison: ContestPollComparison,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}
impl DocumentCreateTransitionActionStructureValidationV1 for DocumentCreateTransitionAction {
    // In place, a refactor with the same output: the body moved, unchanged, to
    // `validate_structure_v1_comparing_contest_polls`, which compares the polls whole here as
    // this did.
    fn validate_structure_v1(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        self.validate_structure_v1_comparing_contest_polls(
            owner_id,
            block_info,
            network,
            ContestPollComparison::Whole,
            platform_version,
        )
    }

    fn validate_structure_v1_comparing_contest_polls(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        contest_poll_comparison: ContestPollComparison,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let contract_fetch_info = self.base().data_contract_fetch_info();
        let data_contract = &contract_fetch_info.contract;
        // Make sure that the document type is defined in the contract
        let document_type_name = self.base().document_type_name();

        let Some(document_type) = data_contract.document_type_optional_for_name(document_type_name)
        else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(document_type_name.clone(), data_contract.id())
                    .into(),
            ));
        };

        // Don't do the following validation on testnet before epoch 2080
        // As state transitions already happened that would break this validation
        // We want to keep both if-s for better readability
        #[allow(clippy::collapsible_if)]
        if !(network == Network::Testnet && block_info.epoch.index < 2080) {
            let expected_vote_poll = document_type
                .contested_vote_poll_for_document_properties(self.data(), platform_version)?;

            // In place, type only (protocol versions 14 and 15): the expected poll was the same
            // contested poll wrapped in `VotePoll`, the only variant the helper built, so these
            // arms match the same cases as before.
            match (expected_vote_poll, self.prefunded_voting_balance()) {
                (Some(expected), Some((provided, _))) => {
                    // -->> Changed in V1 <<-- The amount is the most the contender pays, and
                    // what it has to pay depends on how many contenders the contest holds, so
                    // state validation, which counts them, judges it and refuses a contender
                    // stating less with the fund it has to pay. V0 wanted exactly the contested
                    // document fund here.

                    // -->> Introduced in V1 <<--
                    // The index name in the prefunded voting balance is chosen by the submitter,
                    // and it is what keys the vote poll, its stored info and its prefunded
                    // specialized balance. Document insertion however always uses the contested
                    // index of the document type. Without this check those two can name different
                    // indexes, so the contest would be funded, resolved and cleaned up under a
                    // vote poll that does not describe the contest that was actually created.
                    let provided: ContestedDocumentResourceVotePoll = provided.into();
                    let names_another_poll = match contest_poll_comparison {
                        ContestPollComparison::Whole => provided != expected,
                        ContestPollComparison::ByIndex => {
                            provided.contract_id != expected.contract_id
                                || provided.document_type_name != expected.document_type_name
                                || provided.index_name != expected.index_name
                        }
                    };
                    if names_another_poll {
                        return Ok(SimpleConsensusValidationResult::new_with_error(
                            DocumentContestIndexMismatchError::new(
                                self.base().id(),
                                expected.index_name,
                                provided.index_name,
                            )
                            .into(),
                        ));
                    }
                    // -->> End Introduced in V1 <<--
                }
                (Some(expected), None) => {
                    // A contested document stating no fund at all is refused with the contest's
                    // fund, the least a contest takes: this step does not count contenders
                    let expected_amount = expected.required_vote_resolution_fund(platform_version);
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        DocumentContestNotPaidForError::new(self.base().id(), expected_amount, 0)
                            .into(),
                    ));
                }
                // -->> Introduced in V1 <<--
                // A document that resolves to no contested index must not open a contest.
                // Otherwise a document that is not a contested resource is stored as a
                // contender and only becomes registered if it wins a masternode vote.
                (None, Some((provided, _))) => {
                    let provided: ContestedDocumentResourceVotePoll = provided.into();
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        DocumentContestNotRequiredError::new(self.base().id(), provided.index_name)
                            .into(),
                    ));
                }
                // -->> End Introduced in V1 <<--
                (None, None) => {}
            }
        }

        match document_type.creation_restriction_mode() {
            // The code of a contract (protocol version 17) creates documents of all its types.
            // No identity has the id of a contract, so nothing else is let through here.
            _ if owner_id == data_contract.id() => {}
            CreationRestrictionMode::NoRestrictions => {}
            CreationRestrictionMode::OwnerOnly => {
                if owner_id != data_contract.owner_id() {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        DocumentCreationNotAllowedError::new(
                            self.base().data_contract_id(),
                            document_type_name.clone(),
                            document_type.creation_restriction_mode(),
                        )
                        .into(),
                    ));
                }
            }
            CreationRestrictionMode::NoCreationAllowed => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentCreationNotAllowedError::new(
                        self.base().data_contract_id(),
                        document_type_name.clone(),
                        document_type.creation_restriction_mode(),
                    )
                    .into(),
                ));
            }
        }
        // Validate user defined properties. The rules read the writer, the block the
        // create is recorded in, and the `countOf` and `sumOf` totals the action read from
        // state as they will be once the document is stored.
        let result = data_contract
            .validate_document_properties(
                document_type_name,
                self.data().into(),
                &DocumentSystemValues {
                    aggregates: Some(self.property_constraint_aggregates().clone()),
                    consensus: true,
                    ..DocumentSystemValues::created_in_block(owner_id, &self.block_info())
                },
                platform_version,
            )
            .map_err(Error::Protocol)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // -->> Introduced in V1 <<--
        // A `distinctFrom` identifier property must differ from the named sibling
        // property or from the writer's `$ownerId`. Both are on the transition, so
        // this is a structure check; it runs after the schema validation above so
        // every value it compares is already known to be a 32-byte identifier.
        let result = document_type
            .validate_distinct_from_properties(self.data(), owner_id, platform_version)
            .map_err(Error::Protocol)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // The schema validation above established every supplied value is a byte array
        // where the type says so; what is left is whether an `encryptedFor` property has
        // the shape its scheme produces, which is all consensus can tell about a ciphertext.
        let result = document_type
            .validate_encrypted_property_shapes(self.data(), platform_version)
            .map_err(Error::Protocol)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // A `refersTo` lookup with a computed key reveals a commitment: the create must carry
        // every value its preimage reads, and a variable-length value may not hold the
        // separator that follows it, or the preimage could split into its params more than one
        // way. The values are on the transition, so this is a structure check, refused before
        // the lookup reads state; it runs after the schema validation above so every value is
        // of its property's kind. Only the protocol version 14 parser produces a computed key,
        // and this generation runs from that version alone. A key reading the actor reads the
        // writer, who signs its create: only `apply_property_reference` 2 (protocol version 16)
        // parses such a key, so handing the actor is inert for every earlier version this
        // generation serves
        if let Some((path, error)) =
            first_unrevealable_lookup_key(document_type, self.data(), owner_id, Some(owner_id))
                .map_err(Error::Protocol)?
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DocumentReferencePreimageInvalidError::new(
                    document_type_name.clone(),
                    path,
                    error.param,
                    error.reason,
                )
                .into(),
            ));
        }
        Ok(result)
        // -->> End Introduced in V1 <<--
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::DocumentCreateTransitionActionValidation;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
    use dpp::data_contract::document_type::property_constraints::AggregateRead;
    use dpp::fee::Credits;
    use dpp::platform_value::Value;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use drive::drive::contract::DataContractFetchInfo;
    use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePollWithContractInfo;
    use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::{DocumentBaseTransitionAction, DocumentBaseTransitionActionV0};
    use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionV0;
    use drive::state_transition_action::batch::batched_transition::document_transition::property_constraint_reads::PropertyConstraintReads;
    use dpp::moderation_charter::ELECTED_CHARTER_DOCUMENT_TYPE_NAME;
    use drive::util::object_size_info::DataContractOwnedResolvedInfo;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// The contested index of the DPNS `domain` document type.
    const CONTESTED_INDEX_NAME: &str = "parentNameAndLabel";
    /// A second, non-contested index on the same document type.
    const OTHER_INDEX_NAME: &str = "identityId";

    /// `parentNameAndLabel` is contested for labels matching
    /// `^[a-zA-Z01-]{3,19}$`, so this one opens a contest.
    const CONTESTED_LABEL: &str = "quantum";
    /// Twenty characters: too long to be contested.
    const NON_CONTESTED_LABEL: &str = "quantumcomputingnow1";

    /// The protocol version whose structure validation is v0, i.e. the last one
    /// that accepts a prefunded voting balance naming any index at all.
    const PROTOCOL_VERSION_BEFORE_CROSS_CHECK: u32 = 13;

    fn required_amount(platform_version: &PlatformVersion) -> Credits {
        platform_version
            .fee_version
            .vote_resolution_fund_fees
            .contested_document_vote_resolution_fund_required_amount
    }

    fn domain_properties(label: &str) -> BTreeMap<String, Value> {
        BTreeMap::from([
            (
                "normalizedParentDomainName".to_string(),
                Value::Text("dash".to_string()),
            ),
            (
                "normalizedLabel".to_string(),
                Value::Text(label.to_string()),
            ),
            ("label".to_string(), Value::Text(label.to_string())),
        ])
    }

    /// Builds the action the transformer would build for a `domain` document
    /// with `label`, whose prefunded voting balance names `prefunded_index`.
    fn create_action(
        label: &str,
        prefunded_index: Option<&str>,
        platform_version: &PlatformVersion,
    ) -> DocumentCreateTransitionAction {
        let contract_fetch_info = Arc::new(DataContractFetchInfo::dpns_contract_fixture(
            platform_version.protocol_version,
        ));
        let data = domain_properties(label);

        let prefunded_voting_balance = prefunded_index.map(|index_name| {
            // Mirrors the transformer: the index is taken as given and its
            // values are extracted from the document data.
            let index_values = contract_fetch_info
                .contract
                .document_type_for_name("domain")
                .expect("expected the domain document type")
                .indexes()
                .get(index_name)
                .expect("expected the index to exist on the document type")
                .extract_values(&data);

            let vote_poll = ContestedDocumentResourceVotePollWithContractInfo {
                contract: DataContractOwnedResolvedInfo::DataContractFetchInfo(
                    contract_fetch_info.clone(),
                ),
                document_type_name: "domain".to_string(),
                index_name: index_name.to_string(),
                index_values,
            };

            (vote_poll, required_amount(platform_version))
        });

        // The totals the type's rules read, as the transformer reads them: none stored. From
        // DPNS v3 a domain counts the tombstones of its name (`nameIsNotTombstoned`)
        let aggregates: BTreeMap<AggregateRead, i128> = contract_fetch_info
            .contract
            .document_type_for_name("domain")
            .expect("expected the domain document type")
            .property_constraints()
            .values()
            .flat_map(|rule| rule.aggregate_reads())
            .map(|read| (read.clone(), 0))
            .collect();
        let property_constraint_reads = (!aggregates.is_empty()).then(|| {
            Box::new(PropertyConstraintReads {
                aggregates,
                stored_system_values: None,
            })
        });

        DocumentCreateTransitionAction::V0(DocumentCreateTransitionActionV0 {
            base: DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
                id: Identifier::from([0xAA; 32]),
                identity_contract_nonce: 1,
                document_type_name: "domain".to_string(),
                data_contract: contract_fetch_info,
                token_cost: None,
                gas_fees_paid_by: GasFeesPaidBy::default(),
                contract_gas_fees_paid_by: GasFeesPaidBy::default(),
                declared_action_fee: None,
                shielded_token_payment: None,
                external_token_payment: None,
            }),
            block_info: BlockInfo::default(),
            data,
            prefunded_voting_balance,
            current_store_contest_info: None,
            should_store_contest_info: None,
            property_constraint_reads,
            moderated: false,
            consumed_documents: Vec::new(),
            derived_index_values: None,
            decision_proposal: None,
            change_set: None,
        })
    }

    fn validate(
        action: &DocumentCreateTransitionAction,
        platform_version: &PlatformVersion,
    ) -> Vec<ConsensusError> {
        action
            .validate_structure(
                Identifier::from([0xBB; 32]),
                &BlockInfo::default(),
                Network::Mainnet,
                platform_version,
            )
            .expect("expected structure validation to run")
            .errors
    }

    fn contest_errors(errors: &[ConsensusError]) -> Vec<&StateError> {
        errors
            .iter()
            .filter_map(|error| match error {
                ConsensusError::StateError(
                    state_error @ (StateError::DocumentContestIndexMismatchError(_)
                    | StateError::DocumentContestNotRequiredError(_)
                    | StateError::DocumentContestNotPaidForError(_)),
                ) => Some(state_error),
                _ => None,
            })
            .collect()
    }

    /// The action of a DPNS contender stating `paid_amount` as its fund
    fn dpns_contender_action(
        paid_amount: Credits,
        platform_version: &PlatformVersion,
    ) -> DocumentCreateTransitionAction {
        let mut action = create_action(
            CONTESTED_LABEL,
            Some(CONTESTED_INDEX_NAME),
            platform_version,
        );
        let DocumentCreateTransitionAction::V0(action_data) = &mut action;
        action_data
            .prefunded_voting_balance
            .as_mut()
            .expect("prefunded contest")
            .1 = paid_amount;
        action
    }

    /// What a contender states is the most it pays, and what it has to pay depends on how many
    /// contenders the contest holds, so structure validation leaves the amount to state
    /// validation, which counts them
    #[test]
    fn should_leave_the_contested_dpns_fund_to_state_validation() {
        let platform_version = PlatformVersion::latest();
        let fund = required_amount(platform_version);
        for paid_amount in [0, 1, fund - 1, fund, fund + 1, 2 * fund] {
            let errors = validate(
                &dpns_contender_action(paid_amount, platform_version),
                platform_version,
            );
            assert!(
                contest_errors(&errors).is_empty(),
                "stating {paid_amount}: {errors:?}"
            );
        }
    }

    /// PROTOCOL_VERSION_13: a contender states exactly the contested document fund
    #[test]
    fn should_leave_the_contested_dpns_fund_to_state_validation_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("known version");
        let fund = required_amount(platform_version);
        assert_eq!(fund, 20_000_000_000);
        for paid_amount in [0, fund - 1, fund, fund + 1, 2 * fund] {
            let errors = validate(
                &dpns_contender_action(paid_amount, platform_version),
                platform_version,
            );
            let contest_errors = contest_errors(&errors);
            if paid_amount == fund {
                assert!(
                    contest_errors.is_empty(),
                    "stating {paid_amount}: {errors:?}"
                );
            } else {
                let [StateError::DocumentContestNotPaidForError(error)] = contest_errors.as_slice()
                else {
                    panic!("stating {paid_amount}: expected a fee error, got {errors:?}");
                };
                assert_eq!(error.expected_amount(), fund);
                assert_eq!(error.paid_amount(), paid_amount);
            }
        }
    }

    #[test]
    fn should_construct_dpns_transitions_with_the_protocol_contested_fee() {
        use dpp::document::{Document, DocumentV0};
        use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;

        for (protocol_version, expected_amount) in [(13, 20_000_000_000), (14, 10_000_000_000)] {
            let platform_version = PlatformVersion::get(protocol_version).expect("known version");
            let contract = DataContractFetchInfo::dpns_contract_fixture(protocol_version);
            let document_type = contract
                .contract
                .document_type_for_name("domain")
                .expect("domain type");

            for label in [CONTESTED_LABEL, NON_CONTESTED_LABEL] {
                let document = Document::V0(DocumentV0 {
                    id: Identifier::from([0xAA; 32]),
                    owner_id: Identifier::from([0xBB; 32]),
                    properties: domain_properties(label),
                    ..Default::default()
                });
                let DocumentCreateTransition::V0(transition) =
                    DocumentCreateTransition::from_document(
                        document,
                        document_type,
                        [0xCC; 32],
                        None,
                        1,
                        platform_version,
                        None,
                        None,
                    )
                    .expect("create transition");

                let expected = (label == CONTESTED_LABEL)
                    .then(|| (CONTESTED_INDEX_NAME.to_string(), expected_amount));
                assert_eq!(transition.prefunded_voting_balance, expected);
            }
        }
    }

    #[test]
    fn should_reject_a_prefunded_voting_balance_naming_another_index() {
        let platform_version = PlatformVersion::latest();

        let action = create_action(CONTESTED_LABEL, Some(OTHER_INDEX_NAME), platform_version);

        let errors = validate(&action, platform_version);

        let [ConsensusError::StateError(StateError::DocumentContestIndexMismatchError(error))] =
            errors.as_slice()
        else {
            panic!("expected a single DocumentContestIndexMismatchError, got {errors:?}");
        };
        assert_eq!(error.expected_index_name(), CONTESTED_INDEX_NAME);
        assert_eq!(error.provided_index_name(), OTHER_INDEX_NAME);
    }

    #[test]
    fn should_reject_a_prefunded_voting_balance_on_a_non_contested_document() {
        let platform_version = PlatformVersion::latest();

        let action = create_action(
            NON_CONTESTED_LABEL,
            Some(CONTESTED_INDEX_NAME),
            platform_version,
        );

        let errors = validate(&action, platform_version);

        let [ConsensusError::StateError(StateError::DocumentContestNotRequiredError(error))] =
            errors.as_slice()
        else {
            panic!("expected a single DocumentContestNotRequiredError, got {errors:?}");
        };
        assert_eq!(error.provided_index_name(), CONTESTED_INDEX_NAME);
    }

    #[test]
    fn should_still_reject_a_contested_document_that_was_not_paid_for() {
        let platform_version = PlatformVersion::latest();

        let action = create_action(CONTESTED_LABEL, None, platform_version);

        let errors = validate(&action, platform_version);

        assert!(
            matches!(
                contest_errors(&errors).as_slice(),
                [StateError::DocumentContestNotPaidForError(_)]
            ),
            "expected the contest to still be required to be paid for, got {errors:?}"
        );
    }

    #[test]
    fn should_accept_a_prefunded_voting_balance_naming_the_contested_index() {
        let platform_version = PlatformVersion::latest();

        let action = create_action(
            CONTESTED_LABEL,
            Some(CONTESTED_INDEX_NAME),
            platform_version,
        );

        // The property map above is deliberately minimal, so document property
        // validation is expected to complain; what must not appear is any
        // contest-related error.
        assert!(
            contest_errors(&validate(&action, platform_version)).is_empty(),
            "a prefunded voting balance naming the contested index must not be rejected as a contest error"
        );
    }

    /// The `electedCharter` properties of an application for the contract `[0x7A; 32]`.
    fn charter_application_properties() -> BTreeMap<String, Value> {
        BTreeMap::from([
            (
                "targetContractId".to_string(),
                Value::Identifier([0x7A; 32]),
            ),
            (
                "submittedCharterId".to_string(),
                Value::Identifier([0x5C; 32]),
            ),
            ("members".to_string(), Value::Array(vec![])),
        ])
    }

    /// The action the transformer builds for an application in a moderation election whose
    /// prefunded voting balance pays `paid_amount`, if any.
    fn charter_application_action(
        paid_amount: Option<Credits>,
        platform_version: &PlatformVersion,
    ) -> DocumentCreateTransitionAction {
        let contract_fetch_info =
            Arc::new(DataContractFetchInfo::moderation_charters_contract_fixture(
                platform_version.protocol_version,
            ));
        let data = charter_application_properties();
        let prefunded_voting_balance = paid_amount.map(|paid_amount| {
            let index_values = contract_fetch_info
                .contract
                .document_type_for_name(ELECTED_CHARTER_DOCUMENT_TYPE_NAME)
                .expect("expected the electedCharter document type")
                .indexes()
                .get("byTargetContract")
                .expect("expected the contested index")
                .extract_values(&data);
            (
                ContestedDocumentResourceVotePollWithContractInfo {
                    contract: DataContractOwnedResolvedInfo::DataContractFetchInfo(
                        contract_fetch_info.clone(),
                    ),
                    document_type_name: ELECTED_CHARTER_DOCUMENT_TYPE_NAME.to_string(),
                    index_name: "byTargetContract".to_string(),
                    index_values,
                },
                paid_amount,
            )
        });

        DocumentCreateTransitionAction::V0(DocumentCreateTransitionActionV0 {
            base: DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
                id: Identifier::from([0xAA; 32]),
                identity_contract_nonce: 1,
                document_type_name: ELECTED_CHARTER_DOCUMENT_TYPE_NAME.to_string(),
                data_contract: contract_fetch_info,
                token_cost: None,
                gas_fees_paid_by: GasFeesPaidBy::default(),
                contract_gas_fees_paid_by: GasFeesPaidBy::default(),
                declared_action_fee: None,
                shielded_token_payment: None,
                external_token_payment: None,
            }),
            block_info: BlockInfo::default(),
            data,
            prefunded_voting_balance,
            current_store_contest_info: None,
            should_store_contest_info: None,
            property_constraint_reads: Default::default(),
            moderated: false,
            consumed_documents: Vec::new(),
            derived_index_values: None,
            decision_proposal: None,
            change_set: None,
        })
    }

    /// An application in a moderation election stating no fund is refused with the moderation
    /// fund, 0.5 Dash; what one states is judged by state validation, which counts the
    /// applicants
    #[test]
    fn should_refuse_a_charter_application_stating_no_fund_with_the_moderation_fund() {
        let platform_version = PlatformVersion::latest();
        let moderation_fund = platform_version
            .fee_version
            .vote_resolution_fund_fees
            .moderation_vote_resolution_fund_required_amount;
        assert_eq!(moderation_fund, 50_000_000_000);

        for paid_amount in [
            None,
            Some(required_amount(platform_version)),
            Some(moderation_fund - 1),
            Some(moderation_fund + 1),
            Some(moderation_fund),
        ] {
            let action = charter_application_action(paid_amount, platform_version);
            let errors = validate(&action, platform_version);
            let contest_errors = contest_errors(&errors);
            if paid_amount.is_some() {
                assert!(contest_errors.is_empty(), "{errors:?}");
            } else {
                let [StateError::DocumentContestNotPaidForError(error)] = contest_errors.as_slice()
                else {
                    panic!("paid {paid_amount:?}: expected a fee error, got {errors:?}");
                };
                assert_eq!(error.expected_amount(), moderation_fund);
                assert_eq!(error.paid_amount(), 0);
            }
        }
    }

    #[test]
    fn should_construct_charter_applications_with_the_moderation_fund() {
        use dpp::document::{Document, DocumentV0};
        use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;

        let platform_version = PlatformVersion::latest();
        let contract = DataContractFetchInfo::moderation_charters_contract_fixture(
            platform_version.protocol_version,
        );
        let document_type = contract
            .contract
            .document_type_for_name(ELECTED_CHARTER_DOCUMENT_TYPE_NAME)
            .expect("electedCharter type");
        let document = Document::V0(DocumentV0 {
            id: Identifier::from([0xAA; 32]),
            owner_id: Identifier::from([0xBB; 32]),
            properties: charter_application_properties(),
            ..Default::default()
        });
        let DocumentCreateTransition::V0(transition) = DocumentCreateTransition::from_document(
            document,
            document_type,
            [0xCC; 32],
            None,
            1,
            platform_version,
            None,
            None,
        )
        .expect("create transition");

        assert_eq!(
            transition.prefunded_voting_balance,
            Some(("byTargetContract".to_string(), 50_000_000_000))
        );
    }

    /// The cross-check is consensus-relevant, so it must not apply before its
    /// protocol version: v0 accepted both shapes rejected above.
    #[test]
    fn should_not_cross_check_the_index_before_its_protocol_version() {
        let platform_version = PlatformVersion::get(PROTOCOL_VERSION_BEFORE_CROSS_CHECK)
            .expect("expected a platform version before the cross-check");

        assert_eq!(
            platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .batch_state_transition
                .document_create_transition_structure_validation,
            0
        );

        let mismatched = create_action(CONTESTED_LABEL, Some(OTHER_INDEX_NAME), platform_version);
        assert!(
            contest_errors(&validate(&mismatched, platform_version)).is_empty(),
            "the index name was not cross-checked before the cross-check protocol version"
        );

        let not_contested = create_action(
            NON_CONTESTED_LABEL,
            Some(CONTESTED_INDEX_NAME),
            platform_version,
        );
        assert!(
            contest_errors(&validate(&not_contested, platform_version)).is_empty(),
            "an unnecessary prefunded voting balance was not rejected before the cross-check protocol version"
        );
    }
}
