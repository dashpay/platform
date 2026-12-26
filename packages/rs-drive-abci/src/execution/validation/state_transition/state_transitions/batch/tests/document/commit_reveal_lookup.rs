//! Commit and reveal through a `refersTo` whose `propertyAgreement` holds a
//! function (protocol version 14), through the full ABCI pipeline. The
//! fixture's `preorder` holds a commitment, `saltedDomainHash`, under a unique
//! index, as the DPNS preorder does. Its `domain`'s `preorderSalt` refers to
//! one found through that index, whose `saltedDomainHash` the agreement pins to
//! the `sys.hash.sha256d` of `preorderSalt ++ normalizedLabel ++ "." ++
//! parentDomainName`, byte for byte the hash the DPNS create trigger computes
//! for a name under a parent. The reveal must be the writer's own commitment
//! (`$ownerId` agreement), from an earlier block (`minimumAgeBlocks: 1`), and
//! consumes it. `openClaim` reveals the sha256d of `preorderSalt ++ label`
//! through `ownerRefersTo` and demands nothing more.
//! `renewal` is a mutable type whose `ownerRefersTo` is an `allOf` of such a
//! reveal, which consumes, and of the writer's `membership`, a deletable
//! lookup every replace asks for again. `saltedNote` is a mutable type whose
//! transient salt reveals the sha256d of `preorderSalt ++ label ++ "/" ++
//! secret`, `secret` transient too, and consumes it. `nestedClaim` reveals
//! through a salt inside an object, `meta.salt`. `ticket` reveals, through its
//! transient `secret`, an earlier ticket of its writer, and consumes it.
//! A `post` added by some tests reads its `authorHandle` string into a `findBy`
//! as is, no function, finding a `handle` by its unique `name`.

use super::*;

mod commit_reveal_lookup_tests {
    use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
    use super::*;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::serialization::Signable;
    use crate::execution::types::check_tx_reservation::CheckTxReservation;
    use crate::execution::types::execution_operation::{RetrieveIdentityInfo, ValidationOperation};
    use crate::execution::validation::state_transition::check_tx_verification::v0::{next_block_info, reserve_unvalidated_state_work};
    use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
    use crate::execution::validation::state_transition::ValidationMode;
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::DocumentReferenceValidation;
    use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::fetch_document_with_id;
    use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
    use crate::platform_types::platform::PlatformStateRef;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::contract_groups::{join_group, register_group, single_owner_info};
    use crate::test::helpers::setup::TempPlatform;
    use dpp::contract_group::ContractGroupMember;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::signature::SignatureError;
    use dpp::data_contract::document_type::{
        DocumentPropertyReferenceTarget, DocumentTypeRef, PropertyReference, ReferenceHolder,
    };
    use dpp::document::Document;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::prelude::{DataContract, IdentityNonce};
    use dpp::tests::json_document::json_document_to_json_value;
    use dpp::state_transition::StateTransition;
    use dpp::tokens::calculate_token_id;
    use crate::execution::validation::state_transition::tests::add_tokens_to_identity;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use dpp::tokens::token_payment_info::TokenPaymentInfo;
    use super::super::gas_sponsorship::gas_sponsorship_tests::signed_pair;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::{check_tx::{check, ITEM_HEIGHTS}, version as batch_version};
    use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
    use crate::execution::types::execution_event::ExecutionEvent;
    use crate::execution::validation::state_transition::check_tx_verification::{
        state_transition_to_execution_event_for_check_tx, CheckTxExecutionEvent,
    };
    use dpp::prelude::UserFeeIncrease;
    use dpp::fee::fee_result::FeeResult;
    use dpp::fee::Credits;
    use dpp::data_contract::document_type::HashFunction;
    use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::v0::choose_first_scan_budget;
    use crate::platform_types::platform::PlatformRef;
    use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
    use dpp::util::hash::hash_double;
    use dpp::version::DefaultForPlatformVersion;
    use drive::query::DriveDocumentQuery;
    use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::{DocumentBaseTransitionAction, DocumentBaseTransitionActionV0};
    use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::ConsumedLookupDocument;
    use dpp::validation::SimpleConsensusValidationResult;
    use dpp::platform_value::string_encoding::Encoding;
    use simple_signer::signer::SimpleSigner;
    use std::collections::{BTreeMap, BTreeSet};

    const CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-commit-reveal.json";

    /// The block commitments are made in.
    const COMMIT_HEIGHT: u64 = 10;

    /// The next block, where a commitment made in [`COMMIT_HEIGHT`] is old
    /// enough for the `domain` reveal's `minimumAgeBlocks: 1`.
    const REVEAL_HEIGHT: u64 = COMMIT_HEIGHT + 1;

    /// Block `height`, a second after the one before it.
    fn block(height: u64) -> BlockInfo {
        BlockInfo {
            time_ms: 1_700_000_000_000 + height * 1_000,
            height,
            ..BlockInfo::default()
        }
    }

    /// The committer, an identity copying what the committer revealed, and a third.
    #[derive(Clone, Copy)]
    enum Who {
        Alice,
        Mallory,
        Carol,
    }

    struct Writer {
        identity: Identity,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        /// The identity contract nonce the next transition uses; every
        /// processed transition consumes one, a refused one included.
        next_nonce: IdentityNonce,
    }

    struct CommitRevealFixture {
        platform: TempPlatform<MockCoreRPCLike>,
        /// The protocol version the chain runs and every write is processed at.
        platform_version: &'static PlatformVersion,
        contract: DataContract,
        rng: StdRng,
        alice: Writer,
        mallory: Writer,
        carol: Writer,
    }

    impl CommitRevealFixture {
        fn new() -> Self {
            Self::new_with(|_| {})
        }

        /// The fixture with `change` applied to the contract's JSON before it is parsed.
        fn new_with(change: impl FnOnce(&mut serde_json::Value)) -> Self {
            Self::new_at(PlatformVersion::latest(), change)
        }

        /// The fixture on a chain at `platform_version`, with `change` applied to the
        /// contract's JSON before it is parsed.
        fn new_at(
            platform_version: &'static PlatformVersion,
            change: impl FnOnce(&mut serde_json::Value),
        ) -> Self {
            Self::new_at_owned_by(platform_version, None, change)
        }

        /// [`Self::new_with`], the contract owned by `owner`, when named.
        fn new_owned_by(owner: Who, change: impl FnOnce(&mut serde_json::Value)) -> Self {
            Self::new_at_owned_by(PlatformVersion::latest(), Some(owner), change)
        }

        /// [`Self::new_at`], the contract owned by `owner`, when named.
        fn new_at_owned_by(
            platform_version: &'static PlatformVersion,
            owner: Option<Who>,
            change: impl FnOnce(&mut serde_json::Value),
        ) -> Self {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut writer = |seed| {
                let (identity, signer, key) =
                    setup_identity(&mut platform, seed, dash_to_credits!(0.5));
                Writer {
                    identity,
                    signer,
                    key,
                    next_nonce: 1,
                }
            };
            let alice = writer(4711);
            let mallory = writer(4712);
            let carol = writer(4716);

            // Parsed with full validation, so the contract-level lookup checks
            // run on the fixture too
            let mut contract_json =
                json_document_to_json_value(CONTRACT_PATH).expect("expected the contract json");
            if let Some(owner) = owner {
                let owner = match owner {
                    Who::Alice => &alice,
                    Who::Mallory => &mallory,
                    Who::Carol => &carol,
                };
                contract_json["ownerId"] =
                    serde_json::json!(owner.identity.id().to_string(Encoding::Base58));
            }
            change(&mut contract_json);
            let contract = DataContract::from_json(contract_json, true, platform_version)
                .expect("expected to parse the contract");
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");

            Self {
                platform,
                platform_version,
                contract,
                rng: StdRng::seed_from_u64(9061),
                alice,
                mallory,
                carol,
            }
        }

        fn id(&self, who: Who) -> Identifier {
            match who {
                Who::Alice => self.alice.identity.id(),
                Who::Mallory => self.mallory.identity.id(),
                Who::Carol => self.carol.identity.id(),
            }
        }

        /// The writer `who` signs with.
        fn writer(&mut self, who: Who) -> &mut Writer {
            match who {
                Who::Alice => &mut self.alice,
                Who::Mallory => &mut self.mallory,
                Who::Carol => &mut self.carol,
            }
        }

        fn process(
            &self,
            transition: &StateTransition,
            height: u64,
        ) -> StateTransitionExecutionResult {
            let platform_version = self.platform_version;
            let platform_state = self.platform.state.load();
            let serialized = transition
                .serialize_to_bytes()
                .expect("expected the transition to serialize");
            let transaction = self.platform.drive.grove.start_transaction();
            let processing_result = self
                .platform
                .platform
                .process_raw_state_transitions(
                    &[serialized],
                    &platform_state,
                    &block(height),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition");
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit the transaction");
            processing_result.into_execution_results().remove(0)
        }

        /// Creates a `type_name` document owned by `who` in block `height`,
        /// with `values` set over the random required ones and `absent`
        /// removed, and returns it with the result.
        async fn create(
            &mut self,
            who: Who,
            type_name: &str,
            values: &[(&str, Value)],
            absent: &[&str],
            height: u64,
        ) -> (Document, StateTransitionExecutionResult) {
            let contract = self.contract.clone();
            self.create_in(&contract, who, type_name, values, absent, height)
                .await
        }

        /// [`Self::create`] for a document type of `contract`, applied to the platform.
        async fn create_in(
            &mut self,
            contract: &DataContract,
            who: Who,
            type_name: &str,
            values: &[(&str, Value)],
            absent: &[&str],
            height: u64,
        ) -> (Document, StateTransitionExecutionResult) {
            let (document, transition) = self
                .creation_transition(contract, who, type_name, values, absent, None)
                .await;
            let result = self.process(&transition, height);
            (document, result)
        }

        /// `who`'s create of a `type_name` of `contract` with `values`, `absent` removed,
        /// carrying `token_payment_info`, signed and not processed.
        async fn creation_transition(
            &mut self,
            contract: &DataContract,
            who: Who,
            type_name: &str,
            values: &[(&str, Value)],
            absent: &[&str],
            token_payment_info: Option<TokenPaymentInfo>,
        ) -> (Document, StateTransition) {
            self.creation_transition_raising_fees(
                contract,
                who,
                type_name,
                values,
                absent,
                token_payment_info,
                0,
            )
            .await
        }

        /// [`Self::creation_transition`] with the fees raised by `user_fee_increase` percent.
        #[allow(clippy::too_many_arguments)]
        async fn creation_transition_raising_fees(
            &mut self,
            contract: &DataContract,
            who: Who,
            type_name: &str,
            values: &[(&str, Value)],
            absent: &[&str],
            token_payment_info: Option<TokenPaymentInfo>,
            user_fee_increase: UserFeeIncrease,
        ) -> (Document, StateTransition) {
            let platform_version = self.platform_version;
            let owner_id = self.id(who);
            let document_type = contract
                .document_type_for_name(type_name)
                .expect("expected the document type");
            let entropy = Bytes32::random_with_rng(&mut self.rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut self.rng,
                    owner_id,
                    entropy,
                    DocumentFieldFillType::DoNotFillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random document");
            for (property, value) in values {
                document.set(property, value.clone());
            }
            for property in absent {
                document.remove(property);
            }
            let writer = self.writer(who);
            let nonce = writer.next_nonce;
            writer.next_nonce += 1;
            document
                .set_id_for_creation(document_type, &entropy.0, nonce, platform_version)
                .expect("expected to set the document id");
            let transition = BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                document_type,
                entropy.0,
                &writer.key,
                nonce,
                user_fee_increase,
                token_payment_info,
                &writer.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the create transition");
            (document, transition)
        }

        /// The codes of the errors check tx refuses `transition` with on its first check,
        /// judged at the block after the platform's last one.
        fn check_tx(&self, transition: &StateTransition) -> Vec<u32> {
            self.check_tx_at(transition, FirstTimeCheck).0
        }

        /// The codes of the errors check tx at `level` refuses `transition` with, and the fee
        /// it estimated when it got that far.
        fn check_tx_at(
            &self,
            transition: &StateTransition,
            level: CheckTxLevel,
        ) -> (Vec<u32>, Option<FeeResult>) {
            self.check_tx_at_version(transition, level, self.platform_version)
        }

        /// [`Self::check_tx_at`] at `platform_version`, which may differ from the chain's in a
        /// value only check tx reads.
        fn check_tx_at_version(
            &self,
            transition: &StateTransition,
            level: CheckTxLevel,
            platform_version: &PlatformVersion,
        ) -> (Vec<u32>, Option<FeeResult>) {
            let state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            let raw = transition
                .serialize_to_bytes()
                .expect("expected the transition to serialize");
            let result = self
                .platform
                .check_tx(&raw, level, &platform_ref, platform_version)
                .expect("expected to check the transaction");
            let codes = result.errors.iter().map(|error| error.code()).collect();
            (codes, result.data.and_then(|check| check.fee_result))
        }

        /// Sets `who`'s balance to `credits`.
        fn set_balance(&self, who: Who, credits: Credits) {
            let platform_version = self.platform_version;
            let id = self.id(who).to_buffer();
            let balance = self
                .platform
                .drive
                .fetch_identity_balance(id, None, platform_version)
                .expect("expected to fetch the balance")
                .expect("expected a balance");
            if balance > credits {
                self.platform
                    .drive
                    .remove_from_identity_balance(
                        id,
                        balance - credits,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to lower the balance");
            } else if credits > balance {
                self.platform
                    .drive
                    .add_to_identity_balance(
                        id,
                        credits - balance,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to raise the balance");
            }
        }

        /// A preorder by `who` in block `height` committing to `salt ++ name`.
        async fn commit(&mut self, who: Who, salt: [u8; 32], name: &str, height: u64) -> Document {
            let (preorder, result) = self
                .create(
                    who,
                    "preorder",
                    &[("saltedDomainHash", salted_hash(&salt, name))],
                    &[],
                    height,
                )
                .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            preorder
        }

        /// A `domain` by `who` in block `height` with `values`, `absent`
        /// removed.
        async fn reveal_domain(
            &mut self,
            who: Who,
            values: Vec<(&str, Value)>,
            absent: &[&str],
            height: u64,
        ) -> StateTransitionExecutionResult {
            self.create(who, "domain", &values, absent, height).await.1
        }

        /// Replaces `document`, as last accepted, with `change` applied, as
        /// `who`, its owner, in block `height`.
        async fn replace(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            change: impl FnOnce(&mut Document),
            height: u64,
        ) -> StateTransitionExecutionResult {
            let transition = self
                .replacement_transition(who, type_name, document, change)
                .await;
            self.process(&transition, height)
        }

        async fn replacement_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            change: impl FnOnce(&mut Document),
        ) -> StateTransition {
            let platform_version = self.platform_version;
            let mut replacement = document.clone();
            replacement
                .increment_revision()
                .expect("the revision increments");
            change(&mut replacement);
            let contract = self.contract.clone();
            let document_type = contract
                .document_type_for_name(type_name)
                .expect("expected the document type");
            let writer = self.writer(who);
            let nonce = writer.next_nonce;
            writer.next_nonce += 1;
            BatchTransition::new_document_replacement_transition_from_document(
                replacement,
                document_type,
                &writer.key,
                nonce,
                0,
                None,
                &writer.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the replace transition")
        }

        /// Deletes `document`, a `type_name` document, as `who`, its owner, in block
        /// `height`.
        async fn delete(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            height: u64,
        ) -> StateTransitionExecutionResult {
            let platform_version = self.platform_version;
            let contract = self.contract.clone();
            let document_type = contract
                .document_type_for_name(type_name)
                .expect("expected the document type");
            let writer = self.writer(who);
            let nonce = writer.next_nonce;
            writer.next_nonce += 1;
            // Signed by the writer, the document's owner or an identity a type's permissions
            // let delete it
            let options = StateTransitionCreationOptions {
                signer_identity_id: Some(writer.identity.id()),
                ..Default::default()
            };
            let transition = BatchTransition::new_document_deletion_transition_from_document(
                document.clone(),
                document_type,
                &writer.key,
                nonce,
                0,
                None,
                &writer.signer,
                platform_version,
                Some(options),
            )
            .await
            .expect("expected the delete transition");
            self.process(&transition, height)
        }

        /// Whether the `preorder` with `id` is in state.
        fn preorder_exists(&self, id: Identifier) -> bool {
            self.document_exists("preorder", id)
        }

        /// Whether the `type_name` document with `id` is in state.
        fn document_exists(&self, type_name: &str, id: Identifier) -> bool {
            let platform_version = self.platform_version;
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            fetch_document_with_id(
                &self.platform.drive,
                &self.contract,
                self.contract
                    .document_type_for_name(type_name)
                    .expect("expected the document type"),
                id,
                &BlockInfo::default().epoch,
                &mut execution_context,
                None,
                platform_version,
            )
            .expect("expected to fetch the document")
            .is_some()
        }

        /// The references of a `type_name` document holding `data`, written by `writer` in
        /// block `height` (a create when `changed_fields` is `None`, one opening or joining a
        /// contest when `opens_or_joins_contest`), validated as the document create and replace
        /// state validations do at `platform_version`, with the operations it billed and the
        /// documents it would consume.
        #[allow(clippy::too_many_arguments)]
        fn validate_references(
            &self,
            type_name: &str,
            data: &BTreeMap<String, Value>,
            writer: Identifier,
            changed_fields: Option<&BTreeSet<String>>,
            opens_or_joins_contest: bool,
            height: u64,
            platform_version: &PlatformVersion,
        ) -> (
            SimpleConsensusValidationResult,
            StateTransitionExecutionContext,
            Vec<ConsumedLookupDocument>,
        ) {
            self.validate_references_as(
                type_name,
                data,
                writer,
                writer,
                changed_fields,
                opens_or_joins_contest,
                height,
                platform_version,
            )
        }

        /// [`Self::validate_references`] with `owner`, the owner a lookup reads, and `actor`,
        /// the identity signing the write, handed apart.
        #[allow(clippy::too_many_arguments)]
        fn validate_references_as(
            &self,
            type_name: &str,
            data: &BTreeMap<String, Value>,
            owner: Identifier,
            actor: Identifier,
            changed_fields: Option<&BTreeSet<String>>,
            opens_or_joins_contest: bool,
            height: u64,
            platform_version: &PlatformVersion,
        ) -> (
            SimpleConsensusValidationResult,
            StateTransitionExecutionContext,
            Vec<ConsumedLookupDocument>,
        ) {
            let (_, contract_fetch_info) = self
                .platform
                .drive
                .get_contract_with_fetch_info_and_fee(
                    self.contract.id().to_buffer(),
                    None,
                    false,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the contract");
            let base = DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
                id: Identifier::from([0xAA; 32]),
                identity_contract_nonce: 1,
                document_type_name: type_name.to_string(),
                data_contract: contract_fetch_info.expect("the contract is in state"),
                token_cost: None,
                shielded_token_payment: None,
                external_token_payment: None,
                gas_fees_paid_by: GasFeesPaidBy::default(),
                contract_gas_fees_paid_by: GasFeesPaidBy::default(),
                declared_action_fee: None,
            });
            let platform_state = self.platform.state.load();
            let platform_ref = PlatformStateRef {
                drive: &self.platform.drive,
                state: &platform_state,
                config: &self.platform.config,
            };
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let mut consumed = Vec::new();
            let result = base
                .validate_document_references(
                    data,
                    owner,
                    actor,
                    Some(owner),
                    &DocumentSystemValues::default(),
                    changed_fields,
                    None,
                    opens_or_joins_contest,
                    &platform_ref,
                    &block(height),
                    &mut consumed,
                    None,
                    &mut BTreeMap::new(),
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("expected the references to be validated");
            (result, execution_context, consumed)
        }
    }

    /// The commitment to `salt ++ name`: its sha256d, as the DPNS create
    /// trigger computes a preorder's `saltedDomainHash`.
    fn salted_hash(salt: &[u8; 32], name: &str) -> Value {
        let mut preimage = salt.to_vec();
        preimage.extend_from_slice(name.as_bytes());
        Value::Bytes32(hash_double(preimage))
    }

    /// A subdomain `label` of `parent`, revealing `salt`.
    fn subdomain<'a>(
        label: &str,
        normalized_label: &str,
        parent: &str,
        salt: [u8; 32],
    ) -> Vec<(&'a str, Value)> {
        vec![
            ("label", label.into()),
            ("normalizedLabel", normalized_label.into()),
            ("parentDomainName", parent.into()),
            ("preorderSalt", Value::Bytes32(salt)),
        ]
    }

    /// The key a `domain` revealing `salt` for `normalized_label` under
    /// `parent` computes: the commitment [`salted_hash`] makes to
    /// `salt ++ normalized_label.parent`.
    fn revealed_key(salt: [u8; 32], normalized_label: &str, parent: &str) -> Identifier {
        let Value::Bytes32(hash) = salted_hash(&salt, &format!("{normalized_label}.{parent}"))
        else {
            unreachable!("a salted hash is 32 bytes");
        };
        Identifier::from(hash)
    }

    /// A paid refusal of the domain salt's `refersTo` with
    /// `ReferencedEntityNotFoundError` (40120): no commitment matches `key`,
    /// what the create reveals.
    fn assert_no_commitment(result: StateTransitionExecutionResult, key: Identifier) {
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(e)),
                ..
            } if e.path() == "preorderSalt"
                && *e.entity_id() == key
                && matches!(
                    e.entity_type(),
                    DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
                ),
            "expected 40120 at preorderSalt"
        );
    }

    /// The protocol versions a consume is pinned at: 14 runs document reference validation 0
    /// and the create conversion 0, which delete a consumed document by its id, and 15 runs
    /// their generation 1, which deletes it from what its lookup read.
    const CONSUME_PROTOCOL_VERSIONS: [u32; 2] = [14, 15];

    /// The fixture contract with a `preorder` only a consume deletes
    /// (`canBeDeleted: "onlyWhenConsumed"`).
    fn preorder_only_consumed(contract: &mut serde_json::Value) {
        contract["documentSchemas"]["preorder"]["canBeDeleted"] =
            serde_json::json!("onlyWhenConsumed");
    }

    /// [`preorder_only_consumed`], with a `domain` contested by its normalized label, so a
    /// reveal joins a contest and its consumed commitments are deleted beside the contest's own
    /// trees rather than with a plain insert.
    fn contested_domain_and_preorder_only_consumed(contract: &mut serde_json::Value) {
        preorder_only_consumed(contract);
        contract["documentSchemas"]["domain"]["indices"] = serde_json::json!([{
            "name": "byNormalizedLabel",
            "properties": [{ "normalizedLabel": "asc" }],
            "unique": true,
            "contested": label_contest()
        }]);
    }

    /// The `contested` of a unique index holding `normalizedLabel`: a document whose label
    /// matches the DPNS contested pattern goes to a masternode vote.
    fn label_contest() -> serde_json::Value {
        serde_json::json!({
            "fieldMatches": [
                { "field": "normalizedLabel", "regexPattern": "^[a-zA-Z01-]{3,19}$" }
            ],
            "resolution": 0
        })
    }

    #[tokio::test]
    async fn should_create_a_domain_revealing_its_writers_old_enough_commitment_and_consume_it() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let mut fixture = CommitRevealFixture::new_at(
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
                |_| {},
            );
            let alice = fixture.id(Who::Alice);
            let salt = [0x11; 32];
            let preorder = fixture
                .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                .await;
            assert!(fixture.preorder_exists(preorder.id()));

            let result = fixture
                .reveal_domain(
                    Who::Alice,
                    subdomain("Alice", "al1ce", "dash", salt),
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;

            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result
            else {
                panic!("expected the reveal to be accepted at {protocol_version}, got {result:?}");
            };
            // The commitment is gone, deleted with the create, and its storage is
            // refunded to its owner, the writer
            assert!(
                !fixture.preorder_exists(preorder.id()),
                "expected the commitment consumed at {protocol_version}"
            );
            assert!(
                fee_result
                    .fee_refunds
                    .calculate_refunds_amount_for_identity(alice)
                    .is_some_and(|refund| refund > 0),
                "expected the consumed commitment's storage to be refunded to its owner at \
                 {protocol_version}"
            );

            // A second reveal of the same commitment finds nothing
            let result = fixture
                .reveal_domain(
                    Who::Alice,
                    subdomain("Alice", "al1ce", "dash", salt),
                    &[],
                    REVEAL_HEIGHT + 1,
                )
                .await;
            assert_no_commitment(result, revealed_key(salt, "al1ce", "dash"));
        }
    }

    /// `canBeDeleted: "onlyWhenConsumed"` on the commitment: its owner can not take it back
    /// with a delete, and the reveal still consumes it.
    #[tokio::test]
    async fn should_consume_a_commitment_its_owner_can_not_delete() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let mut fixture = CommitRevealFixture::new_at(
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
                preorder_only_consumed,
            );
            let alice = fixture.id(Who::Alice);
            let salt = [0x15; 32];
            let preorder = fixture
                .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                .await;

            let result = fixture
                .delete(Who::Alice, "preorder", &preorder, COMMIT_HEIGHT)
                .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::InvalidDocumentTransitionActionError(_)
                    ),
                    ..
                },
                "expected the owner's delete refused at {protocol_version}"
            );
            assert!(fixture.preorder_exists(preorder.id()));

            let result = fixture
                .reveal_domain(
                    Who::Alice,
                    subdomain("Alice", "al1ce", "dash", salt),
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result
            else {
                panic!("expected the reveal to be accepted at {protocol_version}, got {result:?}");
            };
            // Consumed as a delete by its owner would be: gone, its storage refunded to its
            // owner
            assert!(
                !fixture.preorder_exists(preorder.id()),
                "expected the commitment consumed at {protocol_version}"
            );
            assert!(
                fee_result
                    .fee_refunds
                    .calculate_refunds_amount_for_identity(alice)
                    .is_some_and(|refund| refund > 0),
                "expected the consumed commitment's storage to be refunded to its owner at \
                 {protocol_version}"
            );
        }
    }

    /// The same through a contested create, whose consumed commitments are deleted beside
    /// the contest's own trees rather than with a plain insert.
    #[tokio::test]
    async fn should_consume_a_commitment_its_owner_can_not_delete_through_a_contested_create() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let mut fixture = CommitRevealFixture::new_at(
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
                contested_domain_and_preorder_only_consumed,
            );
            let alice = fixture.id(Who::Alice);
            let salt = [0x16; 32];
            let preorder = fixture
                .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                .await;

            let (domain, result) = fixture
                .create(
                    Who::Alice,
                    "domain",
                    &subdomain("Alice", "al1ce", "dash", salt),
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result
            else {
                panic!(
                    "expected the contested reveal to be accepted at {protocol_version}, got \
                     {result:?}"
                );
            };
            // The domain waits in its contest, not in the type's storage, and the commitment is
            // consumed, its storage refunded to its owner
            assert!(!fixture.document_exists("domain", domain.id()));
            assert!(
                !fixture.preorder_exists(preorder.id()),
                "expected the commitment consumed at {protocol_version}"
            );
            assert!(
                fee_result
                    .fee_refunds
                    .calculate_refunds_amount_for_identity(alice)
                    .is_some_and(|refund| refund > 0),
                "expected the consumed commitment's storage to be refunded to its owner at \
                 {protocol_version}"
            );
        }
    }

    /// The fees of a reveal consuming its commitment, through a plain and through a contested
    /// create: the processing fee, the storage fee and the refund of the consumed commitment's
    /// storage to its owner. At 15 the create deletes the commitment from what its lookup read,
    /// so it pays one read of it fewer than at 14; the storage fee and the refund are the same.
    ///
    /// The contested create still costs more at 15 than at 14. The decision proposals contract,
    /// registered at genesis from 15, holds contests of its own (the choices of a multiple
    /// choice proposal), so the tree of contracts holding contests has one entry more, and a
    /// write below it pays for the larger tree: 50_100 credits here.
    #[tokio::test]
    async fn should_pin_the_fees_of_a_consume_through_a_plain_and_a_contested_create() {
        // A fee of a reveal: processing, storage, and the refund to the commitment's owner
        type Fees = (Credits, Credits, Credits);
        let mut measured: Vec<(u32, Fees, Fees)> = Vec::new();
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fees = Vec::new();
            for contested in [false, true] {
                let mut fixture = CommitRevealFixture::new_at(platform_version, |contract| {
                    if contested {
                        contested_domain_and_preorder_only_consumed(contract)
                    } else {
                        preorder_only_consumed(contract)
                    }
                });
                let alice = fixture.id(Who::Alice);
                let salt = [0x17; 32];
                fixture
                    .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                    .await;
                let result = fixture
                    .reveal_domain(
                        Who::Alice,
                        subdomain("Alice", "al1ce", "dash", salt),
                        &[],
                        REVEAL_HEIGHT,
                    )
                    .await;
                let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result
                else {
                    panic!(
                        "expected the reveal (contested {contested}) to be accepted at \
                         {protocol_version}, got {result:?}"
                    );
                };
                fees.push((
                    fee_result.processing_fee,
                    fee_result.storage_fee,
                    fee_result
                        .fee_refunds
                        .calculate_refunds_amount_for_identity(alice)
                        .unwrap_or_default(),
                ));
            }
            measured.push((protocol_version, fees[0], fees[1]));
        }
        // Each row: the protocol version, then the plain create's fees, then the contested
        // create's
        assert_eq!(
            measured,
            vec![
                (
                    14,
                    (1_777_440, 9_720_000, 15_181_239),
                    (3_489_420, 75_411_000, 15_181_239)
                ),
                (
                    15,
                    (1_720_940, 9_720_000, 15_181_239),
                    (3_483_060, 75_411_000, 15_181_239)
                ),
            ]
        );
    }

    #[tokio::test]
    async fn should_refuse_a_domain_revealing_no_commitment() {
        let mut fixture = CommitRevealFixture::new();
        fixture
            .commit(Who::Alice, [0x11; 32], "al1ce.dash", COMMIT_HEIGHT)
            .await;

        // Another salt, and another name: neither was committed to
        for (values, key) in [
            (
                subdomain("Alice", "al1ce", "dash", [0x12; 32]),
                revealed_key([0x12; 32], "al1ce", "dash"),
            ),
            (
                subdomain("Bob", "b0b", "dash", [0x11; 32]),
                revealed_key([0x11; 32], "b0b", "dash"),
            ),
        ] {
            let result = fixture
                .reveal_domain(Who::Alice, values, &[], REVEAL_HEIGHT)
                .await;
            assert_no_commitment(result, key);
        }
    }

    #[tokio::test]
    async fn should_refuse_a_domain_revealing_another_identitys_commitment() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x11; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;

        // Mallory copies what Alice's create reveals: the commitment exists and
        // is old enough, but it is not Mallory's
        let result = fixture
            .reveal_domain(
                Who::Mallory,
                subdomain("Alice", "al1ce", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(e)
                ),
                ..
            } if e.path() == "preorderSalt"
                && e.referring_property() == "$ownerId"
                && e.referenced_property() == "$ownerId"
        );
        // The refused create consumed nothing
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// From protocol version 16 the writer gate may name the actor, `$actorId`, the identity
    /// signing the reveal: the commitment must be its own. A copy of Alice's reveal by Mallory
    /// is refused as a mismatch of the actor; Alice's own reveal consumes the commitment.
    #[tokio::test]
    async fn should_judge_a_reveal_whose_writer_gate_names_the_actor() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            contract["documentSchemas"]["domain"]["properties"]["preorderSalt"]["refersTo"]
                ["where"] = serde_json::json!({ "$ownerId": "$actorId" });
        });
        let salt = [0x12; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;

        let result = fixture
            .reveal_domain(
                Who::Mallory,
                subdomain("Alice", "al1ce", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(e)
                ),
                ..
            } if e.path() == "preorderSalt"
                && e.referring_property() == "$actorId"
                && e.referenced_property() == "$ownerId"
        );
        assert!(fixture.preorder_exists(preorder.id()));

        let result = fixture
            .reveal_domain(
                Who::Alice,
                subdomain("Alice", "al1ce", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.preorder_exists(preorder.id()));
    }

    /// From protocol version 16 a `findBy` function may hash the actor, `$actorId`, the
    /// identity signing the reveal: a commitment made for Alice is found by Alice's reveal
    /// alone, and Mallory's reveal of the same values computes another key and finds nothing.
    #[tokio::test]
    async fn should_judge_a_reveal_whose_key_hashes_the_actor() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            contract["documentSchemas"]["openClaim"]["ownerRefersTo"]["findBy"]
                ["saltedDomainHash"]["params"] =
                serde_json::json!(["preorderSalt", "label", "$actorId"]);
        });
        let salt = [0x32; 32];
        let committed_for = |who: Identifier| {
            let mut preimage = salt.to_vec();
            preimage.extend_from_slice(b"claim");
            preimage.extend_from_slice(who.as_slice());
            hash_double(preimage)
        };
        let alice = fixture.id(Who::Alice);
        let (preorder, result) = fixture
            .create(
                Who::Alice,
                "preorder",
                &[("saltedDomainHash", Value::Bytes32(committed_for(alice)))],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let claim = vec![
            ("label", "claim".into()),
            ("preorderSalt", Value::Bytes32(salt)),
        ];

        let (_, result) = fixture
            .create(Who::Mallory, "openClaim", &claim, &[], REVEAL_HEIGHT)
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );

        let (_, result) = fixture
            .create(Who::Alice, "openClaim", &claim, &[], REVEAL_HEIGHT)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// Handed an owner and an actor that differ, document reference validation 2 reads each
    /// from its own value: a writer gate naming `$actorId` holds for the actor whose commitment
    /// it is, whoever the owner, and fails for any other actor, Alice's commitment owned.
    #[tokio::test]
    async fn should_read_the_actor_not_the_owner_where_a_gate_names_the_actor() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            contract["documentSchemas"]["domain"]["properties"]["preorderSalt"]["refersTo"]
                ["where"] = serde_json::json!({ "$ownerId": "$actorId" });
        });
        let salt = [0x13; 32];
        fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;
        let data: BTreeMap<String, Value> = subdomain("Alice", "al1ce", "dash", salt)
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let (alice, mallory) = (fixture.id(Who::Alice), fixture.id(Who::Mallory));
        let platform_version = PlatformVersion::latest();
        let (result, _, _) = fixture.validate_references_as(
            "domain",
            &data,
            mallory,
            alice,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );
        assert!(result.is_valid(), "the actor is the committer: {result:?}");
        let (result, _, _) = fixture.validate_references_as(
            "domain",
            &data,
            alice,
            mallory,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::ReferencedDocumentPropertyMismatchError(e)
            )] if e.referring_property() == "$actorId"
        );
    }

    #[tokio::test]
    async fn should_refuse_a_domain_revealing_a_commitment_from_the_same_block() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x11; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;

        // In the block of the commitment: a proposer could order a copied reveal
        // right behind its own commitment there
        let result = fixture
            .reveal_domain(
                Who::Alice,
                subdomain("Alice", "al1ce", "dash", salt),
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentRequirementNotMetError(e)
                ),
                ..
            } if *e.document_id() == preorder.id()
                && e.field() == "minimumAgeBlocks"
                && e.required() == "1"
                && e.path() == "preorderSalt"
        );
        assert!(fixture.preorder_exists(preorder.id()));

        // The next block is old enough
        let result = fixture
            .reveal_domain(
                Who::Alice,
                subdomain("Alice", "al1ce", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.preorder_exists(preorder.id()));
    }

    #[tokio::test]
    async fn should_refuse_a_domain_that_cannot_assemble_its_preimage_before_reading_state() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x11; 32];
        fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;

        // No parentDomainName: the key has nothing to hash for it
        let result = fixture
            .reveal_domain(
                Who::Alice,
                subdomain("Alice", "al1ce", "dash", salt),
                &["parentDomainName"],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::DocumentReferencePreimageInvalidError(e)
                ),
                ..
            } if e.path() == "preorderSalt" && e.property() == "parentDomainName"
        );

        // "al.1ce" followed by "." then "dash" would read as "al" + "." +
        // "1ce.dash" as well: a value holding its separator is refused
        let result = fixture
            .reveal_domain(
                Who::Alice,
                subdomain("Al.1ce", "al.1ce", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::DocumentReferencePreimageInvalidError(e)
                ),
                ..
            } if e.property() == "normalizedLabel"
        );
    }

    #[tokio::test]
    async fn should_let_anyone_reveal_at_once_where_the_lookup_demands_nothing_more() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x31; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "claim", COMMIT_HEIGHT)
            .await;

        // `openClaim` declares no `$ownerId` pair, no minimum age and no
        // consume: whoever learns the preimage may reveal it, in the same block
        let claim = vec![
            ("label", "claim".into()),
            ("preorderSalt", Value::Bytes32(salt)),
        ];
        let (_, result) = fixture
            .create(Who::Mallory, "openClaim", &claim, &[], COMMIT_HEIGHT)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// An expression holding a reveal is judged whole when the document is
    /// created, and consumes only if it holds; on a replace, which the
    /// membership leaf asks for, the reveal holds without a read, though the
    /// commitment it consumed is gone.
    #[tokio::test]
    async fn should_consume_through_an_expression_and_leave_the_reveal_alone_on_replace() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x41; 32];
        let renewal = |salt: [u8; 32], note: &str| {
            vec![
                ("label", "renew".into()),
                ("preorderSalt", Value::Bytes32(salt)),
                ("note", note.into()),
            ]
        };

        // Mallory commits but holds no membership: the allOf fails on its second
        // leaf, so the create is refused and consumes nothing
        let mallory_preorder = fixture
            .commit(Who::Mallory, [0x42; 32], "renew", COMMIT_HEIGHT)
            .await;
        let (_, result) = fixture
            .create(
                Who::Mallory,
                "renewal",
                &renewal([0x42; 32], "first"),
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(e)),
                ..
            } if e.path() == "$ownerId"
        );
        assert!(fixture.preorder_exists(mallory_preorder.id()));

        // Alice holds both: the create consumes her commitment
        let (_, result) = fixture
            .create(
                Who::Alice,
                "membership",
                &[("note", "member".into())],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let preorder = fixture
            .commit(Who::Alice, salt, "renew", COMMIT_HEIGHT)
            .await;
        let (document, result) = fixture
            .create(
                Who::Alice,
                "renewal",
                &renewal(salt, "first"),
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.preorder_exists(preorder.id()));

        // A replace re-validates the expression for its membership leaf; the
        // reveal it holds is not asked for again
        let result = fixture
            .replace(
                Who::Alice,
                "renewal",
                &document,
                |renewal| renewal.set("note", "second".into()),
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A replace of a document whose salt revealed a commitment leaves the
    /// reveal alone: the commitment it consumed is gone, nothing stored that
    /// the key reads can have changed, and a transient param need not be
    /// carried again, though the salt is.
    #[tokio::test]
    async fn should_consume_through_a_revealed_salt_and_leave_it_alone_on_replace() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x61; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "noted/s3cret", COMMIT_HEIGHT)
            .await;

        let (document, result) = fixture
            .create(
                Who::Alice,
                "saltedNote",
                &[
                    ("label", "noted".into()),
                    ("preorderSalt", Value::Bytes32(salt)),
                    ("secret", "s3cret".into()),
                    ("note", "first".into()),
                ],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.preorder_exists(preorder.id()));

        let result = fixture
            .replace(
                Who::Alice,
                "saltedNote",
                &document,
                |note| {
                    note.set("note", "second".into());
                    note.remove("secret");
                },
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A salt inside an object is read the way the key reads it: a create whose
    /// object holds `salt` twice is refused before the lookup reads state, since
    /// the key would hash one value and storage keep the other, and consumes nothing.
    #[tokio::test]
    async fn should_refuse_a_nested_salt_repeated_in_its_object() {
        let mut fixture = CommitRevealFixture::new();
        let committed_salt = [0x71; 32];
        let preorder = fixture
            .commit(Who::Alice, committed_salt, "nested", COMMIT_HEIGHT)
            .await;
        let meta = |salts: &[[u8; 32]]| {
            Value::Map(
                salts
                    .iter()
                    .map(|salt| (Value::Text("salt".to_string()), Value::Bytes32(*salt)))
                    .collect(),
            )
        };

        let (_, result) = fixture
            .create(
                Who::Alice,
                "nestedClaim",
                &[
                    ("label", "nested".into()),
                    ("meta", meta(&[committed_salt, [0x72; 32]])),
                ],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            &result,
            PaidConsensusError {
                error: error @ ConsensusError::BasicError(BasicError::ValueError(e)),
                ..
            } if error.code() == 10103
                && e.value_error() == "document properties contain a repeated map key"
        );
        assert!(fixture.preorder_exists(preorder.id()));

        // The same salt once reveals and consumes the commitment
        let (_, result) = fixture
            .create(
                Who::Alice,
                "nestedClaim",
                &[
                    ("label", "nested".into()),
                    ("meta", meta(&[committed_salt])),
                ],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.preorder_exists(preorder.id()));
    }

    /// A branch of an expression that fails consumes nothing, even when another
    /// branch lets the create through: `fallbackClaim` holds through
    /// `anyOf(allOf(<consuming reveal>, <membership>), identity)`, and a writer
    /// without a membership is accepted by the identity branch alone.
    #[tokio::test]
    async fn should_keep_a_commitment_whose_revealing_branch_failed() {
        let mut fixture = CommitRevealFixture::new();
        let salt = [0x51; 32];
        let preorder = fixture
            .commit(Who::Mallory, salt, "fallback", COMMIT_HEIGHT)
            .await;

        let claim = vec![
            ("label", "fallback".into()),
            ("preorderSalt", Value::Bytes32(salt)),
        ];
        let (_, result) = fixture
            .create(Who::Mallory, "fallbackClaim", &claim, &[], COMMIT_HEIGHT)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        // The reveal held, but its allOf failed on the membership: the
        // commitment stays
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// The key's hash is billed as the double SHA-256 it is, once, and the
    /// lookup as the document fetch it is; a reveal that consumes reports the
    /// commitment it consumes; the check runs on a create only.
    #[tokio::test]
    async fn should_bill_the_commitment_lookup_and_report_the_consumed_commitment() {
        let mut fixture = CommitRevealFixture::new();
        let platform_version = PlatformVersion::latest();
        let alice = fixture.id(Who::Alice);
        let salt = [0x11; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;

        let data: BTreeMap<String, Value> = subdomain("Alice", "al1ce", "dash", salt)
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let validate = |changed_fields: Option<&BTreeSet<String>>| {
            fixture.validate_references(
                "domain",
                &data,
                alice,
                changed_fields,
                false,
                REVEAL_HEIGHT,
                platform_version,
            )
        };

        let (result, execution_context, consumed) = validate(None);
        assert!(result.is_valid(), "{:?}", result.errors);
        // The key is hashed once, billed by its blocks: 32 salt bytes and
        // "al1ce.dash" pad to one block, plus the second pass over the digest.
        // Then the commitment query
        assert_matches!(
            execution_context.operations_slice(),
            [
                ValidationOperation::DoubleSha256(2),
                ValidationOperation::PrecalculatedOperation(fee),
            ] if fee.processing_fee > 0,
            "the hash and the commitment query are the billed operations"
        );
        assert_matches!(
            consumed.as_slice(),
            [consumed] if consumed.document.document_id == preorder.id()
                && consumed.document.document_type_name == "preorder"
                && consumed.path == "preorderSalt"
        );
        // Generation 1 (protocol version 15) keeps what the lookup read, for the create to
        // delete the commitment from: the stored preorder whole, which its index removals are
        // built from
        let stored = fixture
            .platform
            .drive
            .query_documents(
                DriveDocumentQuery::new_primary_key_single_item_query(
                    &fixture.contract,
                    fixture
                        .contract
                        .document_type_for_name("preorder")
                        .expect("expected the preorder type"),
                    preorder.id(),
                ),
                None,
                false,
                None,
                None,
            )
            .expect("expected to read the stored preorder")
            .documents_owned()
            .pop()
            .expect("expected the stored preorder");
        assert_eq!(consumed[0].document.read, Some(stored));

        // A replace neither reads nor consumes: the commitment was revealed once
        let changed = BTreeSet::from(["label".to_string()]);
        let (result, execution_context, consumed) = validate(Some(&changed));
        assert!(result.is_valid(), "{:?}", result.errors);
        assert!(execution_context.operations_slice().is_empty());
        assert!(consumed.is_empty());
    }

    /// A `ticket` reveals an earlier ticket of its writer, of its own type,
    /// and consumes it. Both sit in the owner's `byOwner` index bucket, which
    /// the create adds to while the consumed ticket leaves it.
    #[tokio::test]
    async fn should_create_a_ticket_that_consumes_an_earlier_ticket_of_its_writer() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let mut fixture = CommitRevealFixture::new_at(
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
                |_| {},
            );
            let first_secret = [0x31; 32];
            let (first, result) = fixture
                .create(
                    Who::Alice,
                    "ticket",
                    &[("commitment", Value::Bytes32(hash_double(first_secret)))],
                    &["secret"],
                    COMMIT_HEIGHT,
                )
                .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let (second, result) = fixture
                .create(
                    Who::Alice,
                    "ticket",
                    &[
                        ("commitment", Value::Bytes32(hash_double([0x32; 32]))),
                        ("secret", Value::Bytes32(first_secret)),
                    ],
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "expected the second ticket to consume the first at {protocol_version}"
            );
            assert!(!fixture.document_exists("ticket", first.id()));
            assert!(fixture.document_exists("ticket", second.id()));
        }
    }

    /// Mallory commits with an unbound key, then reveals and consumes the
    /// commitment with a key carrying `bounds` of the fixture contract, on a
    /// chain running `platform_version` whose state `prepare` is given with the
    /// contract id. The reveal's result, and whether the commitment is still
    /// stored after it.
    async fn reveal_with_bound_key(
        platform_version: &'static PlatformVersion,
        bounds: impl FnOnce(Identifier) -> ContractBounds,
        prepare: impl FnOnce(&TempPlatform<MockCoreRPCLike>, Identifier),
    ) -> (StateTransitionExecutionResult, bool) {
        let mut fixture = CommitRevealFixture::new_at(platform_version, |_| {});
        prepare(&fixture.platform, fixture.contract.id());
        let (mut identity, mut signer, unbound_key) =
            setup_identity_without_adding_it(4713, dash_to_credits!(0.5));
        let (mut bound_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
                2,
                &mut StdRng::seed_from_u64(4714),
                platform_version,
            )
            .expect("expected a key pair");
        let IdentityPublicKey::V0(ref mut key) = bound_key else {
            panic!("expected a version 0 key")
        };
        key.contract_bounds = Some(bounds(fixture.contract.id()));
        signer.add_identity_public_key(bound_key.clone(), private_key);
        identity.add_public_key(bound_key.clone());
        fixture
            .platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the identity");
        fixture.mallory = Writer {
            identity,
            signer,
            key: unbound_key,
            next_nonce: 1,
        };

        let salt = [0x61; 32];
        let preorder = fixture
            .commit(Who::Mallory, salt, "b0und.dash", COMMIT_HEIGHT)
            .await;
        fixture.mallory.key = bound_key;
        let result = fixture
            .reveal_domain(
                Who::Mallory,
                subdomain("B0und", "b0und", "dash", salt),
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        (result, fixture.preorder_exists(preorder.id()))
    }

    /// The protocol versions the consume bounds check runs at: 14
    /// (`advanced_structure` v1), 15, the last shipped one (v2, which runs v1
    /// first), and the latest.
    fn bounds_check_versions() -> [&'static PlatformVersion; 3] {
        [
            PlatformVersion::get(14).expect("expected protocol version 14"),
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ]
    }

    /// A key bound to the `domain` type signs a domain that reveals and
    /// consumes a `preorder`: the consume deletes a document of a type outside
    /// the key's bounds, so the batch is refused and the commitment stays. The
    /// same at protocol versions 14 and 15 as at the latest.
    #[tokio::test]
    async fn should_refuse_a_reveal_consuming_outside_the_signing_keys_bounds() {
        for platform_version in bounds_check_versions() {
            let (result, preorder_kept) = reveal_with_bound_key(
                platform_version,
                |id| ContractBounds::SingleContractDocumentType {
                    id,
                    document_type_name: "domain".into(),
                },
                |_, _| {},
            )
            .await;
            assert_matches!(
                result,
                PaidConsensusError {
                    error: ConsensusError::SignatureError(
                        SignatureError::ContractBoundedKeyOutOfBoundsError(e)
                    ),
                    ..
                } if *e.public_key_id() == 2,
                "expected 20014 for the bound key at protocol version {}",
                platform_version.protocol_version
            );
            assert!(preorder_kept);
        }
    }

    /// A key bound to the whole contract covers the `preorder` the reveal
    /// consumes: the reveal is accepted and the commitment is gone, at
    /// protocol versions 14 and 15 as at the latest.
    #[tokio::test]
    async fn should_accept_a_reveal_consuming_inside_the_signing_keys_bounds() {
        for platform_version in bounds_check_versions() {
            let (result, preorder_kept) = reveal_with_bound_key(
                platform_version,
                |id| ContractBounds::SingleContract { id },
                |_, _| {},
            )
            .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "expected the reveal to be accepted at protocol version {}",
                platform_version.protocol_version
            );
            assert!(!preorder_kept);
        }
    }

    /// A key bound to a contract group signs a domain that reveals and consumes
    /// a `preorder`: the contract holding the group for `domain` alone leaves
    /// the consumed `preorder` outside the bounds, refused with 20014 and the
    /// commitment kept; holding it for both types, the reveal is accepted. At
    /// protocol versions 14 and 15 as at the latest.
    #[tokio::test]
    async fn should_check_a_group_bound_reveal_against_the_consumed_types_membership() {
        let group = Identifier::from([0x63; 32]);
        let domain = ContractGroupMember::DocumentType("domain".to_string());
        let preorder = ContractGroupMember::DocumentType("preorder".to_string());
        for platform_version in bounds_check_versions() {
            for (members, accepted) in [
                (vec![domain.clone()], false),
                (vec![domain.clone(), preorder.clone()], true),
            ] {
                let (result, preorder_kept) = reveal_with_bound_key(
                    platform_version,
                    |_| ContractBounds::ContractGroup { id: group },
                    |platform, contract_id| {
                        register_group(
                            platform,
                            group,
                            &single_owner_info(Identifier::from([0x64; 32]), None, None),
                            platform_version,
                        );
                        let memberships: Vec<_> = members
                            .iter()
                            .map(|member| (group, member.clone()))
                            .collect();
                        join_group(platform, contract_id, &memberships, platform_version);
                    },
                )
                .await;
                if accepted {
                    assert_matches!(
                        result,
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        "expected the reveal to be accepted with {members:?} at protocol version {}",
                        platform_version.protocol_version
                    );
                    assert!(!preorder_kept);
                } else {
                    assert_matches!(
                        result,
                        PaidConsensusError {
                            error: ConsensusError::SignatureError(
                                SignatureError::ContractBoundedKeyOutOfBoundsError(e)
                            ),
                            ..
                        } if *e.public_key_id() == 2,
                        "expected 20014 with {members:?} at protocol version {}",
                        platform_version.protocol_version
                    );
                    assert!(preorder_kept);
                }
            }
        }
    }

    /// The fixture with a `voucher`, a deletable document keyed by a unique `serial`, and a
    /// `redemption` that finds one by its serial through a plain `findBy`, no function: the
    /// writer's own (`where $ownerId`), from an earlier block, and consumes it. A redemption
    /// is never replaced, so its lookup is judged on the create alone, as a commitment's is.
    fn voucher_fixture() -> CommitRevealFixture {
        voucher_fixture_at(PlatformVersion::latest(), |_, _| {})
    }

    /// [`voucher_fixture`] on a chain at `platform_version`, with `change` applied to the
    /// `voucher` and the `redemption` schemas.
    fn voucher_fixture_at(
        platform_version: &'static PlatformVersion,
        change: impl FnOnce(&mut serde_json::Value, &mut serde_json::Value),
    ) -> CommitRevealFixture {
        CommitRevealFixture::new_at(platform_version, |contract| {
            let mut voucher = serde_json::json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "properties": {
                    "serial": { "type": "identifier", "position": 0 }
                },
                "indices": [
                    { "name": "serial", "properties": [{ "serial": "asc" }], "unique": true }
                ],
                "required": ["$createdAtBlockHeight", "serial"],
                "additionalProperties": false
            });
            let mut redemption = serde_json::json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": {
                    "voucherSerial": {
                        "type": "identifier",
                        "position": 0,
                        "refersTo": {
                            "type": "deletableDocument",
                            "documentType": "voucher",
                            "findBy": { "serial": "." },
                            "where": { "$ownerId": "$ownerId" },
                            "constraints": { "minimumAgeBlocks": 1 },
                            "consume": true
                        }
                    }
                },
                "required": ["voucherSerial"],
                "additionalProperties": false
            });
            change(&mut voucher, &mut redemption);
            let schemas = &mut contract["documentSchemas"];
            schemas["voucher"] = voucher;
            schemas["redemption"] = redemption;
        })
    }

    const VOUCHER_SERIAL: [u8; 32] = [0x5e; 32];

    /// A voucher of `who` with [`VOUCHER_SERIAL`], made in `height`.
    async fn make_voucher(fixture: &mut CommitRevealFixture, who: Who, height: u64) -> Document {
        let (voucher, result) = fixture
            .create(
                who,
                "voucher",
                &[("serial", Value::Identifier(VOUCHER_SERIAL))],
                &[],
                height,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        voucher
    }

    /// The redemption of the voucher with [`VOUCHER_SERIAL`] by `who`, in `height`.
    async fn redeem(
        fixture: &mut CommitRevealFixture,
        who: Who,
        height: u64,
    ) -> (Document, StateTransitionExecutionResult) {
        fixture
            .create(
                who,
                "redemption",
                &[("voucherSerial", Value::Identifier(VOUCHER_SERIAL))],
                &[],
                height,
            )
            .await
    }

    #[tokio::test]
    async fn should_consume_a_document_a_plain_lookup_finds_on_a_type_never_replaced() {
        let mut fixture = voucher_fixture();
        let voucher = make_voucher(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

        let (redemption, result) = redeem(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(!fixture.document_exists("voucher", voucher.id()));
        assert!(fixture.document_exists("redemption", redemption.id()));
    }

    #[tokio::test]
    async fn should_refuse_a_plain_lookup_redemption_in_the_block_of_its_voucher() {
        let mut fixture = voucher_fixture();
        let voucher = make_voucher(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

        let (_, result) = redeem(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentRequirementNotMetError(e)
                ),
                ..
            } if *e.document_id() == voucher.id()
                && e.field() == "minimumAgeBlocks"
                && e.required() == "1"
                && e.path() == "voucherSerial"
        );
        assert!(fixture.document_exists("voucher", voucher.id()));
    }

    #[tokio::test]
    async fn should_refuse_redeeming_another_identitys_voucher_through_a_plain_lookup() {
        let mut fixture = voucher_fixture();
        let voucher = make_voucher(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

        let (_, result) = redeem(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(e)
                ),
                ..
            } if e.path() == "voucherSerial"
                && e.referring_property() == "$ownerId"
                && e.referenced_property() == "$ownerId"
        );
        assert!(fixture.document_exists("voucher", voucher.id()));
    }

    /// The type in the fixture reads what [`DocumentTypeRef`] reports: the
    /// declaration is the salt's, revealed, and the key is computed.
    #[test]
    fn should_parse_the_fixture_domain_as_revealing_a_computed_key() {
        let platform_version = PlatformVersion::latest();
        let contract = json_document_to_contract(CONTRACT_PATH, true, platform_version)
            .expect("expected to parse the contract");
        let domain: DocumentTypeRef = contract
            .document_type_for_name("domain")
            .expect("expected the domain type");
        let declarations = domain.reference_declarations().collect::<Vec<_>>();
        let [(ReferenceHolder::Property("preorderSalt"), PropertyReference::Revealed(target))] =
            declarations.as_slice()
        else {
            panic!("expected the salt's revealed reference alone");
        };
        let lookup = target
            .as_any_document_reference()
            .and_then(|declaration| declaration.lookup)
            .expect("expected the salt's lookup");
        assert!(lookup.hash_key().is_some());
        assert!(lookup.is_checked_on_create_only(true));
        assert_eq!(lookup.minimum_age_blocks, Some(1));
        assert!(lookup.consume);
    }

    /// The fixture with a `handle`, unique by its `name` and `kind` (a
    /// `permanentDocument` handle can not be deleted, a `deletableDocument` one
    /// can), and a mutable `post` whose `authorHandle` string refers to it by that
    /// name, read as is: `findBy: { "name": "." }`, no function.
    fn handle_fixture(kind: &'static str) -> CommitRevealFixture {
        handle_fixture_with(kind, |_, _| {})
    }

    /// [`handle_fixture`] with `change` applied to the `handle` and the `post` schemas.
    fn handle_fixture_with(
        kind: &'static str,
        change: impl FnOnce(&mut serde_json::Value, &mut serde_json::Value),
    ) -> CommitRevealFixture {
        handle_fixture_at(kind, PlatformVersion::latest(), change)
    }

    /// [`handle_fixture_with`] on a chain at `platform_version`.
    fn handle_fixture_at(
        kind: &'static str,
        platform_version: &'static PlatformVersion,
        change: impl FnOnce(&mut serde_json::Value, &mut serde_json::Value),
    ) -> CommitRevealFixture {
        CommitRevealFixture::new_at(platform_version, |contract| {
            let mut handle = serde_json::json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": kind == "deletableDocument",
                "properties": {
                    "name": { "type": "string", "maxLength": 63, "position": 0 }
                },
                "indices": [
                    { "name": "name", "properties": [{ "name": "asc" }], "unique": true }
                ],
                "required": ["name"],
                "additionalProperties": false
            });
            let mut post = serde_json::json!({
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "authorHandle": {
                        "type": "string",
                        "maxLength": 63,
                        "position": 0,
                        "refersTo": {
                            "type": kind,
                            "documentType": "handle",
                            "findBy": { "name": "." }
                        }
                    },
                    "body": { "type": "string", "maxLength": 100, "position": 1 }
                },
                "required": ["authorHandle", "body"],
                "additionalProperties": false
            });
            change(&mut handle, &mut post);
            let schemas = &mut contract["documentSchemas"];
            schemas["handle"] = handle;
            schemas["post"] = post;
        })
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    /// The handle `name` of `who`, made in `height`.
    async fn make_handle(
        fixture: &mut CommitRevealFixture,
        who: Who,
        name: &str,
        height: u64,
    ) -> Document {
        let (handle, result) = fixture
            .create(who, "handle", &[("name", text(name))], &[], height)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        handle
    }

    /// A post of `who` by `author`, in `height`.
    async fn post(
        fixture: &mut CommitRevealFixture,
        who: Who,
        author: &str,
        height: u64,
    ) -> (Document, StateTransitionExecutionResult) {
        fixture
            .create(
                who,
                "post",
                &[("authorHandle", text(author)), ("body", text("gm"))],
                &[],
                height,
            )
            .await
    }

    /// A paid refusal of the post's `authorHandle` with
    /// `ReferencedEntityNotFoundError` (40120): no handle has the name.
    fn assert_no_handle(result: StateTransitionExecutionResult) {
        assert_not_found(result, "authorHandle");
    }

    /// A paid refusal of the property at `path` with `ReferencedEntityNotFoundError`
    /// (40120): no document holds its value. The value is no id and no hash stands for
    /// it, so the error's id is all zeros.
    fn assert_not_found(result: StateTransitionExecutionResult, path: &str) {
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(e)),
                ..
            } if e.path() == path
                && *e.entity_id() == Identifier::default()
                && matches!(
                    e.entity_type(),
                    DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
                        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
                ),
            "expected 40120 at {path}"
        );
    }

    fn assert_written(result: StateTransitionExecutionResult) {
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_create_a_document_whose_string_property_finds_a_document_by_that_value() {
        let mut fixture = handle_fixture("permanentDocument");
        make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;

        let (_, result) = post(&mut fixture, Who::Mallory, "alice", REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A lookup that does not consume reads and bills at protocol version 15 as at 14, so a post
    /// finding its handle, and one finding none, cost the same at both. The handle is keyed by
    /// its name alone, then by its owner and its name, where a writer with no handle finds no
    /// tree of their own under the index's owner level.
    #[tokio::test]
    async fn should_bill_a_lookup_that_does_not_consume_the_same_at_protocol_versions_14_and_15() {
        for keyed_by_owner in [false, true] {
            let mut fees = Vec::new();
            for protocol_version in [14, 15] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected the platform version");
                let mut fixture =
                    handle_fixture_at("deletableDocument", platform_version, |handle, post| {
                        if keyed_by_owner {
                            handle["indices"] = serde_json::json!([{
                                "name": "ownerName",
                                "properties": [{ "$ownerId": "asc" }, { "name": "asc" }],
                                "unique": true
                            }]);
                            post["properties"]["authorHandle"]["refersTo"]["findBy"] =
                                serde_json::json!({ "$ownerId": "$ownerId", "name": "." });
                        }
                    });
                make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;

                let (_, found) = post(&mut fixture, Who::Alice, "alice", REVEAL_HEIGHT).await;
                let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = found
                else {
                    panic!("expected the post to be written at {protocol_version}, got {found:?}");
                };
                // Mallory has no handle: keyed by owner, no tree of Mallory's is under the index
                let missing_name = if keyed_by_owner { "alice" } else { "bob" };
                let (_, missing) =
                    post(&mut fixture, Who::Mallory, missing_name, REVEAL_HEIGHT).await;
                let PaidConsensusError { actual_fees, .. } = missing else {
                    panic!("expected a paid refusal at {protocol_version}, got {missing:?}");
                };
                fees.push((
                    (fee_result.processing_fee, fee_result.storage_fee),
                    actual_fees.processing_fee,
                ));
            }
            // A chain born at 15 also holds the decision proposals contract, one more sibling
            // registered at genesis in the contracts tree, which reshapes it so the written post
            // reads its contract for fewer bytes (-45_920). The lookups cost the same.
            let ((found_at_14, found_storage_at_14), missing_at_14) = fees[0];
            assert_eq!(
                ((found_at_14 - 45_920, found_storage_at_14), missing_at_14),
                fees[1],
                "keyed by owner {keyed_by_owner}: the fees at 14 less the genesis shift, then at \
                 15"
            );
        }
    }

    /// A consuming lookup reads and bills at protocol version 15 as at 14: only what the create
    /// does with the document found changes. So a consuming lookup that finds nothing refuses
    /// the create for the same fee at both. Pinned for a commitment no preorder holds, a voucher
    /// nobody made, and a voucher keyed by its owner, whose writer holds no tree under the owner
    /// level, or holds another serial.
    #[tokio::test]
    async fn should_bill_a_consuming_lookup_that_finds_nothing_the_same_at_protocol_versions_14_and_15(
    ) {
        // The processing fee of a create refused because its lookup found nothing (40120)
        fn refused_processing_fee(result: StateTransitionExecutionResult) -> Credits {
            let PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                actual_fees,
                ..
            } = result
            else {
                panic!("expected a paid refusal finding nothing, got {result:?}");
            };
            actual_fees.processing_fee
        }
        let owner_keyed = |voucher: &mut serde_json::Value, redemption: &mut serde_json::Value| {
            voucher["indices"] = serde_json::json!([{
                "name": "ownerSerial",
                "properties": [{ "$ownerId": "asc" }, { "serial": "asc" }],
                "unique": true
            }]);
            redemption["properties"]["voucherSerial"]["refersTo"]["findBy"] =
                serde_json::json!({ "$ownerId": "$ownerId", "serial": "." });
        };
        let mut fees = Vec::new();
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut at_version = Vec::new();

            let mut fixture = CommitRevealFixture::new_at(platform_version, |_| {});
            fixture
                .commit(Who::Alice, [0x11; 32], "al1ce.dash", COMMIT_HEIGHT)
                .await;
            let result = fixture
                .reveal_domain(
                    Who::Alice,
                    subdomain("Alice", "al1ce", "dash", [0x12; 32]),
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;
            at_version.push(refused_processing_fee(result));

            let mut fixture = voucher_fixture_at(platform_version, |_, _| {});
            let (_, result) = redeem(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
            at_version.push(refused_processing_fee(result));

            let mut fixture = voucher_fixture_at(platform_version, owner_keyed);
            make_voucher(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
            let (_, result) = redeem(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
            at_version.push(refused_processing_fee(result));
            let (_, result) = fixture
                .create(
                    Who::Alice,
                    "redemption",
                    &[("voucherSerial", Value::Identifier([0x5f; 32]))],
                    &[],
                    REVEAL_HEIGHT,
                )
                .await;
            at_version.push(refused_processing_fee(result));

            fees.push(at_version);
        }
        assert_eq!(fees[0], fees[1], "the fees at 14, then at 15");
    }

    #[tokio::test]
    async fn should_refuse_a_string_value_no_document_has() {
        let mut fixture = handle_fixture("permanentDocument");
        make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;

        // The key is the value as is: a name differing by case finds nothing
        for author in ["bob", "Alice"] {
            let (_, result) = post(&mut fixture, Who::Alice, author, REVEAL_HEIGHT).await;
            assert_no_handle(result);
        }
    }

    /// A value read as is is judged again when a replace changes it, as an
    /// identifier's reference is, unlike a value revealed into a computed key
    #[tokio::test]
    async fn should_re_validate_a_string_value_a_replace_changes() {
        let mut fixture = handle_fixture("permanentDocument");
        make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        make_handle(&mut fixture, Who::Alice, "bob", COMMIT_HEIGHT).await;
        let (post, result) = post(&mut fixture, Who::Alice, "alice", REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorHandle", text("carol")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_no_handle(result);

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorHandle", text("bob")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A `deletableDocument` found by a string value is asked for on every
    /// replace, as one by id is: once its handle is deleted, a replace keeping
    /// the value is refused, and one naming another handle goes through
    #[tokio::test]
    async fn should_re_validate_a_deletable_document_found_by_a_string_value_on_every_replace() {
        let mut fixture = handle_fixture("deletableDocument");
        let alice = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        make_handle(&mut fixture, Who::Alice, "bob", COMMIT_HEIGHT).await;
        let (post, result) = post(&mut fixture, Who::Alice, "alice", REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let result = fixture
            .delete(Who::Alice, "handle", &alice, REVEAL_HEIGHT)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("body", text("still here")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_no_handle(result);

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorHandle", text("bob")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The index finds a document by its value's key, which reads the empty string as
    /// `"\0"`: a name sharing its key with a handle's, but not its value, finds nothing
    #[tokio::test]
    async fn should_refuse_a_string_value_that_only_shares_its_index_key_with_a_handle() {
        let mut fixture = handle_fixture("permanentDocument");
        make_handle(&mut fixture, Who::Alice, "", COMMIT_HEIGHT).await;

        let (_, result) = post(&mut fixture, Who::Alice, "\0", REVEAL_HEIGHT).await;
        assert_no_handle(result);

        let (_, result) = post(&mut fixture, Who::Alice, "", REVEAL_HEIGHT).await;
        assert_written(result);
    }

    /// A value longer than an index key may be (255 bytes, here 130 two-byte
    /// characters) is held by no document: it finds nothing, on a create and on a
    /// replace, as any other value no handle has, rather than failing the transition
    #[tokio::test]
    async fn should_refuse_a_string_value_too_long_for_the_index_as_finding_no_document() {
        let mut fixture = handle_fixture_with("permanentDocument", |_, post| {
            post["properties"]["authorHandle"]["maxLength"] = serde_json::json!(300);
        });
        make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        let too_long = "é".repeat(130);

        let (_, result) = post(&mut fixture, Who::Alice, &too_long, REVEAL_HEIGHT).await;
        assert_no_handle(result);

        let (post, result) = post(&mut fixture, Who::Alice, "alice", REVEAL_HEIGHT).await;
        assert_written(result);
        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorHandle", text(&too_long)),
                REVEAL_HEIGHT,
            )
            .await;
        assert_no_handle(result);
    }

    /// A handle unique by its name within a scope: a replace changing only the
    /// post's `scope`, another part of the key, judges the name again
    #[tokio::test]
    async fn should_re_validate_a_string_value_when_another_key_part_changes() {
        let mut fixture = handle_fixture_with("permanentDocument", |handle, post| {
            handle["properties"]["scope"] =
                serde_json::json!({ "type": "string", "maxLength": 63, "position": 1 });
            handle["indices"] = serde_json::json!([{
                "name": "nameInScope",
                "properties": [{ "name": "asc" }, { "scope": "asc" }],
                "unique": true
            }]);
            handle["required"] = serde_json::json!(["name", "scope"]);
            post["properties"]["scope"] =
                serde_json::json!({ "type": "string", "maxLength": 63, "position": 2 });
            post["properties"]["authorHandle"]["refersTo"]["findBy"] =
                serde_json::json!({ "name": ".", "scope": "scope" });
            post["required"] = serde_json::json!(["authorHandle", "body", "scope"]);
        });
        for scope in ["art", "music"] {
            let (_, result) = fixture
                .create(
                    Who::Alice,
                    "handle",
                    &[("name", text("alice")), ("scope", text(scope))],
                    &[],
                    COMMIT_HEIGHT,
                )
                .await;
            assert_written(result);
        }
        let (post, result) = fixture
            .create(
                Who::Alice,
                "post",
                &[
                    ("authorHandle", text("alice")),
                    ("scope", text("art")),
                    ("body", text("gm")),
                ],
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_written(result);

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("scope", text("sports")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_no_handle(result);

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("scope", text("music")),
                REVEAL_HEIGHT,
            )
            .await;
        assert_written(result);
    }

    /// The fixture with a `handle`, never changed, unique by an optional `tag` of up
    /// to 20 bytes, and a mutable `post` whose `authorTag` byte array, of up to 300
    /// bytes, refers to it by that tag, read as is: `findBy: { "tag": "." }`.
    fn tag_fixture() -> CommitRevealFixture {
        CommitRevealFixture::new_with(|contract| {
            let schemas = &mut contract["documentSchemas"];
            schemas["handle"] = serde_json::json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": {
                    "tag": {
                        "type": "array", "byteArray": true, "maxItems": 20, "position": 0
                    }
                },
                "indices": [
                    { "name": "tag", "properties": [{ "tag": "asc" }], "unique": true }
                ],
                "additionalProperties": false
            });
            schemas["post"] = serde_json::json!({
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "authorTag": {
                        "type": "array",
                        "byteArray": true,
                        "maxItems": 300,
                        "position": 0,
                        "refersTo": {
                            "type": "permanentDocument",
                            "documentType": "handle",
                            "findBy": { "tag": "." }
                        }
                    }
                },
                "required": ["authorTag"],
                "additionalProperties": false
            });
        })
    }

    /// A handle of Alice's with `tag`, or with none, made in [`COMMIT_HEIGHT`].
    async fn make_tagged_handle(fixture: &mut CommitRevealFixture, tag: Option<Value>) {
        let values = tag.map(|tag| vec![("tag", tag)]).unwrap_or_default();
        let (_, result) = fixture
            .create(Who::Alice, "handle", &values, &[], COMMIT_HEIGHT)
            .await;
        assert_written(result);
    }

    /// A post of Alice's by the handle with `tag`, in [`REVEAL_HEIGHT`].
    async fn tagged_post(
        fixture: &mut CommitRevealFixture,
        tag: Value,
    ) -> (Document, StateTransitionExecutionResult) {
        fixture
            .create(
                Who::Alice,
                "post",
                &[("authorTag", tag)],
                &[],
                REVEAL_HEIGHT,
            )
            .await
    }

    /// A byte array value finds the document holding the same bytes, whichever binary
    /// form the transition carries it in, is refused when no handle has it, and is
    /// judged again when a replace changes it
    #[tokio::test]
    async fn should_find_a_document_by_a_byte_array_value_through_the_write_pipeline() {
        let mut fixture = tag_fixture();
        make_tagged_handle(&mut fixture, Some(Value::Bytes(vec![0x5a; 20]))).await;
        make_tagged_handle(&mut fixture, Some(Value::Bytes(vec![0x5c; 7]))).await;

        let (post, result) = tagged_post(&mut fixture, Value::Bytes(vec![0x5a; 20])).await;
        assert_written(result);
        let (_, result) = tagged_post(&mut fixture, Value::Bytes20([0x5a; 20])).await;
        assert_written(result);
        let (_, result) = tagged_post(&mut fixture, Value::Bytes(vec![0x5c; 7])).await;
        assert_written(result);

        let (_, result) = tagged_post(&mut fixture, Value::Bytes(vec![0x5b; 20])).await;
        assert_not_found(result, "authorTag");

        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorTag", Value::Bytes(vec![0x5b; 20])),
                REVEAL_HEIGHT,
            )
            .await;
        assert_not_found(result, "authorTag");
        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorTag", Value::Bytes(vec![0x5c; 7])),
                REVEAL_HEIGHT,
            )
            .await;
        assert_written(result);
    }

    /// An empty byte array has the key of no value at all: it does not find a handle
    /// without a tag
    #[tokio::test]
    async fn should_refuse_an_empty_byte_array_value_as_finding_no_document() {
        let mut fixture = tag_fixture();
        make_tagged_handle(&mut fixture, None).await;

        let (_, result) = tagged_post(&mut fixture, Value::Bytes(vec![])).await;
        assert_not_found(result, "authorTag");
    }

    /// A byte array longer than an index key may be finds nothing, on a create and on
    /// a replace, rather than failing the transition
    #[tokio::test]
    async fn should_refuse_a_byte_array_value_too_long_for_the_index_as_finding_no_document() {
        let mut fixture = tag_fixture();
        make_tagged_handle(&mut fixture, Some(Value::Bytes(vec![0x5a; 20]))).await;

        let (_, result) = tagged_post(&mut fixture, Value::Bytes(vec![0x5a; 256])).await;
        assert_not_found(result, "authorTag");

        let (post, result) = tagged_post(&mut fixture, Value::Bytes(vec![0x5a; 20])).await;
        assert_written(result);
        let result = fixture
            .replace(
                Who::Alice,
                "post",
                &post,
                |post| post.set("authorTag", Value::Bytes(vec![0x5a; 256])),
                REVEAL_HEIGHT,
            )
            .await;
        assert_not_found(result, "authorTag");
    }

    /// Adds to the commit and reveal contract's JSON a name registration whose preorders carry
    /// two hashes: a `namePreorder` holds `ownerNameHash`, the sha256d of its owner's id and
    /// the name, and `nameHash`, the sha256d of the name alone, each unique per owner, the
    /// latter also indexed, not uniquely, with `$createdAtBlockHeight`; it lives an hour
    /// (`ttl`). A transferable `name`, unique by its label and parent when `unique_names`,
    /// reveals through `creatorRefersTo` the writer's own preorder from an earlier block,
    /// consumes it, and must be the first valid one among the preorders of the name
    /// (`chooseFirst`).
    fn add_name_registration(contract: &mut serde_json::Value, unique_names: bool) {
        let hash = |position: u32| {
            serde_json::json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "position": position
            })
        };
        let schemas = &mut contract["documentSchemas"];
        schemas["namePreorder"] = serde_json::json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "ttl": 3600,
            "properties": { "ownerNameHash": hash(0), "nameHash": hash(1) },
            "indices": [
                {
                    "name": "ownerAndNameHash",
                    "properties": [{ "$ownerId": "asc" }, { "ownerNameHash": "asc" }],
                    "unique": true
                },
                {
                    "name": "ownerAndName",
                    "properties": [{ "$ownerId": "asc" }, { "nameHash": "asc" }],
                    "unique": true
                },
                {
                    "name": "nameHashByHeight",
                    "properties": [{ "nameHash": "asc" }, { "$createdAtBlockHeight": "asc" }]
                }
            ],
            "required": ["$createdAt", "$createdAtBlockHeight", "ownerNameHash", "nameHash"],
            "additionalProperties": false
        });
        schemas["name"] = name_schema(
            serde_json::json!({
                "type": "deletableDocument",
                "documentType": "namePreorder",
                "findBy": name_find_by(),
                "where": { "$ownerId": "$ownerId" },
                "constraints": { "minimumAgeBlocks": 1, "chooseFirst": name_choose_first() },
                "consume": true
            }),
            unique_names,
        );
    }

    /// The `findBy` of a name's reveal: the writer's own preorder of the name, by the hash of
    /// the name alone, which every preorder of it holds.
    fn name_find_by() -> serde_json::Value {
        serde_json::json!({
            "$ownerId": "$ownerId",
            "nameHash": {
                "function": "sys.hash.sha256d",
                "params": ["normalizedLabel", { "const": "." }, "normalizedParentDomainName"]
            }
        })
    }

    /// The `chooseFirst` of a name's reveal, ordering its preorders by creation height.
    fn name_choose_first() -> serde_json::Value {
        name_choose_first_by(serde_json::json!(["$createdAtBlockHeight"]))
    }

    /// The `chooseFirst` of a name's reveal, ordering its preorders by `by`: valid when a
    /// preorder holds the hash of its owner's id and the name.
    fn name_choose_first_by(by: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "among": "nameHash",
            "validWhen": {
                "ownerNameHash": {
                    "function": "sys.hash.sha256d",
                    "params": ["$ownerId", "normalizedLabel", { "const": "." }, "normalizedParentDomainName"]
                }
            },
            "by": by
        })
    }

    /// A transferable `name` revealing through `creator_refers_to`, unique by its label and
    /// parent when `unique_names`.
    fn name_schema(creator_refers_to: serde_json::Value, unique_names: bool) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "transferable": 1,
            "properties": {
                "normalizedLabel": { "type": "string", "minLength": 3, "maxLength": 63, "position": 0 },
                "normalizedParentDomainName": {
                    "type": "string", "minLength": 1, "maxLength": 63, "position": 1
                }
            },
            "indices": [{
                "name": "byName",
                "properties": [{ "normalizedParentDomainName": "asc" }, { "normalizedLabel": "asc" }],
                "unique": unique_names
            }],
            "required": ["normalizedLabel", "normalizedParentDomainName"],
            "creatorRefersTo": creator_refers_to,
            "additionalProperties": false
        })
    }

    /// The fixture with the name registration of [`add_name_registration`].
    fn choose_first_fixture(unique_names: bool) -> CommitRevealFixture {
        CommitRevealFixture::new_with(|contract| add_name_registration(contract, unique_names))
    }

    /// The name the choose-first tests register.
    const NAME_LABEL: &str = "al1ce";
    const NAME_PARENT: &str = "dash";

    /// `normalizedLabel ++ "." ++ normalizedParentDomainName`, the name's bytes.
    fn full_name() -> String {
        format!("{NAME_LABEL}.{NAME_PARENT}")
    }

    /// The name's hash, which every preorder of it holds: the sha256d of the name.
    fn name_hash() -> Value {
        Value::Bytes32(hash_double(full_name().into_bytes()))
    }

    /// `owner`'s hash of the name, which only an identity knowing the name can compute: the
    /// sha256d of its id and the name, the shape [`salted_hash`] hashes.
    fn owner_name_hash(owner: Identifier) -> Value {
        salted_hash(&owner.to_buffer(), &full_name())
    }

    /// A `namePreorder` of the name by `who` in block `height`, holding `owner_name_hash`.
    async fn preorder_name(
        fixture: &mut CommitRevealFixture,
        who: Who,
        owner_name_hash: Value,
        height: u64,
    ) -> Document {
        preorder_name_holding(fixture, who, owner_name_hash, name_hash(), height).await
    }

    /// A `namePreorder` by `who` in block `height` holding `owner_name_hash` and `name_hash`.
    async fn preorder_name_holding(
        fixture: &mut CommitRevealFixture,
        who: Who,
        owner_name_hash: Value,
        name_hash: Value,
        height: u64,
    ) -> Document {
        let (preorder, result) = fixture
            .create(
                who,
                "namePreorder",
                &[("ownerNameHash", owner_name_hash), ("nameHash", name_hash)],
                &[],
                height,
            )
            .await;
        assert_written(result);
        preorder
    }

    /// `who`'s valid preorder of the name, made in block `height`.
    async fn commit_name(fixture: &mut CommitRevealFixture, who: Who, height: u64) -> Document {
        commit_to(fixture, who, &full_name(), height).await
    }

    /// `who`'s valid commitment to `committed`, the bytes a reveal's `findBy` function joins,
    /// made in block `height`: it holds the sha256d of `committed`, and of `who`'s id followed
    /// by `committed`.
    async fn commit_to(
        fixture: &mut CommitRevealFixture,
        who: Who,
        committed: &str,
        height: u64,
    ) -> Document {
        let owner = fixture.id(who);
        preorder_name_holding(
            fixture,
            who,
            salted_hash(&owner.to_buffer(), committed),
            Value::Bytes32(hash_double(committed.as_bytes())),
            height,
        )
        .await
    }

    /// The values of a `name` for the name.
    fn name_values() -> Vec<(&'static str, Value)> {
        vec![
            ("normalizedLabel", NAME_LABEL.into()),
            ("normalizedParentDomainName", NAME_PARENT.into()),
        ]
    }

    /// `who`'s `name` for the name, created in block `height`.
    async fn reveal_name(
        fixture: &mut CommitRevealFixture,
        who: Who,
        height: u64,
    ) -> StateTransitionExecutionResult {
        fixture
            .create(who, "name", &name_values(), &[], height)
            .await
            .1
    }

    /// Handed an owner and an actor that differ, document reference validation 2 checks the
    /// commitment it found against a `validWhen` hashing `$actorId` with the actor's id and the
    /// owner's nowhere: a preorder Mallory owns holding the hash of Alice's id and the name is
    /// valid for Mallory as owner and Alice as actor, and not for Mallory as both.
    #[tokio::test]
    async fn should_check_the_found_commitment_with_the_actor_where_valid_when_names_it() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            add_name_registration(contract, true);
            contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]["chooseFirst"]
                ["validWhen"]["ownerNameHash"]["params"][0] = serde_json::json!("$actorId");
        });
        let (alice, mallory) = (fixture.id(Who::Alice), fixture.id(Who::Mallory));
        preorder_name(
            &mut fixture,
            Who::Mallory,
            owner_name_hash(alice),
            COMMIT_HEIGHT,
        )
        .await;
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let platform_version = PlatformVersion::latest();
        let (result, _, _) = fixture.validate_references_as(
            "name",
            &data,
            mallory,
            alice,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );
        assert!(result.is_valid(), "the actor's hash is held: {result:?}");
        let (result, _, _) = fixture.validate_references_as(
            "name",
            &data,
            mallory,
            mallory,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );
        assert!(!result.is_valid(), "the owner's hash is not held");
    }

    /// A paid refusal with `ReferencedDocumentPrecededError` (40149): `preorder`, the one the
    /// reveal found, is preceded by `preceding`.
    fn assert_preceded(
        result: StateTransitionExecutionResult,
        preorder: &Document,
        preceding: &Document,
    ) {
        let PaidConsensusError { error, .. } = result else {
            panic!("expected a paid refusal, got {result:?}");
        };
        assert_eq!(error.code(), 40149);
        assert_matches!(
            error,
            ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))
                if *e.document_id() == preorder.id()
                    && *e.preceding_document_id() == preceding.id()
                    && e.property() == "nameHash"
                    && e.path() == "$creatorId",
            "expected 40149 naming the preceding preorder"
        );
    }

    /// A paid refusal of the name's reveal with `ReferencedEntityNotFoundError` (40120).
    fn assert_no_name_commitment(result: StateTransitionExecutionResult) {
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(e)),
                ..
            } if e.path() == "$creatorId",
            "expected 40120 at $creatorId"
        );
    }

    /// The type in the fixture parses `chooseFirst` in the constraints beside `findBy`.
    #[test]
    fn should_parse_the_fixture_name_as_choose_first_its_preorders() {
        let fixture = choose_first_fixture(true);
        let name: DocumentTypeRef = fixture
            .contract
            .document_type_for_name("name")
            .expect("expected the name type");
        let declarations = name.reference_declarations().collect::<Vec<_>>();
        let [(ReferenceHolder::Creator, PropertyReference::Value(target))] =
            declarations.as_slice()
        else {
            panic!("expected the creator's reference alone");
        };
        let lookup = target
            .as_any_document_reference()
            .and_then(|declaration| declaration.lookup)
            .expect("expected the creator's lookup");
        assert_eq!(
            lookup.choose_first.as_ref().map(|choose_first| (
                choose_first.among.as_str(),
                choose_first.valid_when_property.as_str()
            )),
            Some(("nameHash", "ownerNameHash"))
        );
    }

    /// Mallory reads the name from Alice's pending reveal and lands a preorder of her own
    /// before the reveal: Alice's older valid preorder refuses Mallory's reveal, which
    /// consumes nothing, and Alice's own reveal, the first committer's, goes through.
    #[tokio::test]
    async fn should_refuse_a_reveal_an_older_valid_commitment_of_another_identity_precedes() {
        let mut fixture = choose_first_fixture(true);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 2).await;
        assert_preceded(result, &mallory, &alice);
        assert!(fixture.document_exists("namePreorder", mallory.id()));

        let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", alice.id()));
    }

    /// Only an older competitor counts: Alice reveals while Mallory's later preorder of the
    /// same name waits.
    #[tokio::test]
    async fn should_create_the_first_committers_reveal_beside_a_younger_competitor() {
        let mut fixture = choose_first_fixture(true);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

        let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", alice.id()));
        assert!(fixture.document_exists("namePreorder", mallory.id()));
    }

    /// Anyone can copy a pending preorder's name hash without knowing the name, and land it
    /// first. A copy is owned by an identity its `ownerNameHash` does not name, whether it
    /// holds the copied preorder's own value (Mallory's) or garbage (Carol's), so it refuses
    /// nothing.
    #[tokio::test]
    async fn should_not_count_a_copied_name_hash() {
        let mut fixture = choose_first_fixture(true);
        let alice_id = fixture.id(Who::Alice);
        preorder_name(
            &mut fixture,
            Who::Mallory,
            owner_name_hash(alice_id),
            COMMIT_HEIGHT - 2,
        )
        .await;
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 1,
        )
        .await;
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

        let result = reveal_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", alice.id()));
    }

    /// Two valid preorders from one block: neither precedes the other, so both reveals pass
    /// `chooseFirst`, and the name's unique index takes the first create.
    #[tokio::test]
    async fn should_not_count_a_competitor_from_the_same_block() {
        let mut fixture = choose_first_fixture(true);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;

        let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", mallory.id()));

        let result = reveal_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            },
            "expected the name's unique index to refuse the second create"
        );
        assert!(fixture.document_exists("namePreorder", alice.id()));
    }

    /// The fixture on a chain at `platform_version` with the name registration of
    /// [`add_name_registration`], its names contested by their label, so a reveal of a label
    /// the pattern matches opens or joins a contest.
    fn contested_choose_first_fixture(
        platform_version: &'static PlatformVersion,
    ) -> CommitRevealFixture {
        contested_choose_first_fixture_with(platform_version, |_| {})
    }

    /// [`contested_choose_first_fixture`] with `change` applied to the contract's JSON after.
    fn contested_choose_first_fixture_with(
        platform_version: &'static PlatformVersion,
        change: impl FnOnce(&mut serde_json::Value),
    ) -> CommitRevealFixture {
        CommitRevealFixture::new_at(platform_version, |contract| {
            add_name_registration(contract, true);
            contract["documentSchemas"]["name"]["indices"][0]["contested"] = label_contest();
            change(contract);
        })
    }

    /// A create that opens or joins a contest is not held to `chooseFirst` from protocol
    /// version 15: the contest decides between its contenders. Alice holds the oldest valid
    /// preorder of a contested name and never reveals it; Mallory and Carol each preorder the
    /// name a block later. At 15 Mallory's reveal opens the contest and Carol's joins it, each
    /// consuming its own preorder. At 14, which runs document reference validation 0, Alice's
    /// preorder still refuses both (40149). Alice's preorder stays either way.
    #[tokio::test]
    async fn should_let_a_contested_reveal_past_an_older_valid_commitment_from_protocol_version_15()
    {
        for protocol_version in [14, PlatformVersion::latest().protocol_version] {
            let mut fixture = contested_choose_first_fixture(
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
            );
            let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
            let mallory = commit_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
            let carol = commit_name(&mut fixture, Who::Carol, REVEAL_HEIGHT).await;

            let opening = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
            let joining = reveal_name(&mut fixture, Who::Carol, REVEAL_HEIGHT + 1).await;
            if protocol_version == 14 {
                assert_preceded(opening, &mallory, &alice);
                assert_preceded(joining, &carol, &alice);
            } else {
                assert_written(opening);
                assert_written(joining);
            }
            for contender in [&mallory, &carol] {
                assert_eq!(
                    fixture.document_exists("namePreorder", contender.id()),
                    protocol_version == 14,
                    "expected a contender's preorder consumed by its reveal at 15 alone, at \
                     {protocol_version}"
                );
            }
            assert!(fixture.document_exists("namePreorder", alice.id()));
        }
    }

    /// A contest decides between its contenders only when the commitments `chooseFirst` orders
    /// are to its values: here the name's commitments hash its label alone, while its
    /// contest is over the label and the parent, so a preorder of the label may be meant for
    /// another parent's contest. The contested reveal is held to the order as any other: at 15
    /// as at 14, Alice's older valid preorder refuses Mallory's (40149).
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_the_order_where_its_commitment_misses_a_contested_value(
    ) {
        for protocol_version in [14, PlatformVersion::latest().protocol_version] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = contested_choose_first_fixture_with(platform_version, |contract| {
                let name = &mut contract["documentSchemas"]["name"]["creatorRefersTo"];
                name["findBy"]["nameHash"]["params"] = serde_json::json!(["normalizedLabel"]);
                name["constraints"]["chooseFirst"]["validWhen"]["ownerNameHash"]["params"] =
                    serde_json::json!(["$ownerId", "normalizedLabel"]);
            });
            let alice = commit_to(&mut fixture, Who::Alice, NAME_LABEL, COMMIT_HEIGHT).await;
            let mallory = commit_to(&mut fixture, Who::Mallory, NAME_LABEL, REVEAL_HEIGHT).await;

            let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
            assert_preceded(result, &mallory, &alice);
            assert!(fixture.document_exists("namePreorder", mallory.id()));
        }
    }

    /// A contest decides between its contenders only when the commitments `chooseFirst` orders
    /// are to the contest's values and nothing more. Here a name's commitments also hold an
    /// `answer`: the order of the commitments to the same name and answer is a rule of the
    /// contract the contest over the name does not decide. The contested reveal is held to it
    /// as any other: at 15 as at 14, Alice's older valid commitment refuses Mallory's (40149).
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_the_order_where_its_commitment_holds_more_than_the_contested_values(
    ) {
        for protocol_version in [14, PlatformVersion::latest().protocol_version] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = contested_choose_first_fixture_with(platform_version, |contract| {
                let name = &mut contract["documentSchemas"]["name"];
                name["properties"]["answer"] = serde_json::json!({
                    "type": "string", "minLength": 1, "maxLength": 63, "position": 2
                });
                name["required"] =
                    serde_json::json!(["normalizedLabel", "normalizedParentDomainName", "answer"]);
                let reference = &mut name["creatorRefersTo"];
                reference["findBy"]["nameHash"]["params"] = serde_json::json!([
                    "normalizedLabel", { "const": "." }, "normalizedParentDomainName",
                    { "const": "/" }, "answer"
                ]);
                reference["constraints"]["chooseFirst"]["validWhen"]["ownerNameHash"]["params"] = serde_json::json!([
                    "$ownerId", "normalizedLabel", { "const": "." },
                    "normalizedParentDomainName", { "const": "/" }, "answer"
                ]);
            });
            let committed = format!("{}/42", full_name());
            let alice = commit_to(&mut fixture, Who::Alice, &committed, COMMIT_HEIGHT).await;
            let mallory = commit_to(&mut fixture, Who::Mallory, &committed, REVEAL_HEIGHT).await;

            let mut values = name_values();
            values.push(("answer", "42".into()));
            let (_, result) = fixture
                .create(Who::Mallory, "name", &values, &[], REVEAL_HEIGHT + 1)
                .await;
            assert_preceded(result, &mallory, &alice);
            assert!(fixture.document_exists("namePreorder", mallory.id()));
        }
    }

    /// A contest decides between its contenders only when it is decided by its index values. A
    /// contract registered at protocol version 14 may hold a contest whose `fieldMatches` read
    /// a property outside the index, here a `tier`, so its writer chooses whether a create of
    /// the same values is contested. At 15 such a contested create is held to the order as
    /// any other: Alice's older valid commitment refuses Mallory's (40149).
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_the_order_where_its_contest_reads_outside_its_index()
    {
        let platform_version_14 = PlatformVersion::get(14).expect("expected the platform version");
        let mut fixture = contested_choose_first_fixture_with(platform_version_14, |contract| {
            let name = &mut contract["documentSchemas"]["name"];
            name["properties"]["tier"] = serde_json::json!({
                "type": "string", "minLength": 1, "maxLength": 10, "position": 2
            });
            name["indices"][0]["contested"]["fieldMatches"] =
                serde_json::json!([{ "field": "tier", "regexPattern": "^gold$" }]);
        });
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT - 1).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let mut data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        data.insert("tier".to_string(), "gold".into());

        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(Who::Mallory),
            None,
            true,
            REVEAL_HEIGHT,
            PlatformVersion::latest(),
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.document_id() == mallory.id() && *e.preceding_document_id() == alice.id()
        );
    }

    /// A contest decides between its contenders only when `chooseFirst` orders their
    /// commitments by age alone, the earliest first. Here the commitments to a contested name
    /// rank by a `priority` each holds, highest first, a rule of the contract the contest does
    /// not apply: at 15 as at 14, Alice's valid commitment of a higher priority refuses
    /// Mallory's reveal (40149), though Mallory committed first.
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_an_order_the_contract_ranks_by_priority() {
        for protocol_version in [14, PlatformVersion::latest().protocol_version] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = contested_choose_first_fixture_with(platform_version, |contract| {
                let preorder = &mut contract["documentSchemas"]["namePreorder"];
                preorder["properties"]["priority"] =
                    serde_json::json!({ "type": "integer", "position": 2 });
                preorder["required"] = serde_json::json!([
                    "$createdAt",
                    "$createdAtBlockHeight",
                    "ownerNameHash",
                    "nameHash",
                    "priority"
                ]);
                preorder["indices"]
                    .as_array_mut()
                    .expect("the preorder's indices")
                    .push(serde_json::json!({
                        "name": "nameHashByPriority",
                        "properties": [{ "nameHash": "asc" }, { "priority": "asc" }]
                    }));
                contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]
                    ["chooseFirst"]["by"] = serde_json::json!([{ "priority": "desc" }]);
            });
            let mallory = commit_ranked(&mut fixture, Who::Mallory, 1, COMMIT_HEIGHT).await;
            let alice = commit_ranked(&mut fixture, Who::Alice, 9, REVEAL_HEIGHT).await;

            let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
            assert_preceded(result, &mallory, &alice);
            assert!(fixture.document_exists("namePreorder", mallory.id()));
        }
    }

    /// `who`'s valid preorder of the name holding `priority`, made in block `height`.
    async fn commit_ranked(
        fixture: &mut CommitRevealFixture,
        who: Who,
        priority: i64,
        height: u64,
    ) -> Document {
        let owner = fixture.id(who);
        let (preorder, result) = fixture
            .create(
                who,
                "namePreorder",
                &[
                    ("ownerNameHash", owner_name_hash(owner)),
                    ("nameHash", name_hash()),
                    ("priority", Value::I64(priority)),
                ],
                &[],
                height,
            )
            .await;
        assert_written(result);
        preorder
    }

    /// A contest decides between its contenders only when a contender's commitment must be at
    /// least a block old: without `minimumAgeBlocks` one who learns the values from a pending
    /// reveal could commit and reveal in that reveal's own block, tie it and win the tie on a
    /// ground document id. Held to the order as any other, Mallory's reveal is refused (40149)
    /// by Alice's older valid commitment.
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_the_order_where_no_minimum_age_is_declared() {
        let mut fixture =
            contested_choose_first_fixture_with(PlatformVersion::latest(), |contract| {
                let constraints =
                    &mut contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"];
                constraints
                    .as_object_mut()
                    .expect("the reference's constraints")
                    .remove("minimumAgeBlocks");
            });
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;

        let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
        assert_preceded(result, &mallory, &alice);
    }

    /// A contest decides between its contenders only when `chooseFirst` ranks their commitments
    /// by creation height alone, ascending: newest first, or with a last `$id` deciding between
    /// the commitments of one block, the order is a rule of the contract the contest does not
    /// apply, and a contested reveal is held to it as any other (40149).
    #[tokio::test]
    async fn should_hold_a_contested_reveal_to_an_order_other_than_its_commitments_age() {
        // Newest first: Alice's later commitment comes before Mallory's
        let mut fixture =
            contested_choose_first_fixture_with(PlatformVersion::latest(), |contract| {
                contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]
                    ["chooseFirst"]["by"] =
                    serde_json::json!([{ "$createdAtBlockHeight": "desc" }]);
            });
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let alice = commit_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
        let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
        assert_preceded(result, &mallory, &alice);

        // Oldest first, a last `$id` breaking ties
        let mut fixture =
            contested_choose_first_fixture_with(PlatformVersion::latest(), |contract| {
                contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]
                    ["chooseFirst"]["by"] = serde_json::json!(["$createdAtBlockHeight", "$id"]);
            });
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
        let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT + 1).await;
        assert_preceded(result, &mallory, &alice);
    }

    /// A create its contest decides reads and bills no competitors: the `findBy` hash, the
    /// lookup and the found preorder's `validWhen` hash are all it pays for, though Carol's copy
    /// and Mallory's older valid preorder of the name are in state.
    #[tokio::test]
    async fn should_bill_no_competitors_for_a_create_its_contest_decides() {
        let mut fixture = contested_choose_first_fixture(PlatformVersion::latest());
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 2,
        )
        .await;
        commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT - 1).await;
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();

        let (result, execution_context, consumed) = fixture.validate_references(
            "name",
            &data,
            fixture.id(Who::Alice),
            None,
            true,
            REVEAL_HEIGHT,
            PlatformVersion::latest(),
        );
        assert!(result.is_valid(), "{:?}", result.errors);
        assert_matches!(
            execution_context.operations_slice(),
            [
                ValidationOperation::DoubleSha256(2),
                ValidationOperation::PrecalculatedOperation(_),
                ValidationOperation::DoubleSha256(2)
            ],
            "the findBy hash, the lookup and the found preorder's validWhen hash alone"
        );
        assert_eq!(
            consumed
                .iter()
                .map(|consumed| consumed.document.document_id)
                .collect::<Vec<_>>(),
            vec![alice.id()]
        );
    }

    /// The fixture with a name registration whose `chooseFirst` orders preorders by `by`.
    fn choose_first_fixture_by(by: serde_json::Value) -> CommitRevealFixture {
        CommitRevealFixture::new_with(move |contract| {
            add_name_registration(contract, true);
            contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]["chooseFirst"] =
                name_choose_first_by(by);
        })
    }

    /// Ordered by `$createdAtBlockHeight` and then `$id`, two valid preorders from one block
    /// are not tied: the one with the lower id comes first, so the other's reveal is refused
    /// and its own stands.
    #[tokio::test]
    async fn should_choose_the_lower_id_from_one_block_when_ordered_by_id_last() {
        let mut fixture =
            choose_first_fixture_by(serde_json::json!(["$createdAtBlockHeight", "$id"]));
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let ((first_who, first), (second_who, second)) = if alice.id() < mallory.id() {
            ((Who::Alice, alice), (Who::Mallory, mallory))
        } else {
            ((Who::Mallory, mallory), (Who::Alice, alice))
        };

        let result = reveal_name(&mut fixture, second_who, REVEAL_HEIGHT).await;
        assert_preceded(result, &second, &first);
        let result = reveal_name(&mut fixture, first_who, REVEAL_HEIGHT).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", first.id()));
    }

    /// Ordered by `$createdAtBlockHeight` and then `$id`, both descending, the preorders of one
    /// block are read by id the way `by` orders them: with a limit of 1, the higher id's
    /// commitment is the one read, and refuses the lower id's reveal, while the higher id's own
    /// reveal stands.
    #[tokio::test]
    async fn should_read_one_blocks_ids_the_way_by_orders_them_within_the_candidate_limit() {
        let mut fixture = choose_first_fixture_by(serde_json::json!([
            { "$createdAtBlockHeight": "desc" },
            { "$id": "desc" }
        ]));
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let ((first_who, first), (second_who, second)) = if alice.id() > mallory.id() {
            ((Who::Alice, alice), (Who::Mallory, mallory))
        } else {
            ((Who::Mallory, mallory), (Who::Alice, alice))
        };
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let mut one_candidate = PlatformVersion::latest().clone();
        one_candidate.system_limits.max_choose_first_candidates = 1;

        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(second_who),
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.document_id() == second.id() && *e.preceding_document_id() == first.id()
        );
        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(first_who),
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// Ordered through a second index level running the other way, `$createdAtBlockHeight`
    /// ascending and then `$ownerId` descending (over an index of (`nameHash`,
    /// `$createdAtBlockHeight`, `$ownerId`)), the preorders of one block are read by owner the
    /// way `by` orders them: with a limit of 1, the higher owner's commitment is the one read,
    /// and refuses the lower owner's reveal, while the higher owner's own reveal stands.
    #[tokio::test]
    async fn should_read_a_second_index_level_the_way_by_orders_it_within_the_candidate_limit() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            add_name_registration(contract, true);
            contract["documentSchemas"]["namePreorder"]["indices"][2]["properties"] = serde_json::json!([
                { "nameHash": "asc" },
                { "$createdAtBlockHeight": "asc" },
                { "$ownerId": "asc" }
            ]);
            contract["documentSchemas"]["name"]["creatorRefersTo"]["constraints"]["chooseFirst"] =
                name_choose_first_by(serde_json::json!([
                    "$createdAtBlockHeight",
                    { "$ownerId": "desc" }
                ]));
        });
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let ((first_who, first), (second_who, second)) =
            if fixture.id(Who::Alice) > fixture.id(Who::Mallory) {
                ((Who::Alice, alice), (Who::Mallory, mallory))
            } else {
                ((Who::Mallory, mallory), (Who::Alice, alice))
            };
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let mut one_candidate = PlatformVersion::latest().clone();
        one_candidate.system_limits.max_choose_first_candidates = 1;

        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(second_who),
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.document_id() == second.id() && *e.preceding_document_id() == first.id()
        );
        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(first_who),
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// Ordered by `$createdAtBlockHeight` descending, the newest valid preorder comes first:
    /// Alice's older one is preceded by Mallory's, whose reveal stands.
    #[tokio::test]
    async fn should_choose_the_newest_when_ordered_descending() {
        let mut fixture =
            choose_first_fixture_by(serde_json::json!([{ "$createdAtBlockHeight": "desc" }]));
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

        let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await;
        assert_preceded(result, &alice, &mallory);
        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 2).await;
        assert_written(result);
    }

    /// A competitor past its `ttl` refuses nothing, though the block-end cleanup has not
    /// deleted it yet. Blocks are a second apart, so Alice's preorder, made in block
    /// `COMMIT_HEIGHT`, expires 3,600 blocks later.
    #[tokio::test]
    async fn should_not_count_an_expired_competitor() {
        let mut fixture = choose_first_fixture(true);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 3_000).await;

        // Up to its expiry it precedes Mallory's
        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 3_599).await;
        assert_preceded(result, &mallory, &alice);

        // From its expiry on it does not, still in state
        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 3_600).await;
        assert_written(result);
        assert!(fixture.document_exists("namePreorder", alice.id()));
        assert!(!fixture.document_exists("namePreorder", mallory.id()));
    }

    /// The writer's own commitment past its `ttl` is gone too, whether or not the cleanup has
    /// reached it: its reveal finds no document, as a competitor past it precedes nobody. So
    /// for a create its contest decides, which reads no competitors.
    #[tokio::test]
    async fn should_refuse_revealing_a_commitment_past_its_ttl() {
        for contested in [false, true] {
            let mut fixture = choose_first_fixture_contested_or_not(contested);
            let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

            let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 3_600).await;
            assert_no_name_commitment(result);
            assert!(fixture.document_exists("namePreorder", alice.id()));

            // The block before its expiry it is revealed
            let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 3_599).await;
            assert_written(result);
        }
    }

    /// The name registration fixture, its names contested by their label when `contested`.
    fn choose_first_fixture_contested_or_not(contested: bool) -> CommitRevealFixture {
        if contested {
            contested_choose_first_fixture(PlatformVersion::latest())
        } else {
            choose_first_fixture(true)
        }
    }

    /// The writer's own preorder must be valid too: Mallory copies Alice's pending preorder,
    /// her copy landing first, then learns the name from Alice's reveal. Her copy holds the
    /// name's hash, so `findBy` finds it, but not the hash of her own id and the name, so her
    /// reveal finds no commitment, and her copy precedes nobody: Alice's reveal stands. So for
    /// a create its contest decides, which reads no competitors but still needs a valid
    /// commitment of its own.
    #[tokio::test]
    async fn should_refuse_revealing_from_a_copied_commitment() {
        for contested in [false, true] {
            let mut fixture = choose_first_fixture_contested_or_not(contested);
            let alice_id = fixture.id(Who::Alice);
            let copy = preorder_name(
                &mut fixture,
                Who::Mallory,
                owner_name_hash(alice_id),
                COMMIT_HEIGHT - 1,
            )
            .await;
            commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;

            let result = reveal_name(&mut fixture, Who::Mallory, REVEAL_HEIGHT).await;
            assert_no_name_commitment(result);
            assert!(fixture.document_exists("namePreorder", copy.id()));

            let result = reveal_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
            assert_written(result);
        }
    }

    /// `findBy` finds the writer's preorder by the name's hash: one holding another name hash
    /// is no commitment to the name.
    #[tokio::test]
    async fn should_refuse_a_reveal_whose_commitment_holds_another_name_hash() {
        let mut fixture = choose_first_fixture(true);
        let alice_id = fixture.id(Who::Alice);
        preorder_name_holding(
            &mut fixture,
            Who::Alice,
            owner_name_hash(alice_id),
            Value::Bytes32(hash_double(b"b0b.dash")),
            COMMIT_HEIGHT,
        )
        .await;

        let result = reveal_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await;
        assert_no_name_commitment(result);
    }

    /// A reveal consumes its preorder, which then precedes nobody: once Alice reveals, a
    /// later reveal of the same name by Mallory, a join where names are not unique, goes
    /// through.
    #[tokio::test]
    async fn should_not_count_a_consumed_competitor() {
        let mut fixture = choose_first_fixture(false);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 2).await;
        assert_preceded(result, &mallory, &alice);

        let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await;
        assert_written(result);

        let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 3).await;
        assert_written(result);
        assert!(!fixture.document_exists("namePreorder", mallory.id()));
    }

    /// The writer holds at most one commitment to a name, the one its reveal finds: the
    /// unique (`$ownerId`, `nameHash`) index registration demands refuses a second, so none of
    /// the writer's own documents is ever among the competitors.
    #[tokio::test]
    async fn should_hold_one_commitment_of_a_writer_to_a_name() {
        let mut fixture = choose_first_fixture(true);
        preorder_name(
            &mut fixture,
            Who::Alice,
            Value::Bytes32([0xA0; 32]),
            COMMIT_HEIGHT - 1,
        )
        .await;
        let alice_id = fixture.id(Who::Alice);
        let (_, result) = fixture
            .create(
                Who::Alice,
                "namePreorder",
                &[
                    ("ownerNameHash", owner_name_hash(alice_id)),
                    ("nameHash", name_hash()),
                ],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            },
            "expected the writer's second commitment to the name to be refused"
        );
    }

    /// The competitors are read oldest first, at most `max_choose_first_candidates`. When none
    /// of those read is a valid competitor the create stands: here, with a limit of 1, Carol's
    /// copy is the one document read and Alice's valid commitment behind it, in the first
    /// position left out, is not; with a limit of 2 Alice's is the last one read, and refuses,
    /// as at the protocol version 14 limit.
    #[tokio::test]
    async fn should_read_at_most_the_candidate_limit_and_stand_when_none_read_refuses() {
        let mut fixture = choose_first_fixture(true);
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 2,
        )
        .await;
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT - 1).await;
        commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let mallory_id = fixture.id(Who::Mallory);
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();

        let mut one_candidate = PlatformVersion::latest().clone();
        one_candidate.system_limits.max_choose_first_candidates = 1;
        let (result, execution_context, _) = fixture.validate_references(
            "name",
            &data,
            mallory_id,
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert!(result.is_valid(), "{:?}", result.errors);
        // Carol's copy is the one competitor hashed
        assert_eq!(
            execution_context
                .operations_slice()
                .iter()
                .filter(|operation| matches!(operation, ValidationOperation::DoubleSha256(_)))
                .count(),
            3
        );

        let mut two_candidates = PlatformVersion::latest().clone();
        two_candidates.system_limits.max_choose_first_candidates = 2;
        for platform_version in [&two_candidates, PlatformVersion::latest()] {
            let (result, execution_context, _) = fixture.validate_references(
                "name",
                &data,
                mallory_id,
                None,
                false,
                REVEAL_HEIGHT,
                platform_version,
            );
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                    if *e.preceding_document_id() == alice.id()
            );
            // Carol's copy and Alice's commitment are each hashed once
            assert_eq!(
                execution_context
                    .operations_slice()
                    .iter()
                    .filter(|operation| matches!(operation, ValidationOperation::DoubleSha256(_)))
                    .count(),
                4
            );
        }
    }

    /// A document holding the name's hash from a block after an older valid commitment's is
    /// read after it, whatever its id: a copy made once the commitment is in state can not push
    /// it past the candidate limit. With a limit of 1, Alice's commitment is the one read, ahead
    /// of Carol's later copy, and refuses Mallory's reveal.
    #[tokio::test]
    async fn should_read_an_older_valid_commitment_before_a_later_copy() {
        let mut fixture = choose_first_fixture(true);
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT - 2).await;
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 1,
        )
        .await;
        commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT).await;
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();

        let mut one_candidate = PlatformVersion::latest().clone();
        one_candidate.system_limits.max_choose_first_candidates = 1;
        let (result, _, _) = fixture.validate_references(
            "name",
            &data,
            fixture.id(Who::Mallory),
            None,
            false,
            REVEAL_HEIGHT,
            &one_candidate,
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.preceding_document_id() == alice.id()
        );
    }

    /// The `findBy` and `validWhen` hashes are billed as the double SHA-256s they are, the
    /// lookup and the competitors as the queries they are, and each competitor's `validWhen`
    /// value once: Carol's copy, then Mallory's valid preorder, which refuses.
    #[tokio::test]
    async fn should_bill_the_competitors_query_and_one_hash_per_competitor() {
        let mut fixture = choose_first_fixture(true);
        let platform_version = PlatformVersion::latest();
        let alice = fixture.id(Who::Alice);
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 2,
        )
        .await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT - 1).await;
        let alice_preorder = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();

        let (result, execution_context, consumed) = fixture.validate_references(
            "name",
            &data,
            alice,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );

        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.document_id() == alice_preorder.id()
                    && *e.preceding_document_id() == mallory.id()
        );
        // The writer's id and the name (42 bytes) and the name alone (10 bytes) each pad to
        // one block, plus the second pass over the digest
        let [ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(lookup), ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(competitors), ValidationOperation::DoubleSha256(2), ValidationOperation::DoubleSha256(2)] =
            execution_context.operations_slice()
        else {
            panic!(
                "the hashes, the lookup and the competitors query are the billed operations, got \
                 {:?}",
                execution_context.operations_slice()
            );
        };
        // The lookup reads the found preorder; the competitors query reads the two preorders
        // of earlier blocks holding the name's hash
        assert_eq!(
            (lookup.processing_fee, competitors.processing_fee),
            (46_340, 106_160),
            "the lookup and the competitors query bill what they read"
        );
        assert!(consumed.is_empty(), "a refused reveal consumes nothing");
    }

    /// The fees of a reveal choosing the first of the preorders of its name, refused and
    /// accepted: the found preorder's `validWhen` hash, the competitors query and each
    /// competitor's `validWhen` hash are processing, on top of what a reveal without
    /// `chooseFirst` costs. From protocol version 15 the accepted reveal deletes the preorder
    /// it consumes from what its lookup read, without reading it again.
    #[tokio::test]
    async fn should_pin_the_fees_of_a_reveal_choosing_the_first_of_its_preorders() {
        // At 15 the contracts tree also holds the decision proposals contract, one more sibling
        // registered at genesis, which reshapes it so the fixture contract's node is billed
        // fewer bytes to reach (-45_920)
        for (protocol_version, accepted_processing_fee) in [(14, 3_574_720), (15, 3_516_780)] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = CommitRevealFixture::new_at(platform_version, |contract| {
                add_name_registration(contract, true)
            });
            commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
            commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

            let result = reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 2).await;
            let PaidConsensusError { actual_fees, .. } = result else {
                panic!("expected a paid refusal, got {result:?}");
            };
            assert_eq!(
                (actual_fees.processing_fee, actual_fees.storage_fee),
                (639_160, 0),
                "the refused reveal pays the reads and hashes it made, at {protocol_version}"
            );

            let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await;
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result
            else {
                panic!("expected the first committer's reveal to be accepted, got {result:?}");
            };
            assert_eq!(
                (fee_result.processing_fee, fee_result.storage_fee),
                (accepted_processing_fee, 25_299_000),
                "the accepted reveal, at {protocol_version}"
            );
        }
    }

    /// A signer who cannot pay the fee floor gets past the minimum balance pre-check only by
    /// asking the contract owner to pay their gas, and check tx then validates such a batch
    /// against the state in full, since nobody else could be charged for its failure. The
    /// `name` type offers no sponsorship (registration refuses `chooseFirst` beside an offer), so
    /// the request resolves to the signer, and check tx refuses the reveal for the signer's
    /// balance before any of its state is validated: the competitors are never read for free.
    #[tokio::test]
    async fn should_refuse_an_unfunded_signers_sponsorship_request_before_reading_competitors() {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let (mut fixture, _) = preceded_reveal_fixture().await;
        let contract = fixture.contract.clone();

        // Funded, Mallory's reveal is admitted and left to the block, as any other
        let (_, funded) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "name",
                &name_values(),
                &[],
                prefer_contract_owner(),
            )
            .await;
        assert_eq!(fixture.check_tx(&funded), Vec::<u32>::new());

        fixture.set_balance(Who::Mallory, 0);

        // Unfunded, refused for the balance, not by Alice's preorder (40149), which only the
        // competitors read would find
        let (_, unfunded) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "name",
                &name_values(),
                &[],
                prefer_contract_owner(),
            )
            .await;
        assert_eq!(
            fixture.check_tx(&unfunded),
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        // As the same reveal asking nobody to pay is, by the pre-check, before any read
        let (_, unrequested) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;
        assert_eq!(
            fixture.check_tx(&unrequested),
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
    }

    /// The token payment info of a create asking the contract owner to pay its gas, which the
    /// `name` type does not offer (registration refuses `chooseFirst` beside an offer).
    fn prefer_contract_owner() -> Option<TokenPaymentInfo> {
        Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            payment_token_contract_id: None,
            token_contract_position: 0,
            minimum_token_cost: None,
            maximum_token_cost: None,
            gas_fees_paid_by: GasFeesPaidBy::PreferContractOwner,
        }))
    }

    /// The name registration fixture holding Alice's preorder and then Mallory's, the
    /// platform's last block the one of Mallory's, so check tx judges, in the next block, a
    /// reveal where Mallory's preorder is old enough and Alice's precedes it. Returns Alice's
    /// preorder.
    async fn preceded_reveal_fixture() -> (CommitRevealFixture, Document) {
        preceded_reveal_on(choose_first_fixture(true)).await
    }

    /// `fixture`, holding Alice's preorder of the name and then Mallory's, the platform's last
    /// block the one of Mallory's. Returns Alice's preorder.
    async fn preceded_reveal_on(
        mut fixture: CommitRevealFixture,
    ) -> (CommitRevealFixture, Document) {
        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;
        let last = block(COMMIT_HEIGHT + 1);
        fast_forward_to_block(&fixture.platform, last.time_ms, last.height, 0, 0, false);
        (fixture, alice)
    }

    /// Check tx does not validate the state of an unsponsored reveal, so its fee estimate holds
    /// none of the competitor scan a block runs: it reserves the scan's whole budget on top. A
    /// signer one credit short of the estimate so reserved is kept out of the mempool; one who
    /// holds it is admitted, and in the block the refused reveal is paid for and its nonce
    /// spent, rather than refused unpaid for a scan the signer could not cover.
    #[tokio::test]
    async fn should_reserve_the_competitor_scan_budget_when_admitting_a_reveal() {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let (mut fixture, alice) = preceded_reveal_fixture().await;
        let platform_version = PlatformVersion::latest();
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;

        let (errors, estimated) = fixture.check_tx_at(&reveal, FirstTimeCheck);
        assert_eq!(errors, Vec::<u32>::new());
        let estimated = estimated.expect("expected an estimated fee");
        let budget = choose_first_scan_budget(platform_version);
        assert_eq!(budget, 100_000_000);
        assert!(
            estimated.processing_fee > budget,
            "the estimate holds the scan's budget: {estimated:?}"
        );
        let required = estimated.total_base_fee();

        fixture.set_balance(Who::Mallory, required - 1);
        assert_eq!(
            fixture.check_tx(&reveal),
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );

        fixture.set_balance(Who::Mallory, required);
        assert_eq!(fixture.check_tx(&reveal), Vec::<u32>::new());
        let result = fixture.process(&reveal, COMMIT_HEIGHT + 2);
        assert_matches!(
            result,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e)),
                ..
            } if *e.preceding_document_id() == alice.id()
        );
    }

    /// Check tx reserves the scan's budget on a recheck too, where it validates no state of an
    /// unsponsored reveal either: a signer whose balance falls one credit short of the
    /// rechecked estimate, the budget included, leaves the mempool, though it still covers
    /// the estimate without the budget; one holding it stays.
    #[tokio::test]
    async fn should_reserve_the_competitor_scan_budget_on_recheck() {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let (mut fixture, _) = preceded_reveal_fixture().await;
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;
        assert_eq!(fixture.check_tx(&reveal), Vec::<u32>::new());

        let (errors, estimated) = fixture.check_tx_at(&reveal, Recheck);
        assert_eq!(errors, Vec::<u32>::new());
        let required = estimated
            .expect("expected the recheck to estimate the fee")
            .total_base_fee();
        let budget = choose_first_scan_budget(PlatformVersion::latest());
        assert!(required > budget, "the recheck estimate holds the budget");

        fixture.set_balance(Who::Mallory, required - 1);
        assert_eq!(
            fixture.check_tx_at(&reveal, Recheck).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        fixture.set_balance(Who::Mallory, required);
        assert_eq!(fixture.check_tx_at(&reveal, Recheck).0, Vec::<u32>::new());
    }

    /// What check tx asks a signer to hold for `estimated`, the fee estimate of a create that
    /// states the contest's fund: the estimate and the fund it moves out of the identity.
    fn required_with_fund(estimated: &FeeResult, platform_version: &PlatformVersion) -> Credits {
        estimated.total_base_fee()
            + platform_version
                .fee_version
                .vote_resolution_fund_fees
                .contested_document_vote_resolution_fund_required_amount
    }

    /// Check tx reserves the competitor scan's budget for a create its contest decides too,
    /// though the block reads no competitor for it: what the block bills that create beyond the
    /// estimate stays within it. A signer holding the estimate and the contest's fund is
    /// admitted, one credit short is not, and the block accepts the admitted reveal and charges
    /// it, opening the contest.
    #[tokio::test]
    async fn should_reserve_the_competitor_scan_budget_for_a_create_its_contest_decides() {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let platform_version = PlatformVersion::latest();
        let (mut fixture, _) =
            preceded_reveal_on(contested_choose_first_fixture(platform_version)).await;
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;

        let (errors, estimated) = fixture.check_tx_at(&reveal, FirstTimeCheck);
        assert_eq!(errors, Vec::<u32>::new());
        let estimated = estimated.expect("expected an estimated fee");
        assert!(
            estimated.processing_fee > choose_first_scan_budget(platform_version),
            "the estimate holds the scan's budget: {estimated:?}"
        );
        let required = required_with_fund(&estimated, platform_version);

        fixture.set_balance(Who::Mallory, required - 1);
        assert_eq!(
            fixture.check_tx(&reveal),
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        fixture.set_balance(Who::Mallory, required);
        assert_eq!(fixture.check_tx(&reveal), Vec::<u32>::new());
        let result = fixture.process(&reveal, COMMIT_HEIGHT + 2);
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "the block accepts and charges what check tx admitted: {result:?}"
        );
    }

    /// On a recheck too, check tx reserves the competitor scan's budget for a create its
    /// contest decides: a signer holding the rechecked estimate and the contest's fund stays in
    /// the mempool, one credit short leaves it.
    #[tokio::test]
    async fn should_reserve_the_competitor_scan_budget_on_recheck_for_a_create_its_contest_decides()
    {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let platform_version = PlatformVersion::latest();
        let (mut fixture, _) =
            preceded_reveal_on(contested_choose_first_fixture(platform_version)).await;
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;
        assert_eq!(fixture.check_tx(&reveal), Vec::<u32>::new());

        let (errors, estimated) = fixture.check_tx_at(&reveal, Recheck);
        assert_eq!(errors, Vec::<u32>::new());
        let estimated = estimated.expect("expected the recheck to estimate the fee");
        assert!(
            estimated.processing_fee > choose_first_scan_budget(platform_version),
            "the recheck estimate holds the scan's budget: {estimated:?}"
        );
        let required = required_with_fund(&estimated, platform_version);

        fixture.set_balance(Who::Mallory, required - 1);
        assert_eq!(
            fixture.check_tx_at(&reveal, Recheck).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        fixture.set_balance(Who::Mallory, required);
        assert_eq!(fixture.check_tx_at(&reveal, Recheck).0, Vec::<u32>::new());
    }

    /// A `paddedName`: a `name` whose `findBy` and `chooseFirst` functions both read a
    /// transient `pad` of up to 5,120 bytes, which no stored document keeps.
    fn padded_name_schema() -> serde_json::Value {
        let name_params = serde_json::json!([
            "pad",
            { "const": "|" },
            "normalizedLabel",
            { "const": "." },
            "normalizedParentDomainName"
        ]);
        let mut valid_when_params = name_params.clone();
        valid_when_params
            .as_array_mut()
            .expect("an array")
            .insert(0, serde_json::json!("$ownerId"));
        let mut schema = name_schema(
            serde_json::json!({
                "type": "deletableDocument",
                "documentType": "namePreorder",
                "findBy": {
                    "$ownerId": "$ownerId",
                    "nameHash": { "function": "sys.hash.sha256d", "params": name_params }
                },
                "constraints": {
                    "minimumAgeBlocks": 1,
                    "chooseFirst": {
                        "among": "nameHash",
                        "validWhen": {
                            "ownerNameHash": { "function": "sys.hash.sha256d", "params": valid_when_params }
                        },
                        "by": ["$createdAtBlockHeight"]
                    }
                }
            }),
            false,
        );
        schema["properties"]["pad"] = serde_json::json!({
            "type": "array", "byteArray": true, "maxItems": 5120, "position": 2
        });
        schema["transient"] = serde_json::json!(["pad"]);
        schema
    }

    /// Check tx reserves the two hashes a reveal's `chooseFirst` check computes as their own
    /// values make them: a transient param, which no stored document keeps and so no write
    /// estimate prices, makes the reservation grow by the double SHA-256 blocks it adds to
    /// both preimages. From protocol version 15, where each competitor's `validWhen` hash bills
    /// in full, it grows by those blocks for each competitor the scan may read too; at 14, whose
    /// scan bills hashes within its budget, by nothing else.
    #[tokio::test]
    async fn should_reserve_the_hashes_by_the_reveals_own_values() {
        for protocol_version in [14, PlatformVersion::latest().protocol_version] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = CommitRevealFixture::new_at(platform_version, |contract| {
                add_name_registration(contract, true);
                contract["documentSchemas"]["paddedName"] = padded_name_schema();
            });
            let contract = fixture.contract.clone();
            let padded = |pad: usize| {
                let mut values = name_values();
                values.push(("pad", Value::Bytes(vec![0x07; pad])));
                values
            };
            let (_, small) = fixture
                .creation_transition(&contract, Who::Mallory, "paddedName", &padded(1), &[], None)
                .await;
            let (_, large) = fixture
                .creation_transition(
                    &contract,
                    Who::Mallory,
                    "paddedName",
                    &padded(5_000),
                    &[],
                    None,
                )
                .await;
            let fee = |transition: &StateTransition| {
                let (errors, estimated) = fixture.check_tx_at(transition, FirstTimeCheck);
                assert_eq!(errors, Vec::<u32>::new());
                estimated.expect("expected an estimated fee")
            };
            // From protocol version 16 the identity signature pays for hashing the
            // transition's signable bytes, which the pad makes longer.
            let signable_blocks = |transition: &StateTransition| {
                if protocol_version >= 16 {
                    transition
                        .signable_bytes()
                        .expect("expected signable bytes")
                        .len() as u64
                        / 64
                } else {
                    0
                }
            };
            let signed_bytes_blocks = signable_blocks(&large) - signable_blocks(&small);
            let (small, large) = (fee(&small), fee(&large));

            // The findBy preimage is `pad | label . parent`, the validWhen one the writer's
            // id and the same bytes
            let find_by_len = |pad: usize| pad + 1 + NAME_LABEL.len() + 1 + NAME_PARENT.len();
            let function = HashFunction::Sha256d;
            let valid_when_blocks =
                |pad: usize| u64::from(function.block_count(32 + find_by_len(pad)));
            let blocks = |pad: usize| {
                valid_when_blocks(pad) + u64::from(function.block_count(find_by_len(pad)))
            };
            let competitors = if protocol_version >= 15 {
                u64::from(platform_version.system_limits.max_choose_first_candidates)
            } else {
                0
            };
            assert_eq!(
                large.processing_fee - small.processing_fee,
                (blocks(5_000) - blocks(1)
                    + competitors * (valid_when_blocks(5_000) - valid_when_blocks(1))
                    + signed_bytes_blocks)
                    * platform_version.fee_version.hashing.sha256_per_block,
                "at {protocol_version}"
            );
            assert_eq!(
                large.storage_fee, small.storage_fee,
                "the pad is not stored"
            );
        }
    }

    /// The competitors of a reveal, the `name` its `chooseFirst` judges, read with one credit
    /// per competitor, so the scan's budget is 1,000 credits, less than the competitors query
    /// alone: Carol's commitment, holding a hash of nobody's, then Mallory's valid one, then
    /// Alice's, which the reveal finds. Returns the reveal's references validated as Alice's at
    /// `protocol_version`, and Mallory's commitment.
    async fn competitors_read_on_a_tight_budget(
        protocol_version: u32,
    ) -> (
        SimpleConsensusValidationResult,
        StateTransitionExecutionContext,
        Document,
    ) {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the platform version");
        let mut fixture = CommitRevealFixture::new_at(platform_version, |contract| {
            add_name_registration(contract, true)
        });
        preorder_name(
            &mut fixture,
            Who::Carol,
            Value::Bytes32([0xC0; 32]),
            COMMIT_HEIGHT - 2,
        )
        .await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT - 1).await;
        commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let alice = fixture.id(Who::Alice);
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();

        let mut tight_budget = platform_version.clone();
        tight_budget
            .fee_version
            .document_reference
            .choose_first_credits_per_candidate = 1;
        let (result, execution_context, _) = fixture.validate_references(
            "name",
            &data,
            alice,
            None,
            false,
            REVEAL_HEIGHT,
            &tight_budget,
        );
        // The scan reads on past the budget: Mallory's valid preorder refuses
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(StateError::ReferencedDocumentPrecededError(e))]
                if *e.preceding_document_id() == mallory.id()
        );
        (result, execution_context, mallory)
    }

    /// From protocol version 15 the competitors query bills up to the scan's budget, and every
    /// competitor's `validWhen` hash bills in full by the blocks it hashes, past the budget too:
    /// the reveal pays for each hash it makes, however large its preimage.
    #[tokio::test]
    async fn should_bill_every_competitor_hash_past_the_scan_budget() {
        let (_, execution_context, _) =
            competitors_read_on_a_tight_budget(PlatformVersion::latest().protocol_version).await;
        let [ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(_), ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(scan), ValidationOperation::DoubleSha256(2), ValidationOperation::DoubleSha256(2)] =
            execution_context.operations_slice()
        else {
            panic!(
                "the query bills its budget and each competitor its hash, got {:?}",
                execution_context.operations_slice()
            );
        };
        assert_eq!(scan.processing_fee, 1_000);
    }

    /// At protocol version 14 the scan bills as it runs, up to its budget: past it, it bills
    /// what is left of the budget and nothing more, and reads on.
    #[tokio::test]
    async fn should_bill_the_competitor_scan_up_to_its_budget_at_protocol_version_14() {
        let (_, execution_context, _) = competitors_read_on_a_tight_budget(14).await;
        let [ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(_), ValidationOperation::DoubleSha256(2), ValidationOperation::PrecalculatedOperation(scan)] =
            execution_context.operations_slice()
        else {
            panic!(
                "the scan bills one capped operation, got {:?}",
                execution_context.operations_slice()
            );
        };
        assert_eq!(scan.processing_fee, 1_000);
    }

    /// The payer check of a signer who relies on a sponsor runs on every recheck too: a reveal
    /// asking a contract owner who offers nothing to pay its gas, admitted while its signer
    /// could pay, leaves the mempool for its signer's balance once it is spent, before any
    /// competitor is read.
    #[tokio::test]
    async fn should_drop_an_unfunded_signers_sponsorship_request_on_recheck() {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        let (mut fixture, _) = preceded_reveal_fixture().await;
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "name",
                &name_values(),
                &[],
                prefer_contract_owner(),
            )
            .await;
        assert_eq!(fixture.check_tx(&reveal), Vec::<u32>::new());
        assert_eq!(fixture.check_tx_at(&reveal, Recheck).0, Vec::<u32>::new());

        fixture.set_balance(Who::Mallory, 0);
        assert_eq!(
            fixture.check_tx_at(&reveal, Recheck).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
    }

    /// A `domain` whose creation costs a token and whose contract owner pays its gas
    /// (`gasFeesPaidBy: 1`), the token burned.
    fn domain_gas_sponsored_by_contract_owner(contract: &mut serde_json::Value) {
        contract["tokens"] = serde_json::json!({
            "0": {
                "$formatVersion": "0",
                "conventions": {
                    "$formatVersion": "0",
                    "localizations": {
                        "en": {
                            "$formatVersion": "0",
                            "shouldCapitalize": true,
                            "pluralForm": "tickets",
                            "singularForm": "ticket"
                        }
                    },
                    "decimals": 0
                },
                "maxSupply": null
            }
        });
        contract["documentSchemas"]["domain"]["tokenCost"] = serde_json::json!({
            "create": { "tokenPosition": 0, "amount": 1, "effect": 1, "gasFeesPaidBy": 1 }
        });
    }

    /// Alice's reveal of a commitment made in the platform's last block, [`COMMIT_HEIGHT`],
    /// whose gas the contract owner pays. Alice holds the token the reveal costs and
    /// `alice_credits`: with none, she relies on the sponsor. With `naming_the_preorder`, the
    /// reveal names the preorder it consumes under `preorderId`
    /// ([`domain_created_after_its_preorder`]).
    async fn sponsored_reveal_after_a_commit_in_the_last_block(
        fixture: &mut CommitRevealFixture,
        alice_credits: Credits,
        naming_the_preorder: bool,
    ) -> StateTransition {
        let platform_version = fixture.platform_version;

        // The contract owner, who pays the gas
        let (mut owner, _, _) = setup_identity_without_adding_it(4719, dash_to_credits!(0.5));
        owner.set_id(fixture.contract.owner_id());
        fixture
            .platform
            .drive
            .add_new_identity(
                owner,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the contract owner");

        let salt = [0x11; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;
        let last = block(COMMIT_HEIGHT);
        fast_forward_to_block(&fixture.platform, last.time_ms, last.height, 0, 0, false);

        let mut values = subdomain("Alice", "al1ce", "dash", salt);
        if naming_the_preorder {
            values.push(("preorderId", Value::Identifier(preorder.id().to_buffer())));
        }
        let token_id: Identifier = calculate_token_id(fixture.contract.id().as_bytes(), 0).into();
        add_tokens_to_identity(&fixture.platform, token_id, fixture.id(Who::Alice), 1);
        fixture.set_balance(Who::Alice, alice_credits);

        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(
                &contract,
                Who::Alice,
                "domain",
                &values,
                &[],
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(1),
                    gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
                })),
            )
            .await;
        reveal
    }

    /// A signer who cannot pay the fee floor relies on the contract owner to pay the gas of
    /// their reveal, so check tx validates its state, judged at the block it would join: the
    /// next one. A reveal of a commitment made in the platform's last block is old enough
    /// there, and it stays old enough on every recheck at the same committed state, so the
    /// mempool keeps what the next block accepts.
    #[tokio::test]
    async fn should_keep_a_sponsored_reveal_valid_for_the_next_block_on_recheck() {
        let mut fixture = CommitRevealFixture::new_with(domain_gas_sponsored_by_contract_owner);
        let reveal =
            sponsored_reveal_after_a_commit_in_the_last_block(&mut fixture, 0, false).await;

        assert_eq!(
            fixture.check_tx(&reveal),
            Vec::<u32>::new(),
            "the first check admits the reveal, old enough for the next block"
        );
        assert_eq!(
            fixture.check_tx_at(&reveal, Recheck).0,
            Vec::<u32>::new(),
            "a recheck at the same committed state keeps it"
        );

        // The next block accepts it, its contract owner paying the gas
        assert_matches!(
            fixture.process(&reveal, REVEAL_HEIGHT),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// Check tx builds a sponsored batch at the block it would join, as it judges it there:
    /// the heights the batch's documents are stamped with are the next block's. A `domain`
    /// whose rules need a creation height of at least [`REVEAL_HEIGHT`] and after its
    /// preorder's, revealed while the last block is [`COMMIT_HEIGHT`], the preorder's, is
    /// admitted on the first check and every recheck, as the next block accepts it. A recheck
    /// judges again only the rules reading a referenced document, so the rule reading the
    /// preorder's height is the one that sees the height a recheck stamps.
    #[tokio::test]
    async fn should_stamp_a_sponsored_batch_with_the_next_blocks_height_on_check_tx() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            domain_gas_sponsored_by_contract_owner(contract);
            domain_created_from_the_reveal_height(contract);
            domain_created_after_its_preorder(contract);
        });
        let reveal = sponsored_reveal_after_a_commit_in_the_last_block(&mut fixture, 0, true).await;

        assert_eq!(
            fixture.check_tx(&reveal),
            Vec::<u32>::new(),
            "the first check stamps the next block's height"
        );
        assert_eq!(
            fixture.check_tx_at(&reveal, Recheck).0,
            Vec::<u32>::new(),
            "a recheck at the same committed state stamps it too: the domain is created after \
             its preorder"
        );
        assert_matches!(
            fixture.process(&reveal, REVEAL_HEIGHT),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A `domain` whose rule needs a creation height of at least [`REVEAL_HEIGHT`].
    fn domain_created_from_the_reveal_height(contract: &mut serde_json::Value) {
        let domain = &mut contract["documentSchemas"]["domain"];
        domain["required"]
            .as_array_mut()
            .expect("expected the domain's required list")
            .push(serde_json::json!("$createdAtBlockHeight"));
        domain["propertyConstraints"] = serde_json::json!({
            "createdFromTheRevealHeight": {
                "greaterThanOrEqual": ["$createdAtBlockHeight", REVEAL_HEIGHT]
            }
        });
    }

    /// On top of [`domain_created_from_the_reveal_height`], which records the domain's
    /// creation height, a `domain` naming the preorder it consumes under `preorderId`, and a
    /// rule needing its creation height above that preorder's. The rule reads a referenced
    /// document, so a recheck judges it again. It reads through `preorderId`, a stored
    /// reference, as a rule may not read through the transient `preorderSalt`.
    fn domain_created_after_its_preorder(contract: &mut serde_json::Value) {
        let domain = &mut contract["documentSchemas"]["domain"];
        domain["properties"]["preorderId"] = serde_json::json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "refersTo": { "type": "deletableDocument", "documentType": "preorder" },
            "position": 4
        });
        domain["propertyConstraints"]["createdAfterItsPreorder"] = serde_json::json!({
            "greaterThan": [
                "$createdAtBlockHeight",
                { "referenced": ["preorderId", "$createdAtBlockHeight"] }
            ]
        });
    }

    /// A signer who can pay the fee floor does not rely on the contract owner who pays the
    /// gas of their reveal, so check tx does not validate its state, but it still judges the
    /// heights the batch's documents are stamped with: they are the next block's, the block
    /// the batch would join. A `domain` whose rule needs a creation height of at least
    /// [`REVEAL_HEIGHT`], revealed while the last block is [`COMMIT_HEIGHT`], is admitted, as
    /// the next block accepts it.
    #[tokio::test]
    async fn should_stamp_a_funded_signers_sponsored_batch_with_the_next_blocks_height_on_check_tx()
    {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            domain_gas_sponsored_by_contract_owner(contract);
            domain_created_from_the_reveal_height(contract);
        });
        let reveal = sponsored_reveal_after_a_commit_in_the_last_block(
            &mut fixture,
            dash_to_credits!(0.5),
            false,
        )
        .await;

        assert_eq!(
            fixture.check_tx(&reveal),
            Vec::<u32>::new(),
            "the first check stamps the next block's height"
        );
        assert_matches!(
            fixture.process(&reveal, REVEAL_HEIGHT),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_build_every_item_at_the_next_blocks_height_in_check_tx() {
        let mut fixture = CommitRevealFixture::new_with(domain_created_from_the_reveal_height);
        let contract = fixture.contract.clone();
        let mut reveals = vec![];
        for (label, salt) in [("alice", [0x11; 32]), ("carol", [0x22; 32])] {
            let (_, reveal) = fixture
                .creation_transition(
                    &contract,
                    Who::Alice,
                    "domain",
                    &subdomain(label, label, "dash", salt),
                    &[],
                    None,
                )
                .await;
            reveals.push(reveal);
        }
        let batch = signed_pair(
            reveals.remove(0),
            reveals.remove(0),
            &fixture.alice.signer,
            &fixture.alice.key,
        )
        .await;
        let raw = batch.serialize_to_bytes().unwrap();
        let v = batch_version();
        for height in [COMMIT_HEIGHT - 1, COMMIT_HEIGHT] {
            let last = block(height);
            fast_forward_to_block(&fixture.platform, last.time_ms, last.height, 0, 0, false);
            ITEM_HEIGHTS.take();
            let first = check(&fixture.platform, &raw, &[], FirstTimeCheck, &v).unwrap();
            if height < COMMIT_HEIGHT {
                assert!(!first.is_valid(), "{first:?}");
                assert_eq!(first.data.unwrap().item_index, Some(0));
            } else {
                assert!(first.is_valid(), "{first:?}");
                assert_eq!(ITEM_HEIGHTS.take(), [REVEAL_HEIGHT; 2]);
                let recheck = check(&fixture.platform, &raw, &[], Recheck, &v).unwrap();
                assert!(recheck.is_valid(), "{recheck:?}");
                assert_eq!(ITEM_HEIGHTS.take(), [REVEAL_HEIGHT; 2]);
            }
        }
    }

    /// Check tx builds a batch whose signer pays its own gas at the block it would join too:
    /// a `domain` whose rule needs a creation height of at least [`REVEAL_HEIGHT`], revealed
    /// while the last block is [`COMMIT_HEIGHT`], is admitted, as the next block accepts it.
    #[tokio::test]
    async fn should_stamp_an_unsponsored_batch_with_the_next_blocks_height_on_check_tx() {
        let mut fixture = CommitRevealFixture::new_with(domain_created_from_the_reveal_height);
        let salt = [0x11; 32];
        fixture
            .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
            .await;
        let last = block(COMMIT_HEIGHT);
        fast_forward_to_block(&fixture.platform, last.time_ms, last.height, 0, 0, false);
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(
                &contract,
                Who::Alice,
                "domain",
                &subdomain("Alice", "al1ce", "dash", salt),
                &[],
                None,
            )
            .await;

        assert_eq!(
            fixture.check_tx(&reveal),
            Vec::<u32>::new(),
            "the first check stamps the next block's height"
        );
        assert_matches!(
            fixture.process(&reveal, REVEAL_HEIGHT),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A `chooseFirst` into a preorder type of another contract reads that contract's
    /// competitors at write time, as one into its own contract does (it can not consume
    /// there, so the preorders stay).
    #[tokio::test]
    async fn should_judge_choose_first_into_another_contracts_preorders() {
        let mut fixture = choose_first_fixture(true);
        let platform_version = PlatformVersion::latest();
        let mut names = serde_json::json!({
            "$formatVersion": "1",
            "id": Identifier::from([0x51; 32]).to_string(Encoding::Base58),
            "ownerId": Identifier::from([0x52; 32]).to_string(Encoding::Base58),
            "version": 1,
            "documentSchemas": {}
        });
        names["documentSchemas"]["name"] = name_schema(
            serde_json::json!({
                "type": "deletableDocument",
                "contractId": fixture.contract.id().to_string(Encoding::Base58),
                "documentType": "namePreorder",
                "findBy": name_find_by(),
                "constraints": { "minimumAgeBlocks": 1, "chooseFirst": name_choose_first() }
            }),
            true,
        );
        let names = DataContract::from_json(names, true, platform_version)
            .expect("expected to parse the names contract");
        fixture
            .platform
            .drive
            .apply_contract(
                &names,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the names contract");

        let alice = commit_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        let mallory = commit_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 1).await;

        let (_, result) = fixture
            .create_in(
                &names,
                Who::Mallory,
                "name",
                &name_values(),
                &[],
                COMMIT_HEIGHT + 2,
            )
            .await;
        assert_preceded(result, &mallory, &alice);

        let (_, result) = fixture
            .create_in(
                &names,
                Who::Alice,
                "name",
                &name_values(),
                &[],
                COMMIT_HEIGHT + 2,
            )
            .await;
        assert_written(result);
        assert!(fixture.document_exists("namePreorder", alice.id()));
    }

    /// At protocol version 13 the contract parses without its references, `chooseFirst`
    /// included, and document reference validation (generation 0, which that version also
    /// selects) reads and bills nothing for the name: the in-place changes to that generation
    /// are unreachable there.
    #[test]
    fn should_judge_no_choose_first_at_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut contract_json =
            json_document_to_json_value(CONTRACT_PATH).expect("expected the contract json");
        add_name_registration(&mut contract_json, true);
        let contract = DataContract::from_json(contract_json, false, platform_version)
            .expect("protocol version 13 parses the contract, ignoring refersTo");
        let name = contract
            .document_type_for_name("name")
            .expect("expected the name type");
        assert_eq!(name.reference_declarations().count(), 0);
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the contract");

        let (_, contract_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                contract.id().to_buffer(),
                None,
                false,
                None,
                platform_version,
            )
            .expect("expected to fetch the contract");
        let base = DocumentBaseTransitionAction::V0(DocumentBaseTransitionActionV0 {
            id: Identifier::from([0xAB; 32]),
            identity_contract_nonce: 1,
            document_type_name: "name".to_string(),
            data_contract: contract_fetch_info.expect("the contract is in state"),
            token_cost: None,
            shielded_token_payment: None,
            external_token_payment: None,
            gas_fees_paid_by: GasFeesPaidBy::default(),
            contract_gas_fees_paid_by: GasFeesPaidBy::default(),
            declared_action_fee: None,
        });
        let platform_state = platform.state.load();
        let platform_ref = PlatformStateRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
        };
        let data: BTreeMap<String, Value> = name_values()
            .into_iter()
            .map(|(property, value)| (property.to_string(), value))
            .collect();
        let writer = Identifier::from([0x5D; 32]);
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("expected an execution context");
        let result = base
            .validate_document_references(
                &data,
                writer,
                writer,
                Some(writer),
                &DocumentSystemValues::default(),
                None,
                None,
                false,
                &platform_ref,
                &block(REVEAL_HEIGHT),
                &mut Vec::new(),
                None,
                &mut BTreeMap::new(),
                None,
                &mut execution_context,
                platform_version,
            )
            .expect("expected the references to be validated");
        assert!(result.is_valid(), "{:?}", result.errors);
        assert!(execution_context.operations_slice().is_empty());
    }

    /// Check the balance threshold and leave the payer funded at exactly the estimate.
    fn admitted_only_at(
        fixture: &CommitRevealFixture,
        who: Who,
        transition: &StateTransition,
        level: CheckTxLevel,
        version: &PlatformVersion,
    ) -> Credits {
        const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
        fixture.set_balance(who, dash_to_credits!(0.5));
        let required = required_check_tx_fee(fixture, transition, level, version);
        fixture.set_balance(who, required - 1);
        assert_eq!(
            fixture.check_tx_at_version(transition, level, version).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        fixture.set_balance(who, required);
        assert_eq!(
            fixture.check_tx_at_version(transition, level, version).0,
            Vec::<u32>::new()
        );
        required
    }

    /// Holds `who` to `transition`'s check tx estimate at `platform_version` on the first check
    /// and on a recheck, each judged on its own: one credit short of a level's estimate is
    /// refused there and its estimate admitted. Leaves `who` holding the smaller of the two, the
    /// least a signer whose transaction check tx keeps can hold, and returns it. What the
    /// reservation holds shows only in what the block does with that balance.
    fn hold_to_the_check_tx_estimate(
        fixture: &CommitRevealFixture,
        who: Who,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let least = [FirstTimeCheck, Recheck]
            .into_iter()
            .map(|level| admitted_only_at(fixture, who, transition, level, platform_version))
            .min()
            .expect("both levels were checked");
        fixture.set_balance(who, least);
        least
    }

    /// `platform_version` with the lookup query's allowance at `query`, the most one lookup
    /// query a test's create makes costs in a block, so that check tx reserves no margin beyond
    /// what the block bills for the query: whatever else the block bills the create must then
    /// be reserved too.
    fn with_tight_lookup_allowance(
        platform_version: &PlatformVersion,
        query: Credits,
    ) -> PlatformVersion {
        let mut tight = platform_version.clone();
        tight
            .fee_version
            .document_reference
            .lookup_query_credits_reserved = query;
        tight
    }

    /// What a block bills `data`, a `type_name` create by `writer`, for its lookup queries: the
    /// sum of the queries' processing fees document reference validation adds, at
    /// `platform_version`.
    fn lookup_query_cost(
        fixture: &CommitRevealFixture,
        type_name: &str,
        data: &BTreeMap<String, Value>,
        writer: Identifier,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let (result, execution_context, _) = fixture.validate_references(
            type_name,
            data,
            writer,
            None,
            false,
            REVEAL_HEIGHT,
            platform_version,
        );
        assert!(result.is_valid(), "{:?}", result.errors);
        execution_context
            .operations_slice()
            .iter()
            .map(|operation| match operation {
                ValidationOperation::PrecalculatedOperation(fee) => fee.processing_fee,
                _ => 0,
            })
            .sum()
    }

    /// Check tx does not validate the state of a reveal, so its fee estimate held none of what
    /// document reference validation bills a block for the commitment it finds: the key's hash
    /// and the lookup query, and the delete of the commitment it consumes, which the block
    /// prices with the create. It reserves them on the first check and on a recheck: a signer
    /// holding exactly the smaller of the two estimates is charged for the reveal in the block,
    /// at protocol version 14 and 15, and the consumed commitment is gone. The query's
    /// allowance is held to what the block bills for the query, so it leaves no margin to cover
    /// a delete the reservation missed (the key's hash, a few thousand credits, is pinned by
    /// `should_report_the_gas_a_reveal_wants_with_its_billed_reservation_in`).
    #[tokio::test]
    async fn should_reserve_the_lookup_and_the_consumed_commitments_delete_when_admitting_a_reveal()
    {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = CommitRevealFixture::new_at(platform_version, |_| {});
            let salt = [0x11; 32];
            let preorder = fixture
                .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                .await;
            let contract = fixture.contract.clone();
            let (document, reveal) = fixture
                .creation_transition(
                    &contract,
                    Who::Alice,
                    "domain",
                    &subdomain("Alice", "al1ce", "dash", salt),
                    &[],
                    None,
                )
                .await;
            let query = lookup_query_cost(
                &fixture,
                "domain",
                document.properties(),
                fixture.id(Who::Alice),
                platform_version,
            );
            hold_to_the_check_tx_estimate(
                &fixture,
                Who::Alice,
                &reveal,
                &with_tight_lookup_allowance(platform_version, query),
            );

            let result = fixture.process(&reveal, REVEAL_HEIGHT);
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "at {protocol_version}"
            );
            assert!(!fixture.preorder_exists(preorder.id()));
        }
    }

    /// A lookup that does not consume is reserved too: a post finding its author's handle by
    /// name, made by a signer holding exactly the smaller of the check tx and recheck estimates,
    /// is charged in the block, at protocol version 14 and 15.
    #[tokio::test]
    async fn should_reserve_the_lookup_of_a_write_finding_a_document_by_a_value() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let mut fixture = handle_fixture_at(
                "permanentDocument",
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
                |_, _| {},
            );
            make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
            let contract = fixture.contract.clone();
            let (_, post) = fixture
                .creation_transition(
                    &contract,
                    Who::Mallory,
                    "post",
                    &[("authorHandle", text("alice")), ("body", text("gm"))],
                    &[],
                    None,
                )
                .await;
            hold_to_the_check_tx_estimate(
                &fixture,
                Who::Mallory,
                &post,
                PlatformVersion::get(protocol_version).expect("expected the platform version"),
            );

            let result = fixture.process(&post, REVEAL_HEIGHT);
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "at {protocol_version}"
            );
        }
    }

    fn identifier_schema(position: u32) -> serde_json::Value {
        serde_json::json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "position": position
        })
    }

    fn handle_id_schema(kind: &str, position: u32) -> serde_json::Value {
        let mut schema = identifier_schema(position);
        schema["refersTo"] = serde_json::json!({ "type": kind, "documentType": "handle" });
        schema
    }

    #[tokio::test]
    async fn should_reserve_document_reference_reads_that_a_replace_rechecks() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            for (kind, unchanged_reads) in [("permanentDocument", 0), ("deletableDocument", 1)] {
                let mut fixture = handle_fixture_at(kind, platform_version, |_, post| {
                    post["properties"]["authorHandle"] = handle_id_schema(kind, 0);
                });
                let alice = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
                let carol = make_handle(&mut fixture, Who::Carol, "carol", COMMIT_HEIGHT).await;
                let (document, result) = fixture
                    .create(
                        Who::Mallory,
                        "post",
                        &[
                            ("authorHandle", Value::Identifier(alice.id().to_buffer())),
                            ("body", text("first")),
                        ],
                        &[],
                        REVEAL_HEIGHT,
                    )
                    .await;
                assert_matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                );

                let mut revised = document.clone();
                revised.set("body", text("revised"));
                let unchanged = fixture
                    .replacement_transition(Who::Mallory, "post", &revised, |_| {})
                    .await;
                assert_reserved_reads(&fixture, &unchanged, unchanged_reads);
                assert_matches!(
                    fixture.process(&unchanged, REVEAL_HEIGHT + 1),
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                );

                revised
                    .increment_revision()
                    .expect("the revision increments");
                revised.set("authorHandle", Value::Identifier(carol.id().to_buffer()));
                let changed = fixture
                    .replacement_transition(Who::Mallory, "post", &revised, |_| {})
                    .await;
                assert_reserves_document_read(&fixture, &revised, &changed, 1);
            }
        }
    }

    #[tokio::test]
    async fn should_reserve_document_reference_reads_only_for_new_list_elements() {
        let mut fixture = handle_fixture_with("permanentDocument", |_, post| {
            let mut items = handle_id_schema("permanentDocument", 0);
            items
                .as_object_mut()
                .expect("expected an item schema")
                .remove("position");
            post["properties"]["authorHandle"] = serde_json::json!({
                "type": "array",
                "items": items,
                "uniqueItems": true,
                "maxItems": 4,
                "position": 0
            });
        });
        let alice = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        let carol = make_handle(&mut fixture, Who::Carol, "carol", COMMIT_HEIGHT).await;
        let first = Value::Identifier(alice.id().to_buffer());
        let second = Value::Identifier(carol.id().to_buffer());
        let (document, result) = fixture
            .create(
                Who::Mallory,
                "post",
                &[
                    ("authorHandle", Value::Array(vec![first.clone()])),
                    ("body", text("post")),
                ],
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let replace = fixture
            .replacement_transition(Who::Mallory, "post", &document, |post| {
                post.set("authorHandle", Value::Array(vec![first, second]));
            })
            .await;
        assert_reserved_reads(&fixture, &replace, 1);
    }

    #[tokio::test]
    async fn should_reserve_document_reference_contract_and_lookup_on_create() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            check_foreign_reference_reservations(platform_version).await;
        }
    }

    async fn check_foreign_reference_reservations(platform_version: &'static PlatformVersion) {
        let mut fixture = handle_fixture_at("permanentDocument", platform_version, |handle, _| {
            // Keep the referenced document small while making the stored contract large.
            let padding = "x".repeat(145);
            for position in 2..10 {
                let choices = (0..32)
                    .map(|value| format!("{position}-{value}-{padding}"))
                    .collect::<Vec<_>>();
                handle["properties"][format!("detail{position:02}")] = serde_json::json!({
                    "type": "string",
                    "maxLength": 153,
                    "position": position,
                    "enum": choices
                });
            }

            let mut items = identifier_schema(0);
            items
                .as_object_mut()
                .expect("expected an item schema")
                .remove("position");
            handle["properties"]["members"] = serde_json::json!({
                "type": "array",
                "items": items,
                "uniqueItems": true,
                "maxItems": 4,
                "position": 1
            });
        });
        let handle = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        let foreign_id = fixture.contract.id();
        let epoch = fixture.platform.state.load().last_block_info().epoch;
        let (actual_fee, _) = fixture
            .platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                foreign_id.to_buffer(),
                Some(&epoch),
                false,
                None,
                platform_version,
            )
            .expect("expected the block's contract read");
        let query_allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        let actual_fee = actual_fee
            .expect("expected the contract fetch fee")
            .processing_fee;
        assert!(
            actual_fee > 500_000,
            "protocol version {}, large contract fetch {actual_fee}",
            platform_version.protocol_version
        );

        // Check the same cost model with the chain's size limits and fee schedule. Only
        // the dispatch slot differs on PV15.
        let mut estimator_version = platform_version.clone();
        estimator_version
            .drive
            .methods
            .contract
            .costs
            .estimated_contract_fetch_cost = Some(0);
        let contract_allowance = fixture
            .platform
            .drive
            .estimated_contract_fetch_cost(&epoch, &estimator_version)
            .expect("expected the contract allowance")
            .processing_fee;
        assert!(contract_allowance >= actual_fee);

        let assert_bounds =
            |fixture: &CommitRevealFixture, transition: &StateTransition, document_reads: usize| {
                let mut expected = vec![
                    ValidationOperation::PrecalculatedOperation(
                        FeeResult::new_from_processing_fee(query_allowance)
                    );
                    document_reads + 1
                ];
                expected.push(ValidationOperation::PrecalculatedOperation(
                    FeeResult::new_from_processing_fee(contract_allowance),
                ));
                for level in [FirstTimeCheck, Recheck] {
                    assert_eq!(
                        reserved_gas(fixture, transition, level, 0, platform_version).bounds,
                        expected,
                        "protocol version {}, {level:?}",
                        platform_version.protocol_version
                    );
                }
            };

        let mut dynamic_id = identifier_schema(0);
        dynamic_id["refersTo"] = serde_json::json!({
            "type": "permanentDocument",
            "contractId": "$self.targetContract",
            "documentType": "$self.targetType"
        });
        let mut member_id = identifier_schema(0);
        member_id["refersTo"] = serde_json::json!({
            "type": "permanentDocument",
            "contractId": foreign_id.to_string(Encoding::Base58),
            "documentType": "handle",
            "findBy": { "$id": "handleId" },
            "inList": "members"
        });
        let contract = DataContract::from_json(
            serde_json::json!({
                "$formatVersion": "1",
                "id": Identifier::from([0x51; 32]).to_string(Encoding::Base58),
                "ownerId": fixture.id(Who::Alice).to_string(Encoding::Base58),
                "version": 1,
                "documentSchemas": {
                    "dynamicPost": {
                        "type": "object",
                        "properties": {
                            "targetId": dynamic_id,
                            "targetContract": identifier_schema(1),
                            "targetType": { "type": "string", "maxLength": 63, "position": 2 }
                        },
                        "required": ["targetId", "targetContract", "targetType"],
                        "additionalProperties": false
                    },
                    "membersPost": {
                        "type": "object",
                        "properties": {
                            "memberId": member_id,
                            "handleId": identifier_schema(1)
                        },
                        "required": ["memberId"],
                        "additionalProperties": false
                    },
                    "post": {
                        "type": "object",
                        "properties": {
                            "authorHandle": {
                                "type": "string",
                                "maxLength": 63,
                                "position": 0,
                                "refersTo": {
                                    "type": "permanentDocument",
                                    "contractId": fixture.contract.id().to_string(Encoding::Base58),
                                    "documentType": "handle",
                                    "findBy": { "name": "." }
                                }
                            }
                        },
                        "required": ["authorHandle"],
                        "additionalProperties": false
                    }
                }
            }),
            true,
            fixture.platform_version,
        )
        .expect("expected to parse the posts contract");
        fixture
            .platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                fixture.platform_version,
            )
            .expect("expected to apply the posts contract");
        let (_, transition) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "post",
                &[("authorHandle", text("alice"))],
                &[],
                None,
            )
            .await;
        assert_bounds(&fixture, &transition, 1);

        let (_, dynamic) = fixture
            .creation_transition(
                &contract,
                Who::Carol,
                "dynamicPost",
                &[
                    ("targetId", Value::Identifier(handle.id().to_buffer())),
                    ("targetContract", Value::Identifier(foreign_id.to_buffer())),
                    ("targetType", text("handle")),
                ],
                &[],
                None,
            )
            .await;
        assert_bounds(&fixture, &dynamic, 1);

        let (_, missing_id) = fixture
            .creation_transition(
                &contract,
                Who::Alice,
                "membersPost",
                &[("memberId", Value::Identifier(handle.id().to_buffer()))],
                &["handleId"],
                None,
            )
            .await;
        assert_bounds(&fixture, &missing_id, 0);
    }

    #[tokio::test]
    async fn should_reserve_document_reference_removal_only_for_a_kept_value() {
        let mut fixture = CommitRevealFixture::new_with(|contract| {
            contract["config"] = serde_json::json!({
                "$formatVersion": "2",
                "moderation": { "moderators": { "$type": "contractOwner" } }
            });
            let schemas = &mut contract["documentSchemas"];
            schemas["handle"] = serde_json::json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "moderatorAbilities": { "delete": true, "deleteKeepsFields": ["name"] },
                "properties": { "name": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false
            });
            schemas["post"] = serde_json::json!({
                "type": "object",
                "documentsMutable": true,
                "properties": {
                    "authorHandle": handle_id_schema("moderatedDocument", 0),
                    "body": { "type": "string", "maxLength": 63, "position": 1 },
                    "annotation": { "type": "string", "maxLength": 100, "position": 2 }
                },
                "required": ["authorHandle", "body"],
                "propertyConstraints": {
                    "namesTheAuthor": { "equal": ["body", { "referenced": ["authorHandle", "name"] }] }
                },
                "additionalProperties": false
            });
        });
        let alice = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        let carol = make_handle(&mut fixture, Who::Carol, "carol", COMMIT_HEIGHT).await;
        let (mut document, result) = fixture
            .create(
                Who::Mallory,
                "post",
                &[
                    ("authorHandle", Value::Identifier(alice.id().to_buffer())),
                    ("body", text("alice")),
                ],
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        document.set("annotation", text("edited"));
        let kept = fixture
            .replacement_transition(Who::Mallory, "post", &document, |_| {})
            .await;
        assert_reserved_reads(&fixture, &kept, 2);
        assert_matches!(
            fixture.process(&kept, REVEAL_HEIGHT + 1),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        document
            .increment_revision()
            .expect("the revision increments");
        let changed = fixture
            .replacement_transition(Who::Mallory, "post", &document, |post| {
                post.set("authorHandle", Value::Identifier(carol.id().to_buffer()));
                post.set("body", text("carol"));
            })
            .await;
        assert_reserved_reads(&fixture, &changed, 1);
    }

    #[tokio::test]
    async fn should_reserve_document_reference_read_when_clearing_an_immutable_field() {
        let mut fixture = handle_fixture_with("deletableDocument", |_, post| {
            post["properties"]["authorHandle"] = handle_id_schema("deletableDocument", 0);
            post["required"] = serde_json::json!(["body"]);
            post["immutable"] = serde_json::json!(["authorHandle"]);
        });
        let alice = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
        let (document, result) = fixture
            .create(
                Who::Mallory,
                "post",
                &[
                    ("authorHandle", Value::Identifier(alice.id().to_buffer())),
                    ("body", text("post")),
                ],
                &[],
                REVEAL_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let replace = fixture
            .replacement_transition(Who::Mallory, "post", &document, |post| {
                post.remove("authorHandle");
            })
            .await;
        assert_reserved_reads(&fixture, &replace, 1);
    }

    fn assert_reserved_reads(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        count: u64,
    ) {
        let version = fixture.platform_version;
        let without_allowance = with_tight_lookup_allowance(version, 0);
        let expected = count
            * version
                .fee_version
                .document_reference
                .lookup_query_credits_reserved;
        for level in [FirstTimeCheck, Recheck] {
            assert_eq!(
                required_check_tx_fee(fixture, transition, level, version),
                required_check_tx_fee(fixture, transition, level, &without_allowance) + expected,
                "protocol version {}, {level:?}",
                version.protocol_version
            );
        }
    }

    #[tokio::test]
    async fn should_reserve_document_reference_by_id_on_create() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            let mut fixture =
                handle_fixture_at("permanentDocument", platform_version, |_, post| {
                    post["properties"]["authorHandle"] = handle_id_schema("permanentDocument", 0);
                    post["properties"]["editorHandle"] = handle_id_schema("permanentDocument", 2);
                    post["required"] = serde_json::json!(["body"]);
                });
            let handle = make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
            let contract = fixture.contract.clone();
            let (_, without_reference) = fixture
                .creation_transition(
                    &contract,
                    Who::Carol,
                    "post",
                    &[("body", text("no author"))],
                    &["authorHandle", "editorHandle"],
                    None,
                )
                .await;
            assert_reserved_reads(&fixture, &without_reference, 1);

            let (document, transition) = fixture
                .creation_transition(
                    &contract,
                    Who::Mallory,
                    "post",
                    &[
                        ("authorHandle", Value::Identifier(handle.id().to_buffer())),
                        ("editorHandle", Value::Identifier(handle.id().to_buffer())),
                        ("body", text("gm")),
                    ],
                    &[],
                    None,
                )
                .await;
            assert_reserves_document_read(&fixture, &document, &transition, 2);
        }
    }

    #[tokio::test]
    async fn should_reserve_document_reference_lookup_on_replace() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            let mut fixture = handle_fixture_at("permanentDocument", platform_version, |_, _| {});
            make_handle(&mut fixture, Who::Alice, "alice", COMMIT_HEIGHT).await;
            make_handle(&mut fixture, Who::Carol, "carol", COMMIT_HEIGHT).await;
            let (mut document, result) =
                post(&mut fixture, Who::Mallory, "alice", REVEAL_HEIGHT).await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            document.set("authorHandle", text("carol"));
            let transition = fixture
                .replacement_transition(Who::Mallory, "post", &document, |_| {})
                .await;
            assert_reserves_document_read(&fixture, &document, &transition, 1);
        }
    }

    fn required_check_tx_fee(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        level: CheckTxLevel,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let (errors, fee) = fixture.check_tx_at_version(transition, level, platform_version);
        assert!(errors.is_empty(), "{errors:?}");
        fee.expect("expected an estimated fee").total_base_fee()
    }

    fn assert_reserves_document_read(
        fixture: &CommitRevealFixture,
        document: &Document,
        transition: &StateTransition,
        expected_reads: u64,
    ) {
        let platform_version = fixture.platform_version;
        let query = lookup_query_cost(
            fixture,
            "post",
            document.properties(),
            fixture.id(Who::Mallory),
            platform_version,
        );
        assert!(query > 0);
        let without_allowance = with_tight_lookup_allowance(platform_version, 0);
        let tight_version = with_tight_lookup_allowance(platform_version, query);
        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        for level in [FirstTimeCheck, Recheck] {
            let baseline = required_check_tx_fee(fixture, transition, level, &without_allowance);
            for (version, expected) in [(&tight_version, query), (platform_version, allowance)] {
                assert_eq!(
                    required_check_tx_fee(fixture, transition, level, version),
                    baseline + expected_reads * expected,
                    "protocol version {}, {level:?}",
                    platform_version.protocol_version
                );
            }
        }

        // The block also reads document state outside reference validation. Fund the signer
        // with the estimate from the configured allowance, including its margin for reads.
        hold_to_the_check_tx_estimate(fixture, Who::Mallory, transition, platform_version);
        let result = fixture.process(transition, REVEAL_HEIGHT + 1);
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The fee check tx judges `transition` by on its first check at `platform_version`, the
    /// reservations included, and the gas it reports the transition as wanting.
    fn admitted_and_gas_wanted(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> (Credits, Credits) {
        let raw = transition
            .serialize_to_bytes()
            .expect("expected the transition to serialize");
        let state = fixture.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &fixture.platform.drive,
            state: &state,
            config: &fixture.platform.config,
            core_rpc: &fixture.platform.core_rpc,
        };
        let result = fixture
            .platform
            .check_tx(&raw, FirstTimeCheck, &platform_ref, platform_version)
            .expect("expected to check the transaction");
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let checked = result.data.expect("expected a check tx result");
        (
            checked
                .fee_result
                .expect("expected an estimated fee")
                .total_base_fee(),
            checked.gas_wanted,
        )
    }

    /// The processing fee of one double SHA-256 over a preimage of `preimage_len` bytes.
    fn double_sha256_fee(preimage_len: usize, platform_version: &PlatformVersion) -> Credits {
        let mut fee = FeeResult::default();
        ValidationOperation::add_many_to_fee_result(
            &[ValidationOperation::DoubleSha256(
                HashFunction::Sha256d.block_count(preimage_len),
            )],
            &mut fee,
            platform_version,
        )
        .expect("expected to price the hash");
        fee.processing_fee
    }

    /// The fee check tx judges `transition` by at `level` and `platform_version`, the gas it
    /// reports, and, from the event it builds: the operations it reserved, those a block bills
    /// whenever it accepts the transition and the bounds, and the fee of the event without the
    /// bounds and without every reserved operation.
    struct ReservedGas {
        admitted: Credits,
        gas_wanted: Credits,
        billed: Vec<ValidationOperation>,
        bounds: Vec<ValidationOperation>,
        without_bounds: Credits,
        without_reservations: Credits,
    }

    /// [`ReservedGas`] of `transition` at `level`, `billed` the count of reserved operations a
    /// block bills, which check tx adds right before its bounds, last.
    fn reserved_gas(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        level: CheckTxLevel,
        billed: usize,
        platform_version: &PlatformVersion,
    ) -> ReservedGas {
        let raw = transition
            .serialize_to_bytes()
            .expect("expected the transition to serialize");
        let state = fixture.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &fixture.platform.drive,
            state: &state,
            config: &fixture.platform.config,
            core_rpc: &fixture.platform.core_rpc,
        };
        let checked = fixture
            .platform
            .check_tx(&raw, level, &platform_ref, platform_version)
            .expect("expected to check the transaction");
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        let checked = checked.data.expect("expected a check tx result");
        let CheckTxExecutionEvent {
            event,
            reserved_bounds,
            ..
        } = state_transition_to_execution_event_for_check_tx(
            &platform_ref,
            transition,
            Default::default(),
            level,
            &fixture.platform.check_tx_proof_verifier,
            platform_version,
        )
        .expect("expected to build the event")
        .into_data()
        .expect("expected the event to be valid")
        .expect("expected an event");
        let ExecutionEvent::Paid {
            execution_operations,
            ..
        } = &event
        else {
            panic!("expected a paid event");
        };
        let reserved = billed + reserved_bounds.len();
        let operations = execution_operations.len();
        assert_eq!(
            &execution_operations[operations - reserved_bounds.len()..],
            reserved_bounds.as_slice(),
            "the bounds come last"
        );
        let billed_operations = execution_operations
            [operations - reserved..operations - reserved_bounds.len()]
            .to_vec();
        let fee_without_last = |dropped: usize| {
            let mut event = event.clone();
            let ExecutionEvent::Paid {
                execution_operations,
                ..
            } = &mut event
            else {
                panic!("expected a paid event");
            };
            execution_operations.truncate(operations - dropped);
            fixture
                .platform
                .validate_fees_of_event(&event, state.last_block_info(), None, platform_version)
                .expect("expected to validate the fees")
                .data
                .expect("expected a fee")
                .total_base_fee()
        };
        ReservedGas {
            admitted: checked
                .fee_result
                .expect("expected an estimated fee")
                .total_base_fee(),
            gas_wanted: checked.gas_wanted,
            billed: billed_operations,
            bounds: reserved_bounds.clone(),
            without_bounds: fee_without_last(reserved_bounds.len()),
            without_reservations: fee_without_last(reserved),
        }
    }

    /// Check tx holds the payer to the reservation for the reveal and reports
    /// the gas the reveal wants with the part a block bills whenever it accepts the reveal: the
    /// key's double SHA-256 and the consumed commitment's delete are the billed reservation and
    /// stay in the gas, raised by the user fee increase. The allowances for the lookup and the
    /// create's by-id read are left out. The gas is the estimate without those bounds,
    /// exactly or one credit above it (the increase rounds down over the whole fee), at protocol
    /// version 14 and 15, on the first check and on a recheck, with no increase and with one of
    /// 100%. Another allowance moves the fee check tx judges and not the gas it reports.
    #[tokio::test]
    async fn should_report_the_gas_a_reveal_wants_with_its_billed_reservation_in() {
        for protocol_version in CONSUME_PROTOCOL_VERSIONS {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the platform version");
            let mut fixture = CommitRevealFixture::new_at(platform_version, |_| {});
            let salt = [0x11; 32];
            fixture
                .commit(Who::Alice, salt, "al1ce.dash", COMMIT_HEIGHT)
                .await;
            let contract = fixture.contract.clone();
            let block_info = *fixture.platform.state.load().last_block_info();
            let delete = fixture
                .platform
                .drive
                .consumed_document_delete_cost(
                    &contract,
                    contract
                        .document_type_for_name("preorder")
                        .expect("expected the preorder type"),
                    &block_info,
                    platform_version,
                )
                .expect("expected to price the delete")
                .processing_fee;
            let key_blocks = HashFunction::Sha256d.block_count(32 + "al1ce.dash".len());
            let allowance = platform_version
                .fee_version
                .document_reference
                .lookup_query_credits_reserved;
            for user_fee_increase in [0, 100] {
                let (_, reveal) = fixture
                    .creation_transition_raising_fees(
                        &contract,
                        Who::Alice,
                        "domain",
                        &subdomain("Alice", "al1ce", "dash", salt),
                        &[],
                        None,
                        user_fee_increase,
                    )
                    .await;
                for level in [FirstTimeCheck, Recheck] {
                    let at = format!(
                        "at {protocol_version}, {level:?}, an increase of {user_fee_increase}%"
                    );
                    let gas = reserved_gas(&fixture, &reveal, level, 2, platform_version);
                    assert_eq!(
                        gas.billed,
                        vec![
                            ValidationOperation::DoubleSha256(key_blocks),
                            ValidationOperation::PrecalculatedOperation(
                                FeeResult::new_from_processing_fee(delete)
                            ),
                        ],
                        "{at}"
                    );
                    assert_eq!(gas.bounds, vec![precalculated(allowance); 2], "{at}");
                    assert!(
                        gas.gas_wanted == gas.without_bounds
                            || gas.gas_wanted == gas.without_bounds + 1,
                        "{at}: gas wanted {}, estimate without the bound {}",
                        gas.gas_wanted,
                        gas.without_bounds
                    );
                    if user_fee_increase == 0 {
                        assert_eq!(gas.gas_wanted, gas.without_bounds, "{at}");
                    }
                    let billed =
                        double_sha256_fee(32 + "al1ce.dash".len(), platform_version) + delete;
                    assert_eq!(
                        gas.without_bounds - gas.without_reservations,
                        billed * (100 + u64::from(user_fee_increase)) / 100,
                        "{at}: the billed reservation is in the gas"
                    );
                    assert!(gas.admitted > gas.gas_wanted, "{at}");
                }
                if user_fee_increase == 0 {
                    let mut small_allowance = platform_version.clone();
                    small_allowance
                        .fee_version
                        .document_reference
                        .lookup_query_credits_reserved = 1;
                    let (admitted, gas_wanted) =
                        admitted_and_gas_wanted(&fixture, &reveal, platform_version);
                    let (admitted_small, gas_wanted_small) =
                        admitted_and_gas_wanted(&fixture, &reveal, &small_allowance);
                    assert_eq!(gas_wanted_small, gas_wanted);
                    assert_eq!(admitted - admitted_small, 2 * (allowance - 1));
                }
            }
        }
    }

    /// The fixture contract with `memberOrReveal`: a claim whose `ownerRefersTo` is an `anyOf`
    /// of the writer's membership and, second, a reveal of a preorder of its label that
    /// consumes it.
    fn member_or_reveal(contract: &mut serde_json::Value) {
        let mut schema = contract["documentSchemas"]["fallbackClaim"].clone();
        schema["ownerRefersTo"] = serde_json::json!({
            "anyOf": [
                {
                    "type": "deletableDocument",
                    "documentType": "membership",
                    "findBy": { "$ownerId": "." }
                },
                {
                    "type": "deletableDocument",
                    "documentType": "preorder",
                    "findBy": {
                        "saltedDomainHash": {
                            "function": "sys.hash.sha256d",
                            "params": ["preorderSalt", "label"]
                        }
                    },
                    "where": { "$ownerId": "$ownerId" },
                    "consume": true
                }
            ]
        });
        contract["documentSchemas"]["memberOrReveal"] = schema;
    }

    /// An `anyOf` stops at the first operand that holds, so a block bills the work of a later
    /// operand only when every earlier one fails. Check tx holds the payer to all of it, but
    /// reports the gas a claim wants with only the first operand's work: the reveal its second
    /// operand would make, its key's hash and its commitment's delete, is a bound, beside the
    /// allowances for the create and both lookup queries. The block accepts the membership and
    /// neither hashes the key nor consumes the commitment.
    #[tokio::test]
    async fn should_report_the_work_of_an_any_of_operand_after_the_first_as_a_bound() {
        let mut fixture = CommitRevealFixture::new_with(member_or_reveal);
        let platform_version = PlatformVersion::latest();
        let salt = [0x52; 32];
        let preorder = fixture
            .commit(Who::Alice, salt, "fallback", COMMIT_HEIGHT)
            .await;
        let (_, result) = fixture
            .create(
                Who::Alice,
                "membership",
                &[("note", "member".into())],
                &[],
                COMMIT_HEIGHT,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let contract = fixture.contract.clone();
        let (_, claim) = fixture
            .creation_transition(
                &contract,
                Who::Alice,
                "memberOrReveal",
                &[
                    ("label", "fallback".into()),
                    ("preorderSalt", Value::Bytes32(salt)),
                ],
                &[],
                None,
            )
            .await;

        let (admitted, gas_wanted) = admitted_and_gas_wanted(&fixture, &claim, platform_version);
        let block_info = *fixture.platform.state.load().last_block_info();
        let consumed_delete = fixture
            .platform
            .drive
            .consumed_document_delete_cost(
                &contract,
                contract
                    .document_type_for_name("preorder")
                    .expect("expected the preorder type"),
                &block_info,
                platform_version,
            )
            .expect("expected to price the delete")
            .processing_fee;
        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        assert_eq!(
            admitted - gas_wanted,
            3 * allowance
                + double_sha256_fee(32 + "fallback".len(), platform_version)
                + consumed_delete
        );

        let result = fixture.process(&claim, REVEAL_HEIGHT);
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// From protocol version 15 a create deletes the commitment it consumes from what its lookup
    /// read, without reading it again (the create conversion 1), so check tx prices the delete
    /// without that read: it costs less than at 14, where the create deletes the commitment by
    /// its id and reads it first. The lookup's own read is reserved by its query's allowance.
    #[tokio::test]
    async fn should_price_a_consumed_delete_without_reading_the_document_again_from_15() {
        let fixture = CommitRevealFixture::new();
        let contract = fixture.contract.clone();
        let preorder = contract
            .document_type_for_name("preorder")
            .expect("expected the preorder type");
        let block_info = *fixture.platform.state.load().last_block_info();
        let delete_at = |protocol_version: u32| {
            fixture
                .platform
                .drive
                .consumed_document_delete_cost(
                    &contract,
                    preorder,
                    &block_info,
                    PlatformVersion::get(protocol_version).expect("expected the platform version"),
                )
                .expect("expected to price the delete")
                .processing_fee
        };
        assert!(
            delete_at(PlatformVersion::latest().protocol_version) < delete_at(14),
            "at 15 {}, at 14 {}",
            delete_at(PlatformVersion::latest().protocol_version),
            delete_at(14)
        );
    }

    /// A block drops what a failed `anyOf` operand consumes, so a consume in an operand that may
    /// fail while a later one lets the write through is no work the block bills whenever it
    /// accepts the write. `fallbackClaim` holds through `anyOf(allOf(<consuming reveal>,
    /// <membership>), identity)`. Check tx reserves the reveal's delete but reports
    /// it as a bound alongside the optional identity read and the allowances for the create and
    /// both lookups. The first key hash stays in the gas. A writer without a membership is accepted
    /// through the identity, and the commitment stays.
    #[tokio::test]
    async fn should_report_a_consume_an_any_of_may_drop_as_a_bound() {
        let mut fixture = CommitRevealFixture::new();
        let platform_version = PlatformVersion::latest();
        let salt = [0x53; 32];
        let preorder = fixture
            .commit(Who::Mallory, salt, "fallback", COMMIT_HEIGHT)
            .await;
        let contract = fixture.contract.clone();
        let (_, claim) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "fallbackClaim",
                &[
                    ("label", "fallback".into()),
                    ("preorderSalt", Value::Bytes32(salt)),
                ],
                &[],
                None,
            )
            .await;

        let (admitted, gas_wanted) = admitted_and_gas_wanted(&fixture, &claim, platform_version);
        let block_info = *fixture.platform.state.load().last_block_info();
        let consumed_delete = fixture
            .platform
            .drive
            .consumed_document_delete_cost(
                &contract,
                contract
                    .document_type_for_name("preorder")
                    .expect("expected the preorder type"),
                &block_info,
                platform_version,
            )
            .expect("expected to price the delete")
            .processing_fee;
        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        let mut identity_read = FeeResult::default();
        ValidationOperation::add_many_to_fee_result(
            &[ValidationOperation::RetrieveIdentity(
                RetrieveIdentityInfo::only_revision(),
            )],
            &mut identity_read,
            platform_version,
        )
        .expect("expected to price the optional identity read");
        assert_eq!(
            admitted - gas_wanted,
            3 * allowance + consumed_delete + identity_read.processing_fee
        );

        let result = fixture.process(&claim, REVEAL_HEIGHT);
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        assert!(fixture.preorder_exists(preorder.id()));
    }

    /// A create its contest decides reads no `chooseFirst` competitor in a block, so check tx
    /// reserves none of their hashes for it, where it reserves them for an uncontested reveal of
    /// the same name; both keep the competitor scan's budget. Their bounds differ by exactly the
    /// hashes of the competitors the scan may read.
    #[tokio::test]
    async fn should_reserve_no_competitor_hashes_for_a_create_its_contest_decides() {
        let platform_version = PlatformVersion::latest();
        let (uncontested, _) = preceded_reveal_fixture().await;
        let (contested, _) =
            preceded_reveal_on(contested_choose_first_fixture(platform_version)).await;
        let mut bounds = Vec::new();
        for mut fixture in [uncontested, contested] {
            let contract = fixture.contract.clone();
            let (_, reveal) = fixture
                .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
                .await;
            let (admitted, gas_wanted) =
                admitted_and_gas_wanted(&fixture, &reveal, platform_version);
            bounds.push(admitted - gas_wanted);
        }
        let competitors = u64::from(platform_version.system_limits.max_choose_first_candidates);
        assert_eq!(
            bounds[0] - bounds[1],
            competitors * double_sha256_fee(32 + full_name().len(), platform_version)
        );
        assert!(bounds[1] >= choose_first_scan_budget(platform_version));
    }

    /// A reveal choosing the first of the commitments to its values is reported as wanting no
    /// gas for the work that depends on state. The payer must still cover the competitor scan's
    /// budget, the hashes of the competitors the scan may read, and
    /// the allowances for the create and its lookup. The estimated fee and reported gas differ by
    /// exactly those, so the `findBy` and `validWhen` hashes the check makes for the reveal's own
    /// commitment stay in the gas.
    #[tokio::test]
    async fn should_report_the_gas_a_choose_first_reveal_wants_without_the_scan_budget() {
        let (mut fixture, _) = preceded_reveal_fixture().await;
        let platform_version = PlatformVersion::latest();
        let contract = fixture.contract.clone();
        let (_, reveal) = fixture
            .creation_transition(&contract, Who::Mallory, "name", &name_values(), &[], None)
            .await;
        let (admitted, gas_wanted) = admitted_and_gas_wanted(&fixture, &reveal, platform_version);
        let budget = choose_first_scan_budget(platform_version);
        let competitor_hashes =
            u64::from(platform_version.system_limits.max_choose_first_candidates)
                * double_sha256_fee(32 + full_name().len(), platform_version);
        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        assert!(gas_wanted > 0);
        assert_eq!(
            admitted - gas_wanted,
            budget + competitor_hashes + 2 * allowance,
            "admitted {admitted}, gas wanted {gas_wanted}"
        );
    }

    /// The name registration with a commitment, on types with `permissions`, the contract
    /// Carol's: anyone commits and registers, the commitment and `chooseFirst` deciding which
    /// registration wins, an owner deletes its own, and a registrar Carol enrols removes anyone's
    /// name. The writer positions of the commitment name the actor.
    fn permissioned_name_registration_fixture() -> CommitRevealFixture {
        use dpp::tests::fixtures::document_permissions::{
            find_by_identity, membership_type, versioned_role, with_actor_as_writer,
        };
        CommitRevealFixture::new_owned_by(Who::Carol, |contract| {
            add_name_registration(contract, true);
            contract["config"] = serde_json::json!({
                "$formatVersion": "3",
                "roles": { "registrar": versioned_role(find_by_identity("registrar")) }
            });
            let schemas = &mut contract["documentSchemas"];
            schemas["registrar"] = membership_type(
                serde_json::json!({}),
                serde_json::json!({
                    "ownerEnrols": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
                }),
            );
            schemas["namePreorder"]["permissions"] = serde_json::json!({
                "anyoneCommits": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
            });
            let name = &mut schemas["name"];
            name["canBeDeleted"] = serde_json::json!(true);
            with_actor_as_writer(&mut name["creatorRefersTo"]);
            name["permissions"] = serde_json::json!({
                "anyoneRegisters": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "ownerDeletes": { "roles": "$owner", "actions": ["delete"] },
                "ownerTransfers": { "roles": "$owner", "actions": ["transfer"] },
                "registrarRemoves": { "roles": "@registrar", "actions": ["delete"] }
            });
        })
    }

    /// `anyoneRegisters` permits the reveal, and the commitment still refuses it: no preorder
    /// of the name by the revealing identity.
    #[tokio::test]
    async fn should_refuse_a_permitted_reveal_without_a_commitment() {
        let mut fixture = permissioned_name_registration_fixture();
        assert_no_name_commitment(reveal_name(&mut fixture, Who::Alice, REVEAL_HEIGHT).await);
    }

    /// A reveal in the block of its preorder is refused by the commitment's
    /// `minimumAgeBlocks`, and the preorder stays.
    #[tokio::test]
    async fn should_refuse_a_permitted_reveal_in_the_block_of_its_commitment() {
        let mut fixture = permissioned_name_registration_fixture();
        let alice = fixture.id(Who::Alice);
        let preorder = preorder_name(
            &mut fixture,
            Who::Alice,
            owner_name_hash(alice),
            COMMIT_HEIGHT,
        )
        .await;
        let result = reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT).await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentRequirementNotMetError(_)
                ),
                ..
            },
            "the commitment is too young"
        );
        assert!(fixture.document_exists("namePreorder", preorder.id()));
    }

    /// A reveal whose commitment comes after another identity's valid one loses `chooseFirst`
    /// though `anyoneRegisters` permits it; the first committer's reveal wins and consumes its
    /// commitment, checked against `validWhen` hashing the actor.
    #[tokio::test]
    async fn should_let_the_first_commitment_win_and_consume_it_on_a_permission_type() {
        let mut fixture = permissioned_name_registration_fixture();
        let (alice, mallory) = (fixture.id(Who::Alice), fixture.id(Who::Mallory));
        let first = preorder_name(
            &mut fixture,
            Who::Alice,
            owner_name_hash(alice),
            COMMIT_HEIGHT,
        )
        .await;
        let second = preorder_name(
            &mut fixture,
            Who::Mallory,
            owner_name_hash(mallory),
            COMMIT_HEIGHT + 1,
        )
        .await;

        assert_preceded(
            reveal_name(&mut fixture, Who::Mallory, COMMIT_HEIGHT + 2).await,
            &second,
            &first,
        );
        assert_matches!(
            reveal_name(&mut fixture, Who::Alice, COMMIT_HEIGHT + 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "the first commitment wins"
        );
        assert!(
            !fixture.document_exists("namePreorder", first.id()),
            "the winning reveal consumes its commitment"
        );
    }

    /// A registrar removes another identity's name; an identity holding no registrar
    /// membership may not, and the name stays.
    #[tokio::test]
    async fn should_let_a_registrar_remove_another_identitys_name() {
        let mut fixture = permissioned_name_registration_fixture();
        let (alice, carol) = (fixture.id(Who::Alice), fixture.id(Who::Carol));
        preorder_name(
            &mut fixture,
            Who::Alice,
            owner_name_hash(alice),
            COMMIT_HEIGHT,
        )
        .await;
        let (name, result) = fixture
            .create(Who::Alice, "name", &name_values(), &[], REVEAL_HEIGHT)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let result = fixture
            .delete(Who::Mallory, "name", &name, REVEAL_HEIGHT + 1)
            .await;
        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentActionNotPermittedError(_)),
                ..
            },
            "Mallory is no registrar"
        );
        assert!(fixture.document_exists("name", name.id()));

        let (_, result) = fixture
            .create(
                Who::Carol,
                "registrar",
                &[("identityId", Value::Identifier(carol.to_buffer()))],
                &[],
                REVEAL_HEIGHT + 1,
            )
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let result = fixture
            .delete(Who::Carol, "name", &name, REVEAL_HEIGHT + 2)
            .await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "registrarRemoves"
        );
        assert!(!fixture.document_exists("name", name.id()));
    }

    /// Documents with and without a unique index and references checked on create or replace.
    fn add_reservation_types(contract: &mut serde_json::Value) {
        contract["tokens"] = serde_json::json!({
            "0": {
                "$formatVersion": "0",
                "conventions": { "$formatVersion": "0", "localizations": { "en": {
                    "$formatVersion": "0", "shouldCapitalize": true,
                    "pluralForm": "tickets", "singularForm": "ticket" } }, "decimals": 0 },
                "maxSupply": null
            }
        });
        let string =
            |p: u32| serde_json::json!({ "type": "string", "maxLength": 63, "position": p });
        let place = |indices: serde_json::Value| {
            let mut schema = serde_json::json!({
                "type": "object", "documentsMutable": true, "canBeDeleted": true,
                "transferable": 1, "tradeMode": 1,
                "properties": { "code": string(0), "region": string(1),
                    "blob": { "type": "string", "maxLength": 5000, "position": 2 } },
                "required": ["code", "region"], "additionalProperties": false
            });
            if indices.as_array().is_some_and(|i| !i.is_empty()) {
                schema["indices"] = indices;
            }
            schema
        };
        let refer = |p: u32, target: serde_json::Value| {
            let mut schema = identifier_schema(p);
            schema["refersTo"] = target;
            schema
        };
        let message = |props: serde_json::Value| {
            serde_json::json!({
                "type": "object", "documentsMutable": true, "canBeDeleted": true,
                "properties": props, "required": ["note"], "additionalProperties": false
            })
        };
        let schemas = &mut contract["documentSchemas"];
        schemas["plain"] = place(serde_json::json!([]));
        schemas["place"] = place(serde_json::json!([
            { "name": "codeRegion", "properties": [{ "code": "asc" }, { "region": "asc" }], "unique": true }
        ]));
        for (name, kind) in [
            ("toIdentity", "identity"),
            ("toContract", "contract"),
            ("toToken", "token"),
        ] {
            schemas[name] = message(serde_json::json!({
                "target": refer(0, serde_json::json!({"type": kind})), "note": string(1)
            }));
        }
        schemas["twoContracts"] = message(serde_json::json!({
            "one": refer(0, serde_json::json!({ "type": "contract" })),
            "two": refer(1, serde_json::json!({ "type": "contract" })),
            "note": string(2)
        }));
        schemas["toKey"] = message(serde_json::json!({
            "target": refer(0, serde_json::json!({"type": "identityPublicKey", "keyIdProperty": "keyId"})),
            "keyId": { "type": "integer", "minimum": 0, "maximum": u32::MAX, "position": 1 },
            "note": string(2) }));
        schemas["toOwnKey"] = message(serde_json::json!({
            "keyId": { "type": "integer", "minimum": 0, "maximum": u32::MAX, "position": 0,
                "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } },
            "note": string(1) }));

        let list = |kind: &str| {
            serde_json::json!({ "type": "array", "uniqueItems": false, "maxItems": 4, "position": 0,
            "items": { "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier", "refersTo": { "type": kind } } })
        };
        for (name, kind) in [
            ("identities", "identity"),
            ("contracts", "contract"),
            ("tokenList", "token"),
        ] {
            schemas[name] =
                message(serde_json::json!({ "targets": list(kind), "note": string(1) }));
        }
        schemas["toOwned"] = schemas["toContract"].clone();
        schemas["toOwned"]["transferable"] = serde_json::json!(1);
        schemas["toOwned"]["properties"]["target"]["refersTo"] =
            serde_json::json!({ "type": "contract", "contractRequirements": { "owner": "self" } });

        schemas["membershipById"] = serde_json::json!({
            "type": "object", "documentsMutable": false, "canBeDeleted": false,
            "properties": { "note": string(0) }, "required": ["note"], "additionalProperties": false
        });
        let enrolled = serde_json::json!({ "type": "permanentDocument", "documentType": "enrolment", "findBy": { "member": "." } });
        let by_id =
            serde_json::json!({ "type": "permanentDocument", "documentType": "membershipById" });
        let identity = serde_json::json!({ "type": "identity" });
        schemas["enrolment"] = serde_json::json!({ "type": "object", "documentsMutable": false, "canBeDeleted": false,
            "properties": { "member": identifier_schema(0) }, "required": ["member"], "additionalProperties": false,
            "indices": [ { "name": "member", "properties": [{ "member": "asc" }], "unique": true } ] });
        for (name, operands) in [
            ("either", serde_json::json!([by_id, identity])),
            ("identityFirst", serde_json::json!([identity, by_id])),
            (
                "nestedFirst",
                serde_json::json!([{ "allOf": [identity, by_id] }, enrolled]),
            ),
            (
                "nestedSecond",
                serde_json::json!([{ "allOf": [by_id, identity] }, enrolled]),
            ),
        ] {
            schemas[name] = message(serde_json::json!({
                "target": refer(0, serde_json::json!({ "anyOf": operands })), "note": string(1)
            }));
        }
        schemas["ownerSole"] = message(serde_json::json!({ "note": string(0) }));
        schemas["ownerSole"]["ownerRefersTo"] = identity.clone();
        schemas["ownerEither"] = message(serde_json::json!({ "note": string(0) }));
        schemas["ownerEither"]["ownerRefersTo"] =
            serde_json::json!({ "anyOf": [identity, enrolled] });
        schemas["creatorSole"] = message(serde_json::json!({ "note": string(0) }));
        schemas["creatorSole"]["transferable"] = serde_json::json!(1);
        schemas["creatorSole"]["creatorRefersTo"] = identity.clone();
        schemas["creatorEither"] = message(serde_json::json!({ "note": string(0) }));
        schemas["creatorEither"]["transferable"] = serde_json::json!(1);
        schemas["creatorEither"]["creatorRefersTo"] =
            serde_json::json!({ "anyOf": [identity, enrolled] });
        let key = |identity_property: &str| {
            serde_json::json!({ "type": "integer", "minimum": 0, "maximum": u32::MAX, "position": 0,
            "refersTo": { "type": "identityPublicKey", "identityProperty": identity_property } })
        };
        schemas["creatorKey"] =
            message(serde_json::json!({ "keyId": key("$creatorId"), "note": string(1) }));
        schemas["creatorKey"]["transferable"] = serde_json::json!(1);
        schemas["propertyKey"] = message(
            serde_json::json!({ "keyId": key("holder"), "holder": identifier_schema(1), "note": string(2) }),
        );
        schemas["tag"] = serde_json::json!({ "type": "object", "indexOnly": true, "documentsMutable": false,
            "properties": { "hashtag": { "type": "string", "maxLength": 59, "position": 0 } }, "required": ["hashtag"],
            "indices": [ { "name": "all", "properties": [{ "hashtag": "asc" }], "terminal": "$ownerId" } ], "additionalProperties": false });
    }

    fn precalculated(fee: Credits) -> ValidationOperation {
        ValidationOperation::PrecalculatedOperation(FeeResult::new_from_processing_fee(fee))
    }

    fn existing_document_read_cost(
        fixture: &CommitRevealFixture,
        type_name: &str,
        id: Identifier,
    ) -> Credits {
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(fixture.platform_version)
                .expect("expected an execution context");
        let tx = fixture.platform.drive.grove.start_transaction();
        fetch_document_with_id(
            &fixture.platform.drive,
            &fixture.contract,
            fixture
                .contract
                .document_type_for_name(type_name)
                .expect("expected the document type"),
            id,
            &BlockInfo::default().epoch,
            &mut context,
            Some(&tx),
            fixture.platform_version,
        )
        .expect("expected to price the document read");
        context
            .operations_slice()
            .iter()
            .map(|o| match o {
                ValidationOperation::PrecalculatedOperation(fee) => fee.processing_fee,
                _ => 0,
            })
            .sum()
    }

    #[tokio::test]
    async fn should_reserve_the_read_of_an_existing_document_on_create() {
        for version in [
            PlatformVersion::get(15).expect("version 15"),
            PlatformVersion::latest(),
        ] {
            let pv = version.protocol_version;
            for type_name in ["plain", "place"] {
                for stored in [false, true] {
                    for level in [FirstTimeCheck, Recheck] {
                        let mut fixture =
                            CommitRevealFixture::new_at(version, add_reservation_types);
                        let contract = fixture.contract.clone();
                        if stored {
                            let blob = "x".repeat(5000);
                            let (_, result) = fixture
                                .create(
                                    Who::Alice,
                                    type_name,
                                    &[
                                        ("code", text("old")),
                                        ("region", text("east")),
                                        ("blob", text(&blob)),
                                    ],
                                    &[],
                                    11,
                                )
                                .await;
                            assert_matches!(
                                result,
                                StateTransitionExecutionResult::SuccessfulExecution { .. }
                            );
                        }
                        let (_, transition) = fixture
                            .creation_transition(
                                &contract,
                                Who::Mallory,
                                type_name,
                                &[("code", text("new")), ("region", text("east"))],
                                &["blob"],
                                None,
                            )
                            .await;
                        admitted_only_at(&fixture, Who::Mallory, &transition, level, version);
                        let result = fixture.process(&transition, 12);
                        assert_matches!(
                            result,
                            StateTransitionExecutionResult::SuccessfulExecution { .. },
                            "{pv} {type_name} {stored} {level:?}"
                        );
                    }
                }
            }
        }
    }

    fn reservation_at(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        level: CheckTxLevel,
        priced_at: &PlatformVersion,
    ) -> CheckTxReservation {
        let state = fixture.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &fixture.platform.drive,
            state: &state,
            config: &fixture.platform.config,
            core_rpc: &fixture.platform.core_rpc,
        };
        let mode = match level {
            FirstTimeCheck => ValidationMode::CheckTx,
            Recheck => ValidationMode::RecheckTx,
        };
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(fixture.platform_version)
                .expect("expected an execution context");
        let action = transition
            .transform_into_action_for_signer(
                &platform_ref,
                &next_block_info(state.last_block_info()),
                &None,
                None,
                mode,
                &mut context,
                None,
            )
            .expect("expected to transform the batch")
            .into_data()
            .expect("expected an action");
        reserve_unvalidated_state_work(&action, &platform_ref, priced_at)
            .expect("expected a reservation")
    }

    /// Compare both parts before check tx appends the operations to the execution context.
    fn assert_reserves(
        fixture: &CommitRevealFixture,
        transition: &StateTransition,
        billed: &[ValidationOperation],
        bounds: &[ValidationOperation],
        at: &str,
    ) {
        let expected = CheckTxReservation {
            billed: billed.to_vec(),
            bounds: bounds.to_vec(),
            unreserved_reads: None,
        };
        for level in [FirstTimeCheck, Recheck] {
            let got = reservation_at(fixture, transition, level, fixture.platform_version);
            assert_eq!(got, expected, "{at} {level:?}");
            // Even one additional billed read must change the comparison.
            let mut extra = got.clone();
            extra.billed.insert(
                0,
                ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::only_revision()),
            );
            assert_ne!(extra, expected);
        }
    }

    #[tokio::test]
    async fn should_reserve_references_to_identities_contracts_tokens_and_keys_on_create() {
        for version in [
            PlatformVersion::get(15).expect("version 15"),
            PlatformVersion::latest(),
        ] {
            let pv = version.protocol_version;
            for type_name in ["toIdentity", "toKey", "toOwnKey", "toToken", "toContract"] {
                let mut fixture = CommitRevealFixture::new_at(version, add_reservation_types);
                let contract = fixture.contract.clone();
                let token_id = calculate_token_id(contract.id().as_bytes(), 0);
                let alice = fixture.id(Who::Alice).to_buffer();
                let mut fields = match type_name {
                    "toIdentity" => vec![("target", Value::Identifier(alice))],
                    "toKey" => vec![
                        ("target", Value::Identifier(alice)),
                        ("keyId", Value::U32(1)),
                    ],
                    "toOwnKey" => vec![("keyId", Value::U32(1))],
                    "toToken" => vec![("target", Value::Identifier(token_id))],
                    _ => vec![("target", Value::Identifier(contract.id().to_buffer()))],
                };
                fields.push(("note", text("n")));
                let (document, transition) = fixture
                    .creation_transition(&contract, Who::Mallory, type_name, &fields, &[], None)
                    .await;
                // Pin the create allowance to measured reads so its margin cannot cover a missing reference.
                let existing = existing_document_read_cost(&fixture, type_name, document.id());
                assert!(existing > 0);
                let allowance = if type_name == "toToken" {
                    let token = fixture
                        .platform
                        .drive
                        .fetch_token_contract_info_with_costs(
                            token_id,
                            &BlockInfo::default(),
                            true,
                            None,
                            version,
                        )
                        .expect("expected to price the token read")
                        .1
                        .processing_fee;
                    existing.max(token)
                } else {
                    existing
                };
                let required = admitted_only_at(
                    &fixture,
                    Who::Mallory,
                    &transition,
                    FirstTimeCheck,
                    &with_tight_lookup_allowance(version, allowance),
                );
                if ["toIdentity", "toKey", "toOwnKey"].contains(&type_name) {
                    fixture.set_balance(Who::Mallory, required - 1);
                    let StateTransitionExecutionResult::UnpaidConsensusError(error) =
                        fixture.process(&transition, 11)
                    else {
                        panic!("expected a balance error for {type_name}")
                    };
                    assert_eq!(error.code(), 40210);
                    let ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
                        error,
                    )) = error
                    else {
                        panic!("expected insufficient balance for {type_name}")
                    };
                    assert_eq!(error.required_balance(), required, "{pv} {type_name}");
                    fixture.set_balance(Who::Mallory, required);
                }
                assert_matches!(
                    fixture.process(&transition, 11),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{pv} {type_name}"
                );
            }
        }
    }

    type Field = (&'static str, Value);
    type Ops = Vec<ValidationOperation>;
    type CreateCase = (&'static str, Vec<Field>, Ops, Ops);
    type ReplaceCase = (&'static str, Vec<Field>, Field, Ops, Ops);

    async fn assert_create_reservations(
        fixture: &mut CommitRevealFixture,
        creates: Vec<CreateCase>,
    ) {
        let pv = fixture.platform_version.protocol_version;
        let contract = fixture.contract.clone();
        for (type_name, mut fields, billed, bounds) in creates {
            fields.push(("note", text("n")));
            let (_, transition) = fixture
                .creation_transition(&contract, Who::Alice, type_name, &fields, &[], None)
                .await;
            assert_reserves(
                fixture,
                &transition,
                &billed,
                &bounds,
                &format!("{pv} create {type_name} {fields:?}"),
            );
        }
    }

    async fn assert_replace_reservations(
        fixture: &mut CommitRevealFixture,
        replaces: Vec<ReplaceCase>,
    ) {
        let pv = fixture.platform_version.protocol_version;
        for (type_name, mut fields, (property, new), billed, bounds) in replaces {
            fields.push(("note", text("n")));
            let (document, result) = fixture
                .create(Who::Mallory, type_name, &fields, &[], 20)
                .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "{type_name}"
            );
            let transition = fixture
                .replacement_transition(Who::Mallory, type_name, &document, |d| {
                    d.set(property, new)
                })
                .await;
            assert_reserves(
                fixture,
                &transition,
                &billed,
                &bounds,
                &format!("{pv} replace {type_name} {property}"),
            );
            for level in [FirstTimeCheck, Recheck] {
                assert_eq!(fixture.check_tx_at(&transition, level).0, Vec::<u32>::new());
            }
            assert_matches!(
                fixture.process(&transition, 21),
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "{type_name} {property}"
            );
        }
    }

    #[tokio::test]
    async fn should_reserve_each_reference_read_once_for_each_checked_value() {
        for version in [
            PlatformVersion::get(15).expect("version 15"),
            PlatformVersion::latest(),
        ] {
            let mut fixture = CommitRevealFixture::new_at_owned_by(
                version,
                Some(Who::Mallory),
                add_reservation_types,
            );
            let contract = fixture.contract.clone();
            let epoch = fixture.platform.state.load().last_block_info().epoch;
            let fetch = precalculated(
                fixture
                    .platform
                    .drive
                    .estimated_contract_fetch_cost_for_check_tx(&epoch, version)
                    .expect("expected the contract estimate")
                    .processing_fee,
            );
            let query = precalculated(
                version
                    .fee_version
                    .document_reference
                    .lookup_query_credits_reserved,
            );
            let id = ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::only_revision());
            let key = ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::one_key());
            let (alice, carol) = (
                Value::Identifier(fixture.id(Who::Alice).to_buffer()),
                Value::Identifier(fixture.id(Who::Carol).to_buffer()),
            );
            let contract_id = Value::Identifier(contract.id().to_buffer());
            let token_id = Value::Identifier(calculate_token_id(contract.id().as_bytes(), 0));

            let list = |x: &[&Value]| Value::Array(x.iter().map(|v| (*v).clone()).collect());
            let (key_zero, key_one) = (Value::U32(0), Value::U32(1));

            let creates: Vec<CreateCase> = vec![
                (
                    "identities",
                    vec![("targets", list(&[&alice, &alice, &carol]))],
                    vec![id.clone(), id.clone()],
                    vec![query.clone()],
                ),
                (
                    "identities",
                    vec![("targets", list(&[]))],
                    vec![],
                    vec![query.clone()],
                ),
                ("toIdentity", vec![], vec![], vec![query.clone()]),
                (
                    "contracts",
                    vec![("targets", list(&[&contract_id, &alice]))],
                    vec![],
                    vec![query.clone(), fetch.clone(), fetch.clone()],
                ),
                (
                    "tokenList",
                    vec![("targets", list(&[&token_id, &token_id]))],
                    vec![],
                    vec![query.clone(), query.clone()],
                ),
                (
                    "twoContracts",
                    vec![("one", contract_id.clone()), ("two", contract_id.clone())],
                    vec![],
                    vec![query.clone(), fetch.clone(), fetch.clone()],
                ),
            ];
            assert_create_reservations(&mut fixture, creates).await;
            let replaces: Vec<ReplaceCase> = vec![
                (
                    "toIdentity",
                    vec![("target", alice.clone())],
                    ("note", text("m")),
                    vec![],
                    vec![],
                ),
                (
                    "toIdentity",
                    vec![("target", alice.clone())],
                    ("target", carol.clone()),
                    vec![id.clone()],
                    vec![],
                ),
                (
                    "toToken",
                    vec![],
                    ("target", token_id.clone()),
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toContract",
                    vec![],
                    ("target", contract_id.clone()),
                    vec![],
                    vec![fetch.clone()],
                ),
                (
                    "toOwned",
                    vec![("target", contract_id.clone())],
                    ("note", text("m")),
                    vec![],
                    vec![fetch.clone()],
                ),
                (
                    "toKey",
                    vec![("target", alice.clone()), ("keyId", key_one.clone())],
                    ("keyId", key_zero.clone()),
                    vec![key.clone()],
                    vec![],
                ),
                (
                    "toKey",
                    vec![("target", alice.clone()), ("keyId", key_one.clone())],
                    ("note", text("m")),
                    vec![],
                    vec![],
                ),
                (
                    "toOwnKey",
                    vec![("keyId", key_one.clone())],
                    ("note", text("m")),
                    vec![key.clone()],
                    vec![],
                ),
                (
                    "identities",
                    vec![("targets", list(&[&alice]))],
                    ("targets", list(&[&alice, &carol])),
                    vec![id.clone()],
                    vec![],
                ),
            ];
            assert_replace_reservations(&mut fixture, replaces).await;
        }
    }

    #[tokio::test]
    async fn should_reserve_reference_reads_only_where_a_block_makes_them() {
        for version in [
            PlatformVersion::get(15).expect("version 15"),
            PlatformVersion::latest(),
        ] {
            let mut fixture = CommitRevealFixture::new_at_owned_by(
                version,
                Some(Who::Mallory),
                add_reservation_types,
            );
            let contract = fixture.contract.clone();
            let query = precalculated(
                version
                    .fee_version
                    .document_reference
                    .lookup_query_credits_reserved,
            );
            let id = ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::only_revision());
            let key = ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::one_key());
            let (alice, carol) = (
                Value::Identifier(fixture.id(Who::Alice).to_buffer()),
                Value::Identifier(fixture.id(Who::Carol).to_buffer()),
            );
            let bad = Value::Text("not an identifier".to_string());

            let (key_zero, key_one) = (Value::U32(0), Value::U32(1));

            let creates: Vec<CreateCase> = vec![
                (
                    "either",
                    vec![("target", alice.clone())],
                    vec![],
                    vec![query.clone(), query.clone(), id.clone()],
                ),
                (
                    "identityFirst",
                    vec![("target", alice.clone())],
                    vec![id.clone()],
                    vec![query.clone(), query.clone()],
                ),
                (
                    "nestedFirst",
                    vec![("target", alice.clone())],
                    vec![id.clone()],
                    vec![query.clone(), query.clone(), query.clone()],
                ),
                (
                    "nestedSecond",
                    vec![("target", alice.clone())],
                    vec![],
                    vec![query.clone(), query.clone(), id.clone(), query.clone()],
                ),
                ("ownerSole", vec![], vec![], vec![query.clone()]),
                (
                    "ownerEither",
                    vec![],
                    vec![id.clone()],
                    vec![query.clone(), query.clone()],
                ),
                ("creatorSole", vec![], vec![], vec![query.clone()]),
                (
                    "creatorEither",
                    vec![],
                    vec![id.clone()],
                    vec![query.clone(), query.clone()],
                ),
                (
                    "creatorKey",
                    vec![("keyId", key_zero.clone())],
                    vec![key.clone()],
                    vec![query.clone()],
                ),
                (
                    "propertyKey",
                    vec![("keyId", key_zero.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toKey",
                    vec![("target", alice.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "propertyKey",
                    vec![("holder", alice.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toKey",
                    vec![("keyId", key_zero.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                // Invalid Base58 text fails identifier conversion before a read.
                (
                    "toIdentity",
                    vec![("target", bad.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toContract",
                    vec![("target", bad.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toToken",
                    vec![("target", bad.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "toKey",
                    vec![("target", bad.clone()), ("keyId", key_zero.clone())],
                    vec![],
                    vec![query.clone()],
                ),
                (
                    "propertyKey",
                    vec![("holder", bad.clone()), ("keyId", key_zero.clone())],
                    vec![],
                    vec![query.clone()],
                ),
            ];
            assert_create_reservations(&mut fixture, creates).await;
            let (_, transition) = fixture
                .creation_transition(
                    &contract,
                    Who::Alice,
                    "tag",
                    &[("hashtag", text("x"))],
                    &[],
                    None,
                )
                .await;
            assert_reserves(
                &fixture,
                &transition,
                &[],
                std::slice::from_ref(&query),
                "indexOnly",
            );

            let replaces: Vec<ReplaceCase> = vec![
                (
                    "creatorKey",
                    vec![("keyId", key_one.clone())],
                    ("note", text("m")),
                    vec![],
                    vec![],
                ),
                (
                    "creatorKey",
                    vec![("keyId", key_one.clone())],
                    ("keyId", key_zero.clone()),
                    vec![key.clone()],
                    vec![],
                ),
                (
                    "propertyKey",
                    vec![("holder", alice.clone()), ("keyId", key_one.clone())],
                    ("holder", carol.clone()),
                    vec![key.clone()],
                    vec![],
                ),
                (
                    "propertyKey",
                    vec![("holder", alice.clone()), ("keyId", key_one.clone())],
                    ("keyId", key_zero.clone()),
                    vec![key.clone()],
                    vec![],
                ),
                (
                    "propertyKey",
                    vec![("holder", alice.clone()), ("keyId", key_one.clone())],
                    ("note", text("m")),
                    vec![],
                    vec![],
                ),
                ("ownerSole", vec![], ("note", text("m")), vec![], vec![]),
            ];
            assert_replace_reservations(&mut fixture, replaces).await;
        }
    }

    #[tokio::test]
    async fn should_reserve_a_creates_document_read_from_protocol_version_12() {
        let mut fixture = CommitRevealFixture::new_with(add_reservation_types);
        let contract = fixture.contract.clone();
        let (_, transition) = fixture
            .creation_transition(
                &contract,
                Who::Mallory,
                "plain",
                &[("code", text("a")), ("region", text("east"))],
                &["blob"],
                None,
            )
            .await;
        for (pv, count) in [(11, 0), (12, 1), (13, 1)] {
            for level in [FirstTimeCheck, Recheck] {
                let got = reservation_at(
                    &fixture,
                    &transition,
                    level,
                    PlatformVersion::get(pv).expect("expected the platform version"),
                );
                assert!(got.billed.is_empty());
                assert_eq!(got.bounds.len(), count, "{pv}");
            }
        }
    }

    #[tokio::test]
    async fn should_reserve_the_document_read_of_each_create_in_a_batch() {
        let mut fixture = CommitRevealFixture::new_with(add_reservation_types);
        let contract = fixture.contract.clone();
        let mut transitions = Vec::new();
        for code in ["a", "b"] {
            transitions.push(
                fixture
                    .creation_transition(
                        &contract,
                        Who::Alice,
                        "place",
                        &[("code", text(code)), ("region", text("east"))],
                        &["blob"],
                        None,
                    )
                    .await
                    .1,
            );
        }
        let batch = signed_pair(
            transitions.remove(0),
            transitions.remove(0),
            &fixture.alice.signer,
            &fixture.alice.key,
        )
        .await;
        let raw = batch
            .serialize_to_bytes()
            .expect("expected a serialized batch");
        let version = batch_version();
        let none = with_tight_lookup_allowance(&version, 0);
        let allowance = version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        for level in [FirstTimeCheck, Recheck] {
            let fee = |version: &PlatformVersion| {
                let result = check(&fixture.platform, &raw, &[], level, version)
                    .expect("expected to check the batch");
                assert!(result.is_valid(), "{result:?}");
                let data = result.data.expect("expected a checked batch");
                (
                    data.fee_result
                        .expect("expected an estimate")
                        .total_base_fee(),
                    data.gas_wanted,
                )
            };
            let ((with, gas), (without, gas_without)) = (fee(&version), fee(&none));
            assert_eq!(with - without, 2 * allowance, "{level:?}");
            assert_eq!(gas, gas_without);
        }
        // The default tables allow only one transition in a batch.
        assert!(!fixture.check_tx(&batch).is_empty());
    }
}
