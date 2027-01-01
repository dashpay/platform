//! Document permissions enforced through the full ABCI pipeline (protocol version 16): a wiki
//! whose `page` the author edits and deletes, editors (a shared role, read from the `editor`
//! membership the contract owner keeps) fix the text of, and the contract owner deletes; a
//! `notice` only the contract owner posts; a listed `item` an editor annotates and only its
//! owner reprices; a `gift` its owner gives and an editor passes on to anyone but itself, by
//! rules reading the actor, the stored owner and the recipient; an `article` kept with its
//! history, which editors fix as they fix pages; a `badge`, unique by owner and name, its owner
//! and the editors transfer and reprice and only editors buy; and a `plain` type without
//! permissions, owner-only as before.
//!
//! A grantee's write is written in the owner's name; a write no rule could permit is refused
//! before any read, one a role or a condition refuses is refused once the reads are made and
//! paid for. The contract keeps a banlist: a banned identity acts on its own documents only.
//!
//! A `tag`'s `normalizedName` and `normalizedNickname` are generated from its `name` and its
//! optional `nickname`, so a grant of the sources covers them.
//! A `memo` is edited while the contract holds few of them, a total its replace rule reads; a
//! `ticket` is reseated and repriced while few are issued, a total both its rules read.

use super::*;

mod document_permissions_tests {
    use super::super::gas_sponsorship::gas_sponsorship_tests::IDENTITY_INSUFFICIENT_BALANCE;
    use super::super::reference_test_setup::{
        assert_recipient_does_not_exist, assert_successful, create_document, create_transition,
        process_and_commit, process_and_commit_at,
    };
    use super::*;
    use super::super::gas_sponsorship::gas_sponsorship_tests::signed_pair;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::{check_tx::check, version as batch_version};
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
        judge_asset_action, ActedOnVersions, DocumentPermissionResolver,
    };
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::{
        role_leaf_holds, RoleLeafReads,
    };
    use crate::platform_types::platform::{PlatformRef, PlatformStateRef};
    use dpp::data_contract::document_type::permissions::{
        DocumentAction, DocumentTypePermissionsGetters, RoleTarget, SubjectResolver,
    };
    use drive::query::document_history_drive_query::{
        DocumentHistoryDriveQuery, DocumentHistoryFilter,
    };
    use dpp::version::DefaultForPlatformVersion;
    use crate::platform_types::platform_state::PlatformState;
    use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
    use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::config::moderation::ContractModerationReason;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
    use dpp::document::{Document, DocumentV0Setters};
    use dpp::fee::fee_result::FeeResult;
    use dpp::identifier::Identifier;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::signer::Signer;
    use dpp::identity::IdentityPublicKey;
    use dpp::identity::SecurityLevel;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::to_value;
    use dpp::prelude::DataContract;
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionMutRef;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::state_transition::contract_user_moderation_transition::methods::ContractUserModerationTransitionMethodsV0;
    use dpp::state_transition::contract_user_moderation_transition::{
        ContractUserModerationAction, ContractUserModerationTransition,
    };
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::document_permissions::{
        base58, contract_json, find_by_identity, membership_type, versioned_role,
    };
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use dpp::tokens::token_payment_info::TokenPaymentInfo;
    use serde_json::json;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    mod contract_update;

    /// The seed of the stranger's identity, which a contract may name before the platform
    /// holds it.
    const STRANGER_SEED: u64 = 9604;

    /// One identity, its key and signer, and the identity contract nonce it last used.
    struct Member {
        id: Identifier,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        nonce: u64,
    }

    impl Member {
        fn next_nonce(&mut self) -> u64 {
            self.nonce += 1;
            self.nonce
        }
    }

    /// The wiki: `editors` hold an `editor` membership the contract owner keeps, and the
    /// contract owner moderates a banlist.
    fn wiki_contract() -> serde_json::Value {
        contract_json(
            json!({ "editors": versioned_role(find_by_identity("editor")) }),
            json!({ "moderators": { "$type": "contractOwner" }, "banlist": true }),
            json!({
                "editor": membership_type(json!({}), json!({
                    "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                    "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
                })),
                "roster": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "members": { "type": "array", "maxItems": 4, "items": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier"
                        }, "position": 0 }
                    },
                    "required": ["members"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
                    }
                },
                "pin": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "rosterId": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "position": 0,
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "roster",
                                "where": { "members": { "contains": "$actorId" } }
                            }
                        },
                        "label": { "type": "string", "maxLength": 63, "position": 1 }
                    },
                    "required": ["rosterId", "label"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "editorsRepin": { "roles": "@editors", "actions": ["replace"], "fields": ["rosterId"] }
                    }
                },
                "pass": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "indices": [{
                        "name": "byHolderAndHall",
                        "properties": [{ "holderId": "asc" }, { "hall": "asc" }],
                        "unique": true
                    }],
                    "properties": {
                        "holderId": { "type": "identifier", "position": 0 },
                        "hall": { "type": "string", "maxLength": 8, "position": 1 }
                    },
                    "required": ["holderId", "hall"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
                    }
                },
                "booking": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "hall": {
                            "type": "string",
                            "maxLength": 8,
                            "position": 0,
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "pass",
                                "findBy": { "holderId": "$actorId", "hall": "." }
                            }
                        },
                        "note": { "type": "string", "maxLength": 63, "position": 1 }
                    },
                    "required": ["hall", "note"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneBooks": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "editorsAnnotate": { "roles": "@editors", "actions": ["replace"], "fields": ["note"] }
                    }
                },
                "page": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "title": { "type": "string", "maxLength": 64, "position": 0 },
                        "text": { "type": "string", "maxLength": 256, "position": 1 }
                    },
                    "required": ["title", "text"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                        "editorsFixText": { "roles": "@editors", "actions": ["replace"], "fields": ["text"] },
                        "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
                        "contractOwnerDeletes": { "roles": "$contractOwner", "actions": ["delete"] },
                        "editorsRemove": { "roles": "@editors", "actions": ["delete"] }
                    }
                },
                "notice": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "text": { "type": "string", "maxLength": 256, "position": 0 }
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                    "permissions": {
                        "contractOwnerPosts": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
                    }
                },
                "item": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "tradeMode": 1,
                    "properties": {
                        "name": { "type": "string", "maxLength": 64, "position": 0 },
                        "notes": { "type": "string", "maxLength": 64, "position": 1 }
                    },
                    "required": ["name", "notes"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneLists": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                        "ownerPrices": { "roles": "$owner", "actions": ["update_price"] },
                        "editorsAnnotate": { "roles": "@editors", "actions": ["replace"], "fields": ["notes"] }
                    }
                },
                "gift": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "properties": {
                        "name": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "required": ["name"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "previousOwnerGives": {
                            "roles": "$authenticated",
                            "actions": ["transfer"],
                            "when": { "equal": ["$actorId", "$old.$ownerId"] }
                        },
                        "editorsPassItOn": {
                            "roles": "@editors",
                            "actions": ["transfer"],
                            "when": { "notEqual": ["$ownerId", "$actorId"] }
                        }
                    }
                },
                "article": {
                    "type": "object",
                    "documentsMutable": true,
                    "documentsKeepHistory": true,
                    "canBeDeleted": true,
                    "properties": {
                        "title": { "type": "string", "maxLength": 64, "position": 0 },
                        "text": { "type": "string", "maxLength": 256, "position": 1 }
                    },
                    "required": ["title", "text"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                        "editorsFixText": { "roles": "@editors", "actions": ["replace"], "fields": ["text"] }
                    }
                },
                "badge": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "indices": [
                        { "name": "byOwnerAndName", "properties": [{ "$ownerId": "asc" }, { "name": "asc" }], "unique": true }
                    ],
                    "properties": {
                        "name": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "required": ["name"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "ownerTrades": { "roles": "$owner", "actions": ["transfer", "update_price"] },
                        "editorsBroker": { "roles": "@editors", "actions": ["transfer", "update_price"] },
                        "editorsBuy": { "roles": "@editors", "actions": ["purchase"] }
                    }
                },
                "plain": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "text": { "type": "string", "maxLength": 64, "position": 0 }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                },
                "tag": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "name": { "type": "string", "maxLength": 63, "position": 0 },
                        "normalizedName": {
                            "type": "string",
                            "maxLength": 63,
                            "generatedFrom": {
                                "function": "sys.stringTransformations.lowercase",
                                "params": ["name"]
                            },
                            "position": 1
                        },
                        "nickname": { "type": "string", "maxLength": 63, "position": 2 },
                        "normalizedNickname": {
                            "type": "string",
                            "maxLength": 63,
                            "generatedFrom": {
                                "function": "sys.stringTransformations.lowercase",
                                "params": ["nickname"]
                            },
                            "position": 3
                        }
                    },
                    "required": ["name"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneNames": {
                            "roles": "$authenticated",
                            "actions": ["create", "replace"],
                            "fields": ["name", "nickname"]
                        }
                    }
                },
                "memo": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "documentsCountable": true,
                    "properties": {
                        "text": { "type": "string", "maxLength": 64, "position": 0 }
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "anyoneEditsWhileFew": {
                            "roles": "$authenticated",
                            "actions": ["replace"],
                            "fields": ["text"],
                            "when": { "lessThan": [{ "countOf": ["memo"] }, 100] }
                        }
                    }
                },
                "ticket": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "documentsCountable": true,
                    "tradeMode": 1,
                    "properties": {
                        "seat": { "type": "string", "maxLength": 16, "position": 0 }
                    },
                    "required": ["seat"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneIssues": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "anyoneReseatsWhileFew": {
                            "roles": "$authenticated",
                            "actions": ["replace"],
                            "fields": ["seat"],
                            "when": { "lessThan": [{ "countOf": ["ticket"] }, 100] }
                        },
                        "ownerPricesWhileFew": {
                            "roles": "$owner",
                            "actions": ["update_price"],
                            "when": { "lessThan": [{ "countOf": ["ticket"] }, 100] }
                        }
                    }
                }
            }),
        )
    }

    struct Setup {
        platform: TempPlatform<MockCoreRPCLike>,
        platform_state: Arc<PlatformState>,
        contract: DataContract,
        contract_owner: Member,
        author: Member,
        editor: Member,
        stranger: Member,
        rng: StdRng,
    }

    impl Setup {
        /// A platform at the latest protocol version, the wiki registered by its owner, and the
        /// editor enrolled.
        async fn new() -> Self {
            Self::with_contract(wiki_contract()).await
        }

        /// [`Setup::new`] with `contract_json`, a contract keeping the wiki's `editor`
        /// membership, registered in place of the wiki.
        async fn with_contract(contract_json: serde_json::Value) -> Self {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();
            let platform_state = platform.state.load_full();
            let mut member = |seed| {
                let (identity, signer, key) =
                    setup_identity(&mut platform, seed, dash_to_credits!(1.0));
                Member {
                    id: identity.id(),
                    signer,
                    key,
                    nonce: 1,
                }
            };
            let contract_owner = member(9601);
            let author = member(9602);
            let editor = member(9603);
            let stranger = member(STRANGER_SEED);
            let value = to_value(contract_json).expect("the contract converts");
            let mut contract = DataContract::from_value(value, true, platform_version)
                .unwrap_or_else(|error| panic!("expected the wiki to register: {error}"));
            contract.set_owner_id(contract_owner.id);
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
                .expect("expected to apply the wiki");
            let mut setup = Setup {
                platform,
                platform_state,
                contract,
                contract_owner,
                author,
                editor,
                stranger,
                rng: StdRng::seed_from_u64(9600),
            };
            let editor_id = setup.editor.id;
            let (_, result) = setup
                .create(
                    Who::ContractOwner,
                    "editor",
                    &[("identityId", Value::Identifier(editor_id.to_buffer()))],
                )
                .await;
            assert_successful(&result, "the contract owner enrols the editor");
            setup
        }

        fn member(&mut self, who: Who) -> &mut Member {
            match who {
                Who::ContractOwner => &mut self.contract_owner,
                Who::Author => &mut self.author,
                Who::Editor => &mut self.editor,
                Who::Stranger => &mut self.stranger,
            }
        }

        async fn create(
            &mut self,
            who: Who,
            type_name: &str,
            properties: &[(&str, Value)],
        ) -> (Document, StateTransitionsProcessingResult) {
            let member = match who {
                Who::ContractOwner => &mut self.contract_owner,
                Who::Author => &mut self.author,
                Who::Editor => &mut self.editor,
                Who::Stranger => &mut self.stranger,
            };
            let nonce = member.next_nonce();
            create_document(
                &self.platform,
                &self.platform_state,
                &self.contract,
                type_name,
                properties,
                member.id,
                &member.key,
                nonce,
                &member.signer,
                &mut self.rng,
                PlatformVersion::latest(),
            )
            .await
        }

        /// Signs `build`'s transition as `who`, naming it the signer, at its next nonce.
        async fn sign<'s, F, Fut>(&'s mut self, who: Who, build: F) -> StateTransition
        where
            F: FnOnce(
                &'s DataContract,
                &'s IdentityPublicKey,
                u64,
                &'s SimpleSigner,
                StateTransitionCreationOptions,
            ) -> Fut,
            Fut: std::future::Future<Output = StateTransition>,
        {
            let member = match who {
                Who::ContractOwner => &mut self.contract_owner,
                Who::Author => &mut self.author,
                Who::Editor => &mut self.editor,
                Who::Stranger => &mut self.stranger,
            };
            let nonce = member.next_nonce();
            let options = StateTransitionCreationOptions {
                signer_identity_id: Some(member.id),
                ..Default::default()
            };
            build(&self.contract, &member.key, nonce, &member.signer, options).await
        }

        /// `who` replaces `document` with `changes` set, at its next revision.
        async fn replace(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            changes: &[(&str, Value)],
        ) -> StateTransitionsProcessingResult {
            let transition = self
                .replace_transition(who, type_name, document, changes)
                .await;
            process(&self.platform, &self.platform_state, &transition)
        }

        async fn replace_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            changes: &[(&str, Value)],
        ) -> StateTransition {
            let mut replaced = document.clone();
            for (property, value) in changes {
                replaced.set(property, value.clone());
            }
            replaced.increment_revision().expect("revision increments");
            let type_name = type_name.to_string();
            self.sign(
                who,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_replacement_transition_from_document(
                        replaced,
                        contract
                            .document_type_for_name(&type_name)
                            .expect("the type"),
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the replace transition")
                },
            )
            .await
        }

        async fn delete(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
        ) -> StateTransitionsProcessingResult {
            let transition = self.delete_transition(who, type_name, document).await;
            process(&self.platform, &self.platform_state, &transition)
        }

        async fn delete_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
        ) -> StateTransition {
            let document = document.clone();
            let type_name = type_name.to_string();
            self.sign(
                who,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_deletion_transition_from_document(
                        document,
                        contract
                            .document_type_for_name(&type_name)
                            .expect("the type"),
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the delete transition")
                },
            )
            .await
        }

        async fn update_price(
            &mut self,
            who: Who,
            document: &Document,
            price: Credits,
        ) -> StateTransitionsProcessingResult {
            self.update_price_of(who, "item", document, price).await
        }

        async fn update_price_of(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            price: Credits,
        ) -> StateTransitionsProcessingResult {
            let transition = self
                .update_price_transition(who, type_name, document, price)
                .await;
            process(&self.platform, &self.platform_state, &transition)
        }

        async fn update_price_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            price: Credits,
        ) -> StateTransition {
            let mut priced = document.clone();
            priced.increment_revision().expect("revision increments");
            let type_name = type_name.to_string();
            self.sign(
                who,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_update_price_transition_from_document(
                        priced,
                        contract
                            .document_type_for_name(&type_name)
                            .expect("the type"),
                        price,
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the price update transition")
                },
            )
            .await
        }

        /// `who` hands the badge `document` to `recipient`, at its next revision.
        async fn transfer(
            &mut self,
            who: Who,
            document: &Document,
            recipient: Who,
        ) -> StateTransitionsProcessingResult {
            self.transfer_of(who, "badge", document, recipient).await
        }

        /// `who` hands the `type_name` document `document` to `recipient`, at its next
        /// revision.
        async fn transfer_of(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            recipient: Who,
        ) -> StateTransitionsProcessingResult {
            let transition = self
                .transfer_transition(who, type_name, document, recipient)
                .await;
            process(&self.platform, &self.platform_state, &transition)
        }

        async fn transfer_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            recipient: Who,
        ) -> StateTransition {
            let recipient_id = self.member(recipient).id;
            self.transfer_transition_to(who, type_name, document, recipient_id)
                .await
        }

        /// [`Setup::transfer_transition`] to any identifier, an identity's or not.
        async fn transfer_transition_to(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            recipient_id: Identifier,
        ) -> StateTransition {
            let type_name = type_name.to_string();
            let mut transferred = document.clone();
            transferred.properties_mut().remove("$price");
            transferred
                .increment_revision()
                .expect("revision increments");
            self.sign(
                who,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_transfer_transition_from_document(
                        transferred,
                        contract
                            .document_type_for_name(&type_name)
                            .expect("the type"),
                        recipient_id,
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the transfer transition")
                },
            )
            .await
        }

        /// `who` buys the listed `document` of `type_name` at `price`.
        async fn purchase(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            price: Credits,
        ) -> StateTransitionsProcessingResult {
            let transition = self
                .purchase_transition(who, type_name, document, price)
                .await;
            process(&self.platform, &self.platform_state, &transition)
        }

        async fn purchase_transition(
            &mut self,
            who: Who,
            type_name: &str,
            document: &Document,
            price: Credits,
        ) -> StateTransition {
            let buyer_id = self.member(who).id;
            let mut bought = document.clone();
            bought.increment_revision().expect("revision increments");
            let type_name = type_name.to_string();
            self.sign(
                who,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_purchase_transition_from_document(
                        bought,
                        contract
                            .document_type_for_name(&type_name)
                            .expect("the type"),
                        buyer_id,
                        price,
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the purchase transition")
                },
            )
            .await
        }

        /// The error codes of check tx's first check of `transition`, and the fee it estimates,
        /// the reservations included, less the gas it reports wanted: the bounds it reserves.
        fn check_tx(&self, transition: &StateTransition) -> (Vec<u32>, Option<(Credits, Credits)>) {
            let raw = transition
                .serialize_to_bytes()
                .expect("expected the transition to serialize");
            let state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            let result = self
                .platform
                .check_tx(
                    &raw,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    PlatformVersion::latest(),
                )
                .expect("expected to check the transaction");
            let codes = result.errors.iter().map(|error| error.code()).collect();
            let fees = result.data.and_then(|checked| {
                checked.fee_result.map(|fee| {
                    let required = fee.total_base_fee();
                    (required, required - checked.gas_wanted)
                })
            });
            (codes, fees)
        }

        /// Sets `who`'s balance to `credits`.
        fn set_balance(&mut self, who: Who, credits: Credits) {
            let platform_version = PlatformVersion::latest();
            let id = self.member(who).id.to_buffer();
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

        /// The balance of each of the wiki's identities.
        fn balances(&self) -> BTreeMap<Identifier, Credits> {
            [
                &self.contract_owner,
                &self.author,
                &self.editor,
                &self.stranger,
            ]
            .into_iter()
            .map(|member| {
                let balance = self
                    .platform
                    .drive
                    .fetch_identity_balance(member.id.to_buffer(), None, PlatformVersion::latest())
                    .expect("expected to fetch the balance")
                    .expect("expected a balance");
                (member.id, balance)
            })
            .collect()
        }

        /// The fee of the write `result` executed and what it refunded each identity, after
        /// checking that it moved the balances from `before` by that fee, which `payer` paid,
        /// and by those refunds alone.
        fn settled(
            &mut self,
            before: &BTreeMap<Identifier, Credits>,
            payer: Who,
            result: &StateTransitionsProcessingResult,
            because: &str,
        ) -> (FeeResult, BTreeMap<Identifier, Credits>) {
            let payer_id = self.member(payer).id;
            let fee_result = match result.execution_results().as_slice() {
                [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                    fee_result.clone()
                }
                other => panic!("{because}: expected the write to execute, got {other:?}"),
            };
            let refunds: BTreeMap<Identifier, Credits> = before
                .keys()
                .filter_map(|id| {
                    fee_result
                        .fee_refunds
                        .calculate_refunds_amount_for_identity(*id)
                        .map(|refund| (*id, refund))
                })
                .collect();
            assert_eq!(
                refunds.len(),
                fee_result.fee_refunds.0.len(),
                "{because}: every refund is due to one of the wiki's identities"
            );
            let expected: BTreeMap<Identifier, Credits> = before
                .iter()
                .map(|(id, balance)| {
                    let charged = if *id == payer_id {
                        fee_result.total_base_fee()
                    } else {
                        0
                    };
                    let refunded = refunds.get(id).copied().unwrap_or_default();
                    (*id, balance + refunded - charged)
                })
                .collect();
            assert_eq!(
                self.balances(),
                expected,
                "{because}: one identity pays the fee, and each is credited its refund"
            );
            (fee_result, refunds)
        }

        /// Puts `who` on the contract's banlist.
        fn ban(&mut self, who: Who) {
            let identity_id = self.member(who).id;
            self.platform
                .drive
                .add_contract_ban(
                    self.contract.id(),
                    identity_id,
                    &ContractModerationReason::from_text("spam"),
                    self.contract_owner.id,
                    &BlockInfo::default(),
                    true,
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to ban");
        }

        /// The stored document `id` of `type_name`, if any.
        fn stored(&self, type_name: &str, id: Identifier) -> Option<Document> {
            let query = DriveDocumentQuery::new_primary_key_single_item_query(
                &self.contract,
                self.contract
                    .document_type_for_name(type_name)
                    .expect("the type"),
                id,
            );
            self.platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected to query the document")
                .documents_owned()
                .into_iter()
                .next()
        }
    }

    #[derive(Clone, Copy)]
    enum Who {
        ContractOwner,
        Author,
        Editor,
        Stranger,
    }

    fn process(
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_state: &PlatformState,
        transition: &StateTransition,
    ) -> StateTransitionsProcessingResult {
        process_and_commit(
            platform,
            platform_state,
            transition,
            PlatformVersion::latest(),
        )
    }

    /// The transition was refused, paid, by the type's permissions for `reason`.
    fn assert_not_permitted(
        result: &StateTransitionsProcessingResult,
        reason: DocumentActionRefusal,
        because: &str,
    ) -> Credits {
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::DocumentActionNotPermittedError(error)),
                actual_fees,
                ..
            }] => {
                assert_eq!(error.reason(), reason, "{because}");
                actual_fees.processing_fee
            }
            other => panic!("{because}: expected a paid refusal by the permissions, got {other:?}"),
        }
    }

    async fn author_page(setup: &mut Setup) -> Document {
        let (page, result) = setup
            .create(
                Who::Author,
                "page",
                &[("title", "Home".into()), ("text", "draft".into())],
            )
            .await;
        assert_successful(&result, "anyone writes a page");
        page
    }

    /// An editor fixes the text of the author's page: the replace is written in the author's
    /// name, the author still owns the page.
    #[tokio::test]
    async fn should_let_an_editor_fix_the_text_of_anothers_page_in_the_owners_name() {
        let mut setup = Setup::new().await;
        let page = author_page(&mut setup).await;

        let result = setup
            .replace(Who::Editor, "page", &page, &[("text", "fixed".into())])
            .await;
        assert_successful(&result, "editorsFixText grants the editor a text fix");

        let stored = setup.stored("page", page.id()).expect("the page stays");
        assert_eq!(
            stored.owner_id(),
            setup.author.id,
            "the author keeps the page"
        );
        assert_eq!(stored.get("text"), Some(&Value::from("fixed")));
        assert_eq!(stored.revision(), Some(2));
    }

    /// A reference whose `contains` bound looks for `$actorId` reads the identity signing the
    /// write, not the document's owner: the editor re-pins the author's pin to a roster naming
    /// the editor and not the author, which holds, and back to the author's roster, which names
    /// the author and not the editor, which does not.
    #[tokio::test]
    async fn should_read_the_signer_not_the_owner_in_a_contains_bound_naming_the_actor() {
        let mut setup = Setup::new().await;
        let roster_of = |member: Identifier| {
            [(
                "members",
                Value::Array(vec![Value::Identifier(member.to_buffer())]),
            )]
        };
        let author_id = setup.author.id;
        let editor_id = setup.editor.id;
        let (authors_roster, result) = setup
            .create(Who::Author, "roster", &roster_of(author_id))
            .await;
        assert_successful(&result, "the author's roster");
        let (editors_roster, result) = setup
            .create(Who::Editor, "roster", &roster_of(editor_id))
            .await;
        assert_successful(&result, "the editor's roster");
        let (pin, result) = setup
            .create(
                Who::Author,
                "pin",
                &[
                    (
                        "rosterId",
                        Value::Identifier(authors_roster.id().to_buffer()),
                    ),
                    ("label", "home".into()),
                ],
            )
            .await;
        assert_successful(&result, "the author pins to a roster naming the author");

        let result = setup
            .replace(
                Who::Editor,
                "pin",
                &pin,
                &[(
                    "rosterId",
                    Value::Identifier(editors_roster.id().to_buffer()),
                )],
            )
            .await;
        assert_successful(&result, "the roster names the editor, who signs");
        let repinned = setup.stored("pin", pin.id()).expect("the pin");
        assert_eq!(repinned.owner_id(), author_id);
        assert_eq!(
            repinned.get("rosterId"),
            Some(&Value::Identifier(editors_roster.id().to_buffer()))
        );

        let result = setup
            .replace(
                Who::Editor,
                "pin",
                &repinned,
                &[(
                    "rosterId",
                    Value::Identifier(authors_roster.id().to_buffer()),
                )],
            )
            .await;
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::ReferencedDocumentPropertyMismatchError(_)),
                ..
            }] => {}
            other => {
                panic!("the author's roster does not name the editor, who signs, got {other:?}")
            }
        }
        assert_eq!(
            setup
                .stored("pin", pin.id())
                .expect("the pin")
                .get("rosterId"),
            Some(&Value::Identifier(editors_roster.id().to_buffer()))
        );
    }

    /// A lookup keyed by `$actorId` finds a document of the identity signing, and on a type with
    /// permissions another identity may sign a replace changing nothing else the key reads: the
    /// lookup is made again for that signer, who must hold the document it finds.
    #[tokio::test]
    async fn should_find_a_lookup_keyed_by_the_actor_again_for_the_signer_of_each_replace() {
        let mut setup = Setup::new().await;
        let pass_of = |holder: Identifier| {
            [
                ("holderId", Value::Identifier(holder.to_buffer())),
                ("hall", "A".into()),
            ]
        };
        let (author_id, editor_id) = (setup.author.id, setup.editor.id);
        let (_, result) = setup.create(Who::Author, "pass", &pass_of(author_id)).await;
        assert_successful(&result, "the author's pass");
        let (booking, result) = setup
            .create(
                Who::Author,
                "booking",
                &[("hall", "A".into()), ("note", "first".into())],
            )
            .await;
        assert_successful(&result, "the author books with the author's pass");

        let result = setup
            .replace(
                Who::Editor,
                "booking",
                &booking,
                &[("note", "second".into())],
            )
            .await;
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }] => {}
            other => panic!("the editor holds no pass for the hall, got {other:?}"),
        }
        assert_eq!(
            setup
                .stored("booking", booking.id())
                .expect("the booking")
                .get("note"),
            Some(&Value::from("first"))
        );

        let (_, result) = setup.create(Who::Editor, "pass", &pass_of(editor_id)).await;
        assert_successful(&result, "the editor's pass");
        let result = setup
            .replace(
                Who::Editor,
                "booking",
                &booking,
                &[("note", "second".into())],
            )
            .await;
        assert_successful(&result, "the editor holds a pass for the hall");
    }

    /// An editor changing the title, which no rule granting it covers, is refused before any
    /// read; a stranger fixing the text is refused once the role is read, and pays for it.
    #[tokio::test]
    async fn should_refuse_a_change_no_grant_covers_before_reads_and_a_non_member_after_them() {
        let mut setup = Setup::new().await;
        let page = author_page(&mut setup).await;

        let retitled = setup
            .replace(Who::Editor, "page", &page, &[("title", "Away".into())])
            .await;
        let unread_fee = assert_not_permitted(
            &retitled,
            DocumentActionRefusal::NotPermitted,
            "only authorEdits covers a title change, and it names the author",
        );

        let strangers_fix = setup
            .replace(
                Who::Stranger,
                "page",
                &page,
                &[("text", "vandalised".into())],
            )
            .await;
        let read_fee = assert_not_permitted(
            &strangers_fix,
            DocumentActionRefusal::NotPermitted,
            "the stranger holds no editor membership",
        );
        assert!(
            read_fee > unread_fee,
            "the refusal after the role lookup pays for it: {read_fee} > {unread_fee}"
        );
        assert_eq!(
            setup
                .stored("page", page.id())
                .expect("the page stays")
                .get("text"),
            Some(&Value::from("draft"))
        );
    }

    /// The author and the contract owner may delete a page; a stranger may not.
    #[tokio::test]
    async fn should_let_the_author_and_the_contract_owner_delete_a_page_and_no_one_else() {
        let mut setup = Setup::new().await;
        let page = author_page(&mut setup).await;
        let other_page = author_page(&mut setup).await;

        let result = setup.delete(Who::Stranger, "page", &page).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "the stranger neither wrote the page nor owns the contract",
        );
        assert!(setup.stored("page", page.id()).is_some());

        let result = setup.delete(Who::ContractOwner, "page", &page).await;
        assert_successful(&result, "contractOwnerDeletes");
        assert!(setup.stored("page", page.id()).is_none());

        let result = setup.delete(Who::Author, "page", &other_page).await;
        assert_successful(&result, "authorDeletes");
        assert!(setup.stored("page", other_page.id()).is_none());
    }

    /// Only the contract owner posts a notice: anyone else's create is refused before any read.
    #[tokio::test]
    async fn should_refuse_a_create_no_rule_could_permit() {
        let mut setup = Setup::new().await;
        let (_, result) = setup
            .create(Who::Stranger, "notice", &[("text", "hello".into())])
            .await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "contractOwnerPosts names the contract owner alone",
        );
        let (_, result) = setup
            .create(Who::ContractOwner, "notice", &[("text", "hello".into())])
            .await;
        assert_successful(&result, "contractOwnerPosts");
    }

    /// A `generatedFrom` property follows its params: an identity granted only a tag's sources
    /// creates one and renames another's through the standard builders, which send the
    /// `normalizedName` they generate, and the rename is written in the owner's name.
    #[tokio::test]
    async fn should_let_a_grant_of_the_source_field_write_the_property_generated_from_it() {
        let mut setup = Setup::new().await;
        let (tag, result) = setup
            .create(Who::Author, "tag", &[("name", "Gold".into())])
            .await;
        assert_successful(
            &result,
            "anyoneNames covers the name normalizedName follows",
        );
        let stored = setup.stored("tag", tag.id()).expect("the tag is stored");
        assert_eq!(stored.get("normalizedName"), Some(&Value::from("gold")));

        let result = setup
            .replace(Who::Stranger, "tag", &stored, &[("name", "Silver".into())])
            .await;
        assert_successful(&result, "a rename by an identity granted the name alone");
        let renamed = setup.stored("tag", tag.id()).expect("the tag is stored");
        assert_eq!(renamed.get("normalizedName"), Some(&Value::from("silver")));
        assert_eq!(
            renamed.owner_id(),
            setup.author.id,
            "the author still owns it"
        );
    }

    /// An identity granted only a tag's sources clears another's optional `nickname`: the
    /// standard builder leaves its `normalizedNickname` out too, and the removal of the generated
    /// property needs no grant of its own, as its source's removal is granted.
    #[tokio::test]
    async fn should_let_a_grant_of_an_optional_source_clear_the_property_generated_from_it() {
        let mut setup = Setup::new().await;
        let (tag, result) = setup
            .create(
                Who::Author,
                "tag",
                &[("name", "Gold".into()), ("nickname", "Goldie".into())],
            )
            .await;
        assert_successful(&result, "anyoneNames");
        let mut cleared = setup.stored("tag", tag.id()).expect("the tag is stored");
        assert_eq!(
            cleared.get("normalizedNickname"),
            Some(&Value::from("goldie"))
        );
        cleared.properties_mut().remove("nickname");
        cleared.increment_revision().expect("revision increments");
        let stranger = &mut setup.stranger;
        let nonce = stranger.next_nonce();
        let transition = BatchTransition::new_document_replacement_transition_from_document(
            cleared,
            setup
                .contract
                .document_type_for_name("tag")
                .expect("the type"),
            &stranger.key,
            nonce,
            0,
            None,
            &stranger.signer,
            PlatformVersion::latest(),
            Some(StateTransitionCreationOptions {
                signer_identity_id: Some(stranger.id),
                ..Default::default()
            }),
        )
        .await
        .expect("expected the replace transition");
        let result = process(&setup.platform, &setup.platform_state, &transition);
        assert_successful(&result, "a grantee clears the nickname");
        let stored = setup.stored("tag", tag.id()).expect("the tag is stored");
        assert_eq!(stored.get("nickname"), None);
        assert_eq!(stored.get("normalizedNickname"), None);
        assert_eq!(stored.get("normalizedName"), Some(&Value::from("gold")));
    }

    /// `transition` with its document's `property` set to `value`, signed again with `key`.
    async fn sending(
        mut transition: StateTransition,
        property: &str,
        value: Value,
        key: &IdentityPublicKey,
        signer: &SimpleSigner,
    ) -> StateTransition {
        {
            let StateTransition::Batch(batch) = &mut transition else {
                panic!("expected a batch transition");
            };
            let Some(BatchedTransitionMutRef::Document(document_transition)) =
                batch.first_transition_mut()
            else {
                panic!("expected a document transition");
            };
            document_transition
                .data_mut()
                .expect("the transition carries data")
                .insert(property.to_string(), value);
        }
        transition
            .sign_external(key, signer, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign the transition again");
        transition
    }

    /// The transition was refused, paid, by the generated check.
    fn assert_not_generated(result: &StateTransitionsProcessingResult, because: &str) {
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::DocumentPropertyNotGeneratedError(_)),
                ..
            }] => {}
            other => panic!("{because}: expected the generated check to refuse it, got {other:?}"),
        }
    }

    /// Leaving a generated property out of what a grant must cover does not let a writer choose
    /// its value: a create, or a grantee's rename of another's tag, sending a `normalizedName`
    /// its function does not generate is still refused, by the generated check, and the stored
    /// tag keeps the value its name generates.
    #[tokio::test]
    async fn should_refuse_a_generated_property_its_function_does_not_generate() {
        let mut setup = Setup::new().await;
        let author = &mut setup.author;
        let nonce = author.next_nonce();
        let (_, transition) = create_transition(
            &setup.contract,
            "tag",
            &[("name", "Gold".into())],
            author.id,
            &author.key,
            nonce,
            &author.signer,
            &mut setup.rng,
            PlatformVersion::latest(),
        )
        .await;
        let transition = sending(
            transition,
            "normalizedName",
            "GOLD".into(),
            &author.key,
            &author.signer,
        )
        .await;
        let result = process(&setup.platform, &setup.platform_state, &transition);
        assert_not_generated(&result, "the author's create");

        let (tag, result) = setup
            .create(Who::Author, "tag", &[("name", "Gold".into())])
            .await;
        assert_successful(&result, "anyoneNames");
        let mut renamed = setup.stored("tag", tag.id()).expect("the tag is stored");
        renamed.set("name", "Silver".into());
        renamed.increment_revision().expect("revision increments");
        let stranger = &mut setup.stranger;
        let nonce = stranger.next_nonce();
        let transition = BatchTransition::new_document_replacement_transition_from_document(
            renamed,
            setup
                .contract
                .document_type_for_name("tag")
                .expect("the type"),
            &stranger.key,
            nonce,
            0,
            None,
            &stranger.signer,
            PlatformVersion::latest(),
            Some(StateTransitionCreationOptions {
                signer_identity_id: Some(stranger.id),
                ..Default::default()
            }),
        )
        .await
        .expect("expected the replace transition");
        let transition = sending(
            transition,
            "normalizedName",
            "SILVER".into(),
            &stranger.key,
            &stranger.signer,
        )
        .await;
        let result = process(&setup.platform, &setup.platform_state, &transition);
        assert_not_generated(&result, "a grantee's rename");
        let stored = setup.stored("tag", tag.id()).expect("the tag is stored");
        assert_eq!(stored.get("name"), Some(&Value::from("Gold")));
        assert_eq!(stored.get("normalizedName"), Some(&Value::from("gold")));
    }

    /// No type with permissions declares a property under a system name, so a create or a
    /// replace sending a value under one is refused by the type's schema, whoever signs it, and
    /// the stored document keeps its values and its price.
    #[tokio::test]
    async fn should_refuse_a_write_sending_a_value_under_a_system_name() {
        let mut setup = Setup::new().await;
        let (item, result) = setup
            .create(
                Who::Author,
                "item",
                &[("name", "Lamp".into()), ("notes", "new".into())],
            )
            .await;
        assert_successful(&result, "anyoneLists");
        let result = setup.update_price(Who::Author, &item, 500).await;
        assert_successful(&result, "ownerPrices");
        let listed = setup.stored("item", item.id()).expect("the item");

        let refused_by_the_schema =
            |result: &StateTransitionsProcessingResult, because: &str| match result
                .execution_results()
                .as_slice()
            {
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                    ..
                }] => {}
                other => panic!("{because}: expected the schema to refuse it, got {other:?}"),
            };
        for name in ["$updatedAt", "$revision", "$ownerId", "$price"] {
            let author = &mut setup.author;
            let nonce = author.next_nonce();
            let (_, create) = create_transition(
                &setup.contract,
                "item",
                &[("name", "Lamp".into()), ("notes", "new".into())],
                author.id,
                &author.key,
                nonce,
                &author.signer,
                &mut setup.rng,
                PlatformVersion::latest(),
            )
            .await;
            let create = sending(create, name, 7u64.into(), &author.key, &author.signer).await;
            let result = process(&setup.platform, &setup.platform_state, &create);
            refused_by_the_schema(&result, &format!("a create sending {name}"));

            let replace = setup
                .replace_transition(Who::Editor, "item", &listed, &[("notes", "checked".into())])
                .await;
            let editor = &setup.editor;
            let replace = sending(replace, name, 7u64.into(), &editor.key, &editor.signer).await;
            let result = process(&setup.platform, &setup.platform_state, &replace);
            refused_by_the_schema(&result, &format!("a grantee's replace sending {name}"));
            assert_eq!(setup.stored("item", item.id()), Some(listed.clone()));
        }
    }

    /// An editor's annotation keeps the item listed, since the editor may not reprice it; the
    /// owner's own edit ends the listing, as the owner may.
    #[tokio::test]
    async fn should_keep_a_listing_unless_the_replacing_identity_may_reprice_the_item() {
        let mut setup = Setup::new().await;
        let (item, result) = setup
            .create(
                Who::Author,
                "item",
                &[("name", "Lamp".into()), ("notes", "new".into())],
            )
            .await;
        assert_successful(&result, "anyoneLists");
        let result = setup.update_price(Who::Author, &item, 500).await;
        assert_successful(&result, "ownerPrices");
        let listed = setup.stored("item", item.id()).expect("the item");

        let result = setup
            .replace(Who::Editor, "item", &listed, &[("notes", "checked".into())])
            .await;
        assert_successful(&result, "editorsAnnotate");
        let annotated = setup.stored("item", item.id()).expect("the item");
        assert_eq!(
            annotated.get("$price"),
            Some(&Value::U64(500)),
            "the listing stays"
        );
        assert_eq!(annotated.owner_id(), setup.author.id);

        let result = setup
            .replace(
                Who::Author,
                "item",
                &annotated,
                &[("notes", "sold soon".into())],
            )
            .await;
        assert_successful(&result, "ownerEdits");
        let edited = setup.stored("item", item.id()).expect("the item");
        assert_eq!(
            edited.get("$price"),
            None,
            "the owner's replace ends the listing"
        );
    }

    /// A type without permissions keeps owner-only writes, every replace written in its
    /// owner's name: a replace reaches the conversion naming its stored owner.
    #[tokio::test]
    async fn should_keep_a_type_without_permissions_owner_only() {
        let mut setup = Setup::new().await;
        let (plain, result) = setup
            .create(Who::Author, "plain", &[("text", "a".into())])
            .await;
        assert_successful(&result, "anyone creates a plain document");

        let result = setup
            .replace(Who::Author, "plain", &plain, &[("text", "b".into())])
            .await;
        assert_successful(&result, "the owner replaces it, written in its name");
        assert_eq!(
            setup
                .stored("plain", plain.id())
                .expect("the document")
                .get("text"),
            Some(&Value::from("b"))
        );

        // The builders refuse to sign as anyone but the owner on such a type, so the editor's
        // batch claims the document as its own, as a client building it by hand may
        let mut claimed = plain.clone();
        claimed.set_owner_id(setup.editor.id);
        let result = setup
            .replace(Who::Editor, "plain", &claimed, &[("text", "c".into())])
            .await;
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentOwnerIdMismatchError(_)),
                ..
            }] => {}
            other => panic!("expected the owner check to refuse, got {other:?}"),
        }
    }

    /// A banned editor's delete of another's page, which `editorsRemove` would grant, is
    /// refused with the ban; a banned author still deletes its own page, as `authorDeletes`
    /// grants.
    #[tokio::test]
    async fn should_hold_a_banned_identity_to_its_own_documents() {
        let mut setup = Setup::new().await;
        let page = author_page(&mut setup).await;
        let own_page = {
            let (own_page, result) = setup
                .create(
                    Who::Editor,
                    "page",
                    &[("title", "Mine".into()), ("text", "mine".into())],
                )
                .await;
            assert_successful(&result, "the editor writes a page");
            own_page
        };
        setup.ban(Who::Editor);

        let result = setup.delete(Who::Editor, "page", &page).await;
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ContractUserBannedError(_)),
                ..
            }] => {}
            other => panic!("expected the ban to refuse the delete, got {other:?}"),
        }
        assert!(
            setup.stored("page", page.id()).is_some(),
            "the author's page stays"
        );

        let result = setup.delete(Who::Editor, "page", &own_page).await;
        assert_successful(&result, "a banned identity still deletes its own page");
        assert!(setup.stored("page", own_page.id()).is_none());
    }

    /// A barred identity's delete of another's document is refused by its bar, whether or not
    /// some rule of the type could name it: only the contract owner removes an editor, and the
    /// banned stranger is told of the ban, as on a page whose editors may delete. Check tx,
    /// which does not judge the bar of a batch it does not validate against the state, still
    /// keeps the delete out of the mempool, as it does for a stranger without a bar: no rule
    /// could permit it whoever owns the enrolment.
    #[tokio::test]
    async fn should_refuse_a_barred_identitys_delete_with_the_bar_where_no_rule_names_it() {
        let mut setup = Setup::new().await;
        let author_id = setup.author.id;
        let (enrolment, result) = setup
            .create(
                Who::ContractOwner,
                "editor",
                &[("identityId", Value::Identifier(author_id.to_buffer()))],
            )
            .await;
        assert_successful(&result, "the contract owner enrols the author");
        setup.ban(Who::Stranger);

        let stranger = &mut setup.stranger;
        let nonce = stranger.next_nonce();
        let deletion = BatchTransition::new_document_deletion_transition_from_document(
            enrolment.clone(),
            setup
                .contract
                .document_type_for_name("editor")
                .expect("the type"),
            &stranger.key,
            nonce,
            0,
            None,
            &stranger.signer,
            PlatformVersion::latest(),
            Some(StateTransitionCreationOptions {
                signer_identity_id: Some(stranger.id),
                ..Default::default()
            }),
        )
        .await
        .expect("expected the delete transition");
        let raw = deletion
            .serialize_to_bytes()
            .expect("expected the transition to serialize");
        let state = setup.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &setup.platform.drive,
            state: &state,
            config: &setup.platform.config,
            core_rpc: &setup.platform.core_rpc,
        };
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let checked = setup
                .platform
                .check_tx(&raw, level, &platform_ref, PlatformVersion::latest())
                .expect("expected to check the transaction");
            let codes: Vec<u32> = checked.errors.iter().map(|error| error.code()).collect();
            assert_eq!(codes, vec![40156], "refused before any read at {level:?}");
        }

        let result = process(&setup.platform, &setup.platform_state, &deletion);
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ContractUserBannedError(_)),
                ..
            }] => {}
            other => panic!("expected the ban to refuse the delete, got {other:?}"),
        }
        assert!(
            setup.stored("editor", enrolment.id()).is_some(),
            "the enrolment stays"
        );
    }

    async fn authors_badge(setup: &mut Setup) -> Document {
        let (badge, result) = setup
            .create(Who::Author, "badge", &[("name", "Gold".into())])
            .await;
        assert_successful(&result, "anyoneMints");
        badge
    }

    /// An editor reprices the author's badge, written in the author's name, and then hands it
    /// to the stranger; the stranger, who holds no editor membership, may not reprice a badge
    /// it does not own, and is refused once the lookup is paid for.
    #[tokio::test]
    async fn should_let_an_editor_reprice_and_transfer_anothers_badge() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;

        let result = setup
            .update_price_of(Who::Editor, "badge", &badge, 700)
            .await;
        assert_successful(&result, "editorsBroker reprices");
        let listed = setup.stored("badge", badge.id()).expect("the badge");
        assert_eq!(listed.get("$price"), Some(&Value::U64(700)));
        assert_eq!(
            listed.owner_id(),
            setup.author.id,
            "a grantee's price update leaves the badge with its owner"
        );

        let result = setup
            .update_price_of(Who::Stranger, "badge", &listed, 1)
            .await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "the stranger neither owns the badge nor holds an editor membership",
        );
        assert_eq!(
            setup
                .stored("badge", badge.id())
                .expect("the badge")
                .get("$price"),
            Some(&Value::U64(700)),
            "the refused price update leaves the listing"
        );

        let result = setup.transfer(Who::Editor, &listed, Who::Stranger).await;
        assert_successful(&result, "editorsBroker transfers");
        let transferred = setup.stored("badge", badge.id()).expect("the badge");
        assert_eq!(transferred.owner_id(), setup.stranger.id);
        assert_eq!(
            transferred.get("$price"),
            None,
            "a transfer ends the listing"
        );

        let result = setup
            .update_price_of(Who::Stranger, "badge", &transferred, 5)
            .await;
        assert_successful(&result, "ownerTrades: the stranger now owns the badge");
    }

    /// The stranger may not hand the author's badge to itself: no rule names it.
    #[tokio::test]
    async fn should_refuse_a_transfer_by_an_identity_no_rule_names() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;

        let result = setup.transfer(Who::Stranger, &badge, Who::Stranger).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "the stranger neither owns the badge nor holds an editor membership",
        );
        assert_eq!(
            setup
                .stored("badge", badge.id())
                .expect("the badge")
                .owner_id(),
            setup.author.id
        );
    }

    /// Only editors buy a listed badge: the stranger's purchase at the asking price is refused
    /// once the lookup is made, the editor's goes through. An item, whose rules grant no
    /// purchase, is refused before any read.
    #[tokio::test]
    async fn should_let_only_the_buyers_the_rules_name_purchase() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let result = setup
            .update_price_of(Who::Author, "badge", &badge, 500)
            .await;
        assert_successful(&result, "ownerTrades lists the badge");
        let listed = setup.stored("badge", badge.id()).expect("the badge");

        let result = setup.purchase(Who::Stranger, "badge", &listed, 500).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "editorsBuy names the editors alone",
        );
        assert_eq!(
            setup
                .stored("badge", badge.id())
                .expect("the badge")
                .owner_id(),
            setup.author.id
        );

        let result = setup.purchase(Who::Editor, "badge", &listed, 500).await;
        assert_successful(&result, "editorsBuy");
        let bought = setup.stored("badge", badge.id()).expect("the badge");
        assert_eq!(bought.owner_id(), setup.editor.id);
        assert_eq!(bought.get("$price"), None, "a purchase ends the listing");

        let (item, result) = setup
            .create(
                Who::Author,
                "item",
                &[("name", "Lamp".into()), ("notes", "new".into())],
            )
            .await;
        assert_successful(&result, "anyoneLists");
        let result = setup.update_price(Who::Author, &item, 300).await;
        assert_successful(&result, "ownerPrices");
        let listed_item = setup.stored("item", item.id()).expect("the item");
        let result = setup.purchase(Who::Editor, "item", &listed_item, 300).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "no rule of the item grants a purchase",
        );
        assert_eq!(
            setup
                .stored("item", item.id())
                .expect("the item")
                .owner_id(),
            setup.author.id
        );
    }

    /// The author's badge or item, priced at `price` when there is one
    async fn priced(setup: &mut Setup, type_name: &str, price: Option<Credits>) -> Document {
        let properties: &[(&str, Value)] = match type_name {
            "badge" => &[("name", "Gold".into())],
            _ => &[("name", "Lamp".into()), ("notes", "new".into())],
        };
        let (document, result) = setup.create(Who::Author, type_name, properties).await;
        assert_successful(&result, "anyone creates it");
        if let Some(price) = price {
            let result = setup
                .update_price_of(Who::Author, type_name, &document, price)
                .await;
            assert_successful(&result, "its owner prices it");
        }
        setup
            .stored(type_name, document.id())
            .expect("the document")
    }

    /// A badge names the editors as buyers and no rule of an item grants a purchase. A price of 0
    /// is a listing like any other: it is free to those the rules let buy, and to no one else.
    /// Without a price, a stranger who may turn out to be an editor is told that a badge is not
    /// for sale, as the roles are read after the listing.
    #[tokio::test]
    async fn should_sell_at_zero_only_to_those_a_purchase_rule_permits() {
        const NOT_FOR_SALE: u32 = 40108;
        const NOT_PERMITTED: u32 = 40156;

        for (type_name, price, who, refusal) in [
            ("badge", Some(0), Who::Editor, None),
            ("badge", Some(0), Who::Stranger, Some(NOT_PERMITTED)),
            ("badge", None, Who::Editor, Some(NOT_FOR_SALE)),
            ("badge", None, Who::Stranger, Some(NOT_FOR_SALE)),
            ("item", Some(0), Who::Editor, Some(NOT_PERMITTED)),
            ("item", Some(0), Who::Stranger, Some(NOT_PERMITTED)),
            ("item", None, Who::Editor, Some(NOT_PERMITTED)),
        ] {
            let mut setup = Setup::new().await;
            let document = priced(&mut setup, type_name, price).await;
            let buyer = setup.member(who).id;

            let result = setup
                .purchase(who, type_name, &document, price.unwrap_or_default())
                .await;

            let case = format!("a {type_name} priced at {price:?} for {buyer}");
            let stored = setup
                .stored(type_name, document.id())
                .expect("the document");
            match (result.execution_results().as_slice(), refusal) {
                ([StateTransitionExecutionResult::SuccessfulExecution { .. }], None) => {
                    assert_eq!(stored.owner_id(), buyer, "{case}");
                    assert_eq!(stored.get("$price"), None, "{case}");
                }
                (
                    [StateTransitionExecutionResult::PaidConsensusError { error, .. }],
                    Some(refusal),
                ) => {
                    assert_eq!(error.code(), refusal, "{case}: {error}");
                    assert_eq!(stored, document, "{case}");
                }
                (other, _) => panic!("{case}: got {other:?}"),
            }
        }
    }

    /// Check tx validates no state of an unsponsored price update, so the role lookup the
    /// block's decision makes is not in its estimate: check tx reserves an allowance for the
    /// one leaf of `@editors`, which `editorsBroker` names. An editor holding the estimate but
    /// not the allowance stays out of the mempool; one holding both is admitted, and the block,
    /// which bills the lookup, charges no more than was reserved. A type without permissions
    /// reserves nothing.
    #[tokio::test]
    async fn should_reserve_the_role_reads_of_a_decision_when_admitting_a_price_update() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let allowance = PlatformVersion::latest()
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;

        let repricing = setup
            .update_price_transition(Who::Editor, "badge", &badge, 700)
            .await;
        let (errors, fees) = setup.check_tx(&repricing);
        assert_eq!(errors, Vec::<u32>::new());
        let (required, bounds) = fees.expect("expected an estimated fee");
        assert_eq!(bounds, allowance, "one allowance for the leaf of @editors");

        setup.set_balance(Who::Editor, required - bounds);
        assert_eq!(
            setup.check_tx(&repricing).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE],
            "the estimate alone does not admit the price update"
        );
        setup.set_balance(Who::Editor, required);
        assert_eq!(setup.check_tx(&repricing).0, Vec::<u32>::new());

        let result = process(&setup.platform, &setup.platform_state, &repricing);
        let charged = match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                fee_result.total_base_fee()
            }
            other => panic!("expected the editor's price update, got {other:?}"),
        };
        assert!(
            charged <= required,
            "the block charges {charged}, more than the {required} reserved"
        );

        let (plain, result) = setup
            .create(Who::Author, "plain", &[("text", "a".into())])
            .await;
        assert_successful(&result, "anyone creates a plain document");
        let mut replaced = plain.clone();
        replaced.set("text", "b".into());
        replaced.increment_revision().expect("revision increments");
        let replacing = setup
            .sign(
                Who::Author,
                move |contract, key, nonce, signer, options| async move {
                    BatchTransition::new_document_replacement_transition_from_document(
                        replaced,
                        contract.document_type_for_name("plain").expect("the type"),
                        key,
                        nonce,
                        0,
                        None,
                        signer,
                        PlatformVersion::latest(),
                        Some(options),
                    )
                    .await
                    .expect("expected the replace transition")
                },
            )
            .await;
        let (errors, fees) = setup.check_tx(&replacing);
        assert_eq!(errors, Vec::<u32>::new());
        assert_eq!(fees.expect("expected an estimated fee").1, 0);
    }

    /// Check tx refuses, unpaid, a replace no rule could permit whoever reads what: only
    /// `authorEdits` covers a title change, and the editor is not the author. It admits the
    /// stranger's text fix, which only the lookup of an editor membership decides, and reserves
    /// that lookup.
    #[tokio::test]
    async fn should_keep_out_of_the_mempool_only_what_no_rule_could_permit() {
        let mut setup = Setup::new().await;
        let page = author_page(&mut setup).await;
        let allowance = PlatformVersion::latest()
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;

        let retitling = setup
            .replace_transition(Who::Editor, "page", &page, &[("title", "Away".into())])
            .await;
        let (errors, fees) = setup.check_tx(&retitling);
        assert_eq!(errors, vec![40156], "refused before any read");
        assert_eq!(fees, None, "a refusal in check tx is not paid");

        let fixing = setup
            .replace_transition(
                Who::Stranger,
                "page",
                &page,
                &[("text", "vandalised".into())],
            )
            .await;
        let (errors, fees) = setup.check_tx(&fixing);
        assert_eq!(errors, Vec::<u32>::new(), "only the lookup decides it");
        assert_eq!(
            fees.expect("expected an estimated fee").1,
            allowance,
            "the lookup of @editors' one leaf is reserved"
        );
    }

    async fn two_memo_edits() -> (Setup, Vec<u8>) {
        let mut setup = Setup::new().await;
        let mut edits = vec![];
        for text in ["hello", "world"] {
            let (memo, result) = setup
                .create(Who::Author, "memo", &[("text", text.into())])
                .await;
            assert_successful(&result, "anyoneWrites");
            edits.push(
                setup
                    .replace_transition(Who::Stranger, "memo", &memo, &[("text", "hi".into())])
                    .await,
            );
        }
        let st = signed_pair(
            edits.remove(0),
            edits.remove(0),
            &setup.stranger.signer,
            &setup.stranger.key,
        )
        .await;
        (setup, st.serialize_to_bytes().unwrap())
    }

    #[tokio::test]
    async fn should_hold_the_signer_to_every_items_reservation_at_admission() {
        let (setup, raw) = two_memo_edits().await;
        let v = batch_version();
        let mut control = v.clone();
        control
            .fee_version
            .document_reference
            .lookup_query_credits_reserved = 0;
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let result = check(&setup.platform, &raw, &[], level, &v).unwrap();
            assert!(result.is_valid(), "{result:?}");
            let checked = result.into_data().unwrap();
            let estimate = checked.fee_result.unwrap().total_base_fee();
            let without_bounds = check(&setup.platform, &raw, &[], level, &control)
                .unwrap()
                .into_data()
                .unwrap();
            assert_eq!(
                estimate - checked.gas_wanted,
                2 * v
                    .fee_version
                    .document_reference
                    .lookup_query_credits_reserved
            );
            assert_eq!(
                checked.gas_wanted,
                without_bounds.fee_result.unwrap().total_base_fee()
            );
        }
    }

    #[tokio::test]
    async fn should_report_the_nodes_requirement_between_the_floor_and_the_reserve() {
        let (mut setup, raw) = two_memo_edits().await;
        let v = batch_version();
        let admitted = check(&setup.platform, &raw, &[], CheckTxLevel::FirstTimeCheck, &v).unwrap();
        assert!(admitted.is_valid(), "{admitted:?}");
        let fees = admitted.into_data().unwrap().fee_result.unwrap();
        let estimate = fees.total_base_fee();
        let minimum = 2 * v
            .fee_version
            .state_transition_min_fees
            .document_batch_sub_transition;
        let floor = minimum + fees.archive_fee;
        // The two action minima alone fall short of the archive-inclusive floor.
        setup.set_balance(Who::Stranger, minimum);
        let below = check(&setup.platform, &raw, &[], CheckTxLevel::FirstTimeCheck, &v).unwrap();
        assert!(matches!(
            below.errors.as_slice(),
            [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))]
                if error.required_balance == floor
        ));
        assert_eq!(below.data.unwrap().item_index, None);

        // Once the floor is covered, even a balance below the first item's
        // estimate must yield the complete amount for a single retry.
        let mut required = None;
        for amount in [floor, estimate - 1] {
            setup.set_balance(Who::Stranger, amount);
            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                let result = check(&setup.platform, &raw, &[], level, &v).unwrap();
                let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] =
                    result.errors.as_slice()
                else {
                    panic!("{result:?}")
                };
                assert!(
                    error.required_balance >= estimate,
                    "balance {amount}, first estimate {estimate}, {result:?}"
                );
                assert_eq!(
                    *required.get_or_insert(error.required_balance),
                    error.required_balance
                );
                assert_eq!(
                    result.data.unwrap().item_index,
                    Some(if amount == estimate - 1 { 1 } else { 0 })
                );
            }
        }
        setup.set_balance(Who::Stranger, required.unwrap());
        assert!(
            check(&setup.platform, &raw, &[], CheckTxLevel::FirstTimeCheck, &v)
                .unwrap()
                .is_valid()
        );
        setup.set_balance(Who::Stranger, required.unwrap() - 1);
        let result = check(&setup.platform, &raw, &[], CheckTxLevel::Recheck, &v).unwrap();
        assert!(
            matches!(result.errors.as_slice(), [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] if error.required_balance == required.unwrap())
        );
    }

    /// A replace whose rule reads a total is reserved one read of it for each pass of the
    /// decision whose rules read it: the rules granting the replace read their totals after it
    /// and those granting a price update before it. A memo's total is read by the replace's
    /// pass alone, a listed ticket's by both when its owner replaces it. The listing's pass is
    /// reserved only where it may read the total: not for a stranger, whom its one rule does
    /// not name, nor for a ticket that is not listed.
    #[tokio::test]
    async fn should_reserve_a_total_once_for_each_pass_of_the_decision_that_reads_it() {
        let mut setup = Setup::new().await;
        let (memo, result) = setup
            .create(Who::Author, "memo", &[("text", "hello".into())])
            .await;
        assert_successful(&result, "anyoneWrites");
        let allowance = PlatformVersion::latest()
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;

        let editing = setup
            .replace_transition(Who::Stranger, "memo", &memo, &[("text", "hi".into())])
            .await;
        let (errors, fees) = setup.check_tx(&editing);
        assert_eq!(errors, Vec::<u32>::new(), "only the total decides it");
        assert_eq!(
            fees.expect("expected an estimated fee").1,
            allowance,
            "one read of the total, by the replace's pass"
        );
        let result = process(&setup.platform, &setup.platform_state, &editing);
        assert_successful(&result, "anyoneEditsWhileFew");

        let (ticket, result) = setup
            .create(Who::Author, "ticket", &[("seat", "A1".into())])
            .await;
        assert_successful(&result, "anyoneIssues");
        let result = setup
            .update_price_of(Who::Author, "ticket", &ticket, 500)
            .await;
        assert_successful(&result, "ownerPricesWhileFew");
        let listed = setup.stored("ticket", ticket.id()).expect("the ticket");
        for (who, reads, why) in [
            (
                Who::Author,
                2,
                "the same total, read by the replace's pass and by the listing's",
            ),
            (Who::Stranger, 1, "no rule lets a stranger reprice"),
        ] {
            let reseating = setup
                .replace_transition(who, "ticket", &listed, &[("seat", "B2".into())])
                .await;
            let (errors, fees) = setup.check_tx(&reseating);
            assert_eq!(errors, Vec::<u32>::new(), "only the totals decide it");
            assert_eq!(
                fees.expect("expected an estimated fee").1,
                reads * allowance,
                "{why}"
            );
        }

        let (unlisted, result) = setup
            .create(Who::Author, "ticket", &[("seat", "C3".into())])
            .await;
        assert_successful(&result, "anyoneIssues");
        let reseating = setup
            .replace_transition(Who::Author, "ticket", &unlisted, &[("seat", "D4".into())])
            .await;
        let (errors, fees) = setup.check_tx(&reseating);
        assert_eq!(errors, Vec::<u32>::new(), "only the total decides it");
        assert_eq!(
            fees.expect("expected an estimated fee").1,
            allowance,
            "a ticket that is not listed has no listing to decide on"
        );
    }

    /// An editor's annotation of a listed item keeps its price, which state validation copies
    /// from the stored item and check tx, not validating the state, does not see. The block
    /// bills no more than check tx required: check tx estimates the replace as the add of the
    /// whole document, while the block updates the stored one, which holds the price already.
    #[tokio::test]
    async fn should_bill_a_grantees_replace_keeping_the_price_no_more_than_check_tx_required() {
        let mut setup = Setup::new().await;
        let (item, result) = setup
            .create(
                Who::Author,
                "item",
                &[("name", "Lamp".into()), ("notes", "new".into())],
            )
            .await;
        assert_successful(&result, "anyoneLists");
        let result = setup.update_price(Who::Author, &item, 500).await;
        assert_successful(&result, "ownerPrices");
        let listed = setup.stored("item", item.id()).expect("the item");

        let annotating = setup
            .replace_transition(Who::Editor, "item", &listed, &[("notes", "checked".into())])
            .await;
        let raw = annotating
            .serialize_to_bytes()
            .expect("expected the transition to serialize");
        let state = setup.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &setup.platform.drive,
            state: &state,
            config: &setup.platform.config,
            core_rpc: &setup.platform.core_rpc,
        };
        let checked = setup
            .platform
            .check_tx(
                &raw,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                PlatformVersion::latest(),
            )
            .expect("expected to check the transaction");
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        let required = checked
            .data
            .and_then(|checked| checked.fee_result)
            .expect("an estimated fee");

        let result = process(&setup.platform, &setup.platform_state, &annotating);
        let charged = match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                fee_result.clone()
            }
            other => panic!("expected the editor's annotation, got {other:?}"),
        };
        assert_eq!(
            setup
                .stored("item", item.id())
                .expect("the item")
                .get("$price"),
            Some(&Value::U64(500)),
            "the listing stays"
        );
        assert!(
            charged.storage_fee <= required.storage_fee,
            "the kept price's bytes: {} > {}",
            charged.storage_fee,
            required.storage_fee
        );
        assert!(
            charged.total_base_fee() <= required.total_base_fee(),
            "{} > {}",
            charged.total_base_fee(),
            required.total_base_fee()
        );
    }

    /// The editor, holding a badge named as the author's, reprices the author's: the badge stays
    /// the author's, so the unique index over `$ownerId` and `name` is checked with the author,
    /// and the editor's own badge does not collide with it.
    #[tokio::test]
    async fn should_check_a_grantees_price_update_against_the_owners_unique_entries() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let (_, result) = setup
            .create(Who::Editor, "badge", &[("name", "Gold".into())])
            .await;
        assert_successful(&result, "the editor mints a Gold badge of its own");

        let result = setup
            .update_price_of(Who::Editor, "badge", &badge, 700)
            .await;
        assert_successful(&result, "editorsBroker reprices the author's Gold badge");
        assert_eq!(
            setup
                .stored("badge", badge.id())
                .expect("the badge")
                .get("$price"),
            Some(&Value::U64(700))
        );
    }

    /// The decision on a price update bills its reads to the transition judged: the owner,
    /// whom `ownerTrades` permits before any read, adds no operation, while the editor, whom
    /// only the lookup of its membership permits, and the stranger, whom that lookup refuses,
    /// each pay for the lookup.
    #[tokio::test]
    async fn should_bill_the_role_lookup_of_a_price_update_decision() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let stored = setup.stored("badge", badge.id()).expect("the badge");
        let mut priced = stored.clone();
        priced.set("$price", Value::U64(700));
        priced.increment_revision().expect("revision increments");
        let platform_version = PlatformVersion::latest();
        let document_type = setup
            .contract
            .document_type_for_name("badge")
            .expect("the type");
        let permissions = document_type
            .permissions()
            .expect("the badge's permissions");
        let state = setup.platform.state.load();
        let platform_ref = PlatformStateRef {
            drive: &setup.platform.drive,
            state: &state,
            config: &setup.platform.config,
        };
        let decide = |actor_id: Identifier| {
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("a context");
            let decision = judge_asset_action(
                permissions,
                &setup.contract,
                document_type,
                DocumentAction::UpdatePrice,
                actor_id,
                &stored,
                &priced,
                &platform_ref,
                &BlockInfo::default(),
                &mut execution_context,
                None,
                platform_version,
            )
            .expect("the decision is made");
            (
                decision.is_valid(),
                execution_context.operations_slice().len(),
            )
        };
        assert_eq!(
            decide(setup.author.id),
            (true, 0),
            "ownerTrades reads nothing"
        );
        let (permitted, billed) = decide(setup.editor.id);
        assert!(
            permitted && billed > 0,
            "editorsBroker after a billed lookup"
        );
        let (permitted, billed) = decide(setup.stranger.id);
        assert!(!permitted && billed > 0, "refused after a billed lookup");
    }

    /// A transfer's rules read the actor, the stored owner through `$old.$ownerId` and the
    /// recipient through `$ownerId`, three identities apart: the gift's owner gives it, an
    /// editor passes another's gift on to anyone but itself, and a stranger may do neither.
    #[tokio::test]
    async fn should_judge_a_transfer_by_the_actor_the_stored_owner_and_the_recipient() {
        let mut setup = Setup::new().await;
        let (gift, result) = setup
            .create(Who::Author, "gift", &[("name", "vase".into())])
            .await;
        assert_successful(&result, "anyoneMints");
        let (other, result) = setup
            .create(Who::Author, "gift", &[("name", "lamp".into())])
            .await;
        assert_successful(&result, "anyoneMints");

        let result = setup
            .transfer_of(Who::Stranger, "gift", &gift, Who::Editor)
            .await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "the stranger is not the gift's owner, nor an editor, whatever the recipient",
        );
        let result = setup
            .transfer_of(Who::Editor, "gift", &gift, Who::Editor)
            .await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "an editor may not pass a gift on to itself",
        );
        let result = setup
            .transfer_of(Who::Editor, "gift", &gift, Who::Stranger)
            .await;
        assert_successful(&result, "editorsPassItOn");
        assert_eq!(
            setup
                .stored("gift", gift.id())
                .expect("the gift")
                .owner_id(),
            setup.stranger.id
        );

        let result = setup
            .transfer_of(Who::Author, "gift", &other, Who::Editor)
            .await;
        assert_successful(&result, "previousOwnerGives");
        assert_eq!(
            setup
                .stored("gift", other.id())
                .expect("the gift")
                .owner_id(),
            setup.editor.id
        );
    }

    /// Who may transfer a badge does not matter once the rules permit it: a transfer to an
    /// identifier that is no identity is refused, paid, whether its owner or an editor sends
    /// it, and the badge stays with its owner, who can still give it to an identity.
    #[tokio::test]
    async fn should_refuse_a_permitted_transfer_to_a_recipient_that_is_no_identity() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let stored = setup.stored("badge", badge.id());
        let no_identity = Identifier::from([7u8; 32]);

        for (who, rule) in [(Who::Author, "ownerTrades"), (Who::Editor, "editorsBroker")] {
            let transfer = setup
                .transfer_transition_to(who, "badge", &badge, no_identity)
                .await;
            let result = process(&setup.platform, &setup.platform_state, &transfer);
            let paid = assert_recipient_does_not_exist(&result, no_identity, rule);
            assert!(paid > 0, "{rule}: the sender pays for the refusal");
            assert_eq!(
                setup.stored("badge", badge.id()),
                stored,
                "{rule}: the refused transfer leaves the badge as it was"
            );
        }

        let result = setup.transfer(Who::Author, &badge, Who::Stranger).await;
        assert_successful(&result, "ownerTrades: the stranger is an identity");
    }

    /// Check tx does not look a transfer's recipient up, but holds the sender to what the block
    /// bills for it: the fee and the gas each check asks for are higher by that one read than
    /// under a version whose transfer validation does not make it. The type has no permissions,
    /// so nothing else is reserved, and a sender holding exactly what the first check asks for
    /// pays for the transfer in the block.
    #[tokio::test]
    async fn should_reserve_the_lookup_of_a_transfers_recipient_when_admitting_it() {
        let mut contract = wiki_contract();
        contract["documentSchemas"]["plain"]["transferable"] = json!(1);
        let mut setup = Setup::with_contract(contract).await;
        let (plain, result) = setup
            .create(Who::Author, "plain", &[("text", "a".into())])
            .await;
        assert_successful(&result, "anyone creates a plain document");
        let transfer = setup
            .transfer_transition(Who::Author, "plain", &plain, Who::Stranger)
            .await;
        let raw = transfer
            .serialize_to_bytes()
            .expect("expected the transition to serialize");
        let version = PlatformVersion::latest();
        let mut without_lookup = version.clone();
        without_lookup
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_transfer_transition_state_validation = 0;
        // What `RetrieveIdentityInfo::only_revision` is billed
        let lookup = version
            .fee_version
            .processing
            .fetch_identity_balance_processing_cost;
        assert!(lookup > 0);

        let state = setup.platform.state.load_full();
        let checked = |setup: &Setup, level: CheckTxLevel, version: &PlatformVersion| {
            let platform_ref = PlatformRef {
                drive: &setup.platform.drive,
                state: &state,
                config: &setup.platform.config,
                core_rpc: &setup.platform.core_rpc,
            };
            let result = setup
                .platform
                .check_tx(&raw, level, &platform_ref, version)
                .expect("expected to check the transaction");
            assert!(result.is_valid(), "{:?}", result.errors);
            let checked = result.into_data().expect("expected the check's data");
            let required = checked
                .fee_result
                .expect("expected an estimated fee")
                .total_base_fee();
            (required, checked.gas_wanted)
        };
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let (required, gas) = checked(&setup, level, version);
            let (required_without, gas_without) = checked(&setup, level, &without_lookup);
            assert_eq!(required - required_without, lookup, "{level:?}");
            assert_eq!(gas - gas_without, lookup, "{level:?}");
        }

        let (required, _) = checked(&setup, CheckTxLevel::FirstTimeCheck, version);
        setup.set_balance(Who::Author, required);
        let result = process(&setup.platform, &setup.platform_state, &transfer);
        assert_successful(&result, "the sender holds what check tx asked for");
    }

    /// Check tx reserves the fetch of another contract a role's leaf reads, without reading it:
    /// the fetch of a stored contract of the most it can take, as Drive estimates it at the epoch
    /// of the block check tx estimates in, beside one allowance for the leaf. A member's event
    /// on a club whose `@registered` role finds the member's registration in a registry contract
    /// is reserved exactly that, which holds at least the registry's own fetch, and the block
    /// charges no more than check tx required.
    #[tokio::test]
    async fn should_reserve_the_fetch_of_the_contract_a_role_reads_when_admitting_a_write() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load_full();
        let (registrar, registrar_signer, registrar_key) =
            setup_identity(&mut platform, 9701, dash_to_credits!(1.0));
        let (club_owner, _, _) = setup_identity(&mut platform, 9702, dash_to_credits!(1.0));
        let (member, member_signer, member_key) =
            setup_identity(&mut platform, 9703, dash_to_credits!(1.0));
        let mut rng = StdRng::seed_from_u64(9700);

        let mut registry = contract_json(
            json!({}),
            serde_json::Value::Null,
            json!({
                "registration": membership_type(json!({}), json!({
                    "registrarAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
                }))
            }),
        );
        registry["id"] = json!(base58(21));
        let mut registry = DataContract::from_value(
            to_value(registry).expect("the registry converts"),
            true,
            platform_version,
        )
        .expect("expected the registry to register");
        registry.set_owner_id(registrar.id());
        let mut club = contract_json(
            json!({ "registered": versioned_role(json!({
                "contractId": registry.id().to_string(Encoding::Base58),
                "documentType": "registration",
                "findBy": { "identityId": "$actorId" }
            })) }),
            serde_json::Value::Null,
            json!({
                "event": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "title": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "required": ["title"],
                    "additionalProperties": false,
                    "permissions": {
                        "registeredPost": { "roles": "@registered", "actions": ["create"], "fields": ["*"] }
                    }
                }
            }),
        );
        club["id"] = json!(base58(22));
        let mut club = DataContract::from_value(
            to_value(club).expect("the club converts"),
            true,
            platform_version,
        )
        .expect("expected the club to register");
        club.set_owner_id(club_owner.id());
        for contract in [&registry, &club] {
            platform
                .drive
                .apply_contract(
                    contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");
        }
        let (_, result) = create_document(
            &platform,
            &platform_state,
            &registry,
            "registration",
            &[("identityId", Value::Identifier(member.id().to_buffer()))],
            registrar.id(),
            &registrar_key,
            2,
            &registrar_signer,
            &mut rng,
            platform_version,
        )
        .await;
        assert_successful(&result, "the registrar registers the member");

        let (_, event) = create_transition(
            &club,
            "event",
            &[("title", "launch".into())],
            member.id(),
            &member_key,
            2,
            &member_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let checked = platform
            .check_tx(
                &event.serialize_to_bytes().expect("serialized"),
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check the transaction");
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        let checked = checked.data.expect("a check tx result");
        let required = checked
            .fee_result
            .expect("an estimated fee")
            .total_base_fee();
        let bounds = required - checked.gas_wanted;

        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        let estimated_fetch = platform
            .drive
            .estimated_contract_fetch_cost(&state.last_block_info().epoch, platform_version)
            .expect("the fetch of a largest contract is estimated")
            .processing_fee;
        assert_eq!(
            bounds,
            2 * allowance + estimated_fetch,
            "allowances for the create and the leaf plus the estimated fetch of one other contract"
        );
        let (registry_fetch, _) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                registry.id().to_buffer(),
                Some(&state.last_block_info().epoch),
                false,
                None,
                platform_version,
            )
            .expect("the registry's fetch is priced");
        let registry_fetch = registry_fetch.expect("a fee").processing_fee;
        assert!(
            registry_fetch <= estimated_fetch,
            "{registry_fetch} > {estimated_fetch}"
        );

        let result = process(&platform, &platform_state, &event);
        assert_successful(&result, "registeredPost");
        let charged = match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                fee_result.total_base_fee()
            }
            other => panic!("expected the member's event, got {other:?}"),
        };
        assert!(charged <= required, "{charged} > {required}");
    }

    /// The editor of the document `type_name` `id` as stored.
    fn stored_editor(setup: &Setup, type_name: &str, id: Identifier) -> Option<Identifier> {
        setup
            .stored(type_name, id)
            .expect("the document is stored")
            .editor_id()
    }

    /// Each revision records who wrote it when that is not the owner, and the history keeps each
    /// revision's editor: the editor's fix names the editor, the author's own edit names no one.
    #[tokio::test]
    async fn should_record_who_wrote_each_revision_when_not_its_owner() {
        let mut setup = Setup::new().await;
        let (article, result) = setup
            .create(
                Who::Author,
                "article",
                &[("title", "Home".into()), ("text", "draft".into())],
            )
            .await;
        assert_successful(&result, "anyoneWrites");
        assert_eq!(stored_editor(&setup, "article", article.id()), None);

        let result = setup
            .replace(
                Who::Editor,
                "article",
                &article,
                &[("text", "fixed".into())],
            )
            .await;
        assert_successful(&result, "editorsFixText");
        assert_eq!(
            stored_editor(&setup, "article", article.id()),
            Some(setup.editor.id),
            "the editor's fix names the editor"
        );

        let fixed = setup.stored("article", article.id()).expect("the article");
        let result = setup
            .replace(Who::Author, "article", &fixed, &[("text", "final".into())])
            .await;
        assert_successful(&result, "authorEdits");
        assert_eq!(
            stored_editor(&setup, "article", article.id()),
            None,
            "the author's edit names no one"
        );

        let document_type = setup
            .contract
            .document_type_for_name("article")
            .expect("the type");
        let history = setup
            .platform
            .drive
            .fetch_document_history(
                &DocumentHistoryDriveQuery {
                    contract_id: setup.contract.id().to_buffer(),
                    document_type_name: "article".to_string(),
                    document_id: article.id().to_buffer(),
                    filter: DocumentHistoryFilter::StartAtTime(0),
                    limit: Some(10),
                },
                document_type,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to read the history");
        let editors: Vec<(Option<u64>, Option<Identifier>)> = history
            .entries
            .iter()
            .map(|entry| (entry.document.revision(), entry.document.editor_id()))
            .collect();
        assert_eq!(
            editors,
            vec![
                (Some(1), None),
                (Some(2), Some(setup.editor.id)),
                (Some(3), None)
            ],
            "each kept revision keeps its editor"
        );
    }

    /// A price update or a transfer by an identity other than the owner names it as the editor,
    /// the owner's names no one, and a purchase names no one: its buyer becomes the owner.
    #[tokio::test]
    async fn should_set_and_clear_the_editor_on_price_updates_transfers_and_purchases() {
        let mut setup = Setup::new().await;
        let badge = authors_badge(&mut setup).await;
        let id = badge.id();

        let result = setup
            .update_price_of(Who::Editor, "badge", &badge, 700)
            .await;
        assert_successful(&result, "editorsBroker reprices");
        assert_eq!(stored_editor(&setup, "badge", id), Some(setup.editor.id));
        let listed = setup.stored("badge", id).expect("the badge");
        let result = setup
            .update_price_of(Who::Author, "badge", &listed, 600)
            .await;
        assert_successful(&result, "ownerTrades reprices");
        assert_eq!(stored_editor(&setup, "badge", id), None);

        let listed = setup.stored("badge", id).expect("the badge");
        let result = setup
            .update_price_of(Who::Editor, "badge", &listed, 500)
            .await;
        assert_successful(&result, "editorsBroker reprices again");
        let repriced = setup.stored("badge", id).expect("the badge");
        let result = setup.transfer(Who::Author, &repriced, Who::Stranger).await;
        assert_successful(&result, "ownerTrades transfers");
        assert_eq!(
            stored_editor(&setup, "badge", id),
            None,
            "the owner's transfer clears the editor's"
        );

        let given = setup.stored("badge", id).expect("the badge");
        let result = setup.transfer(Who::Editor, &given, Who::Author).await;
        assert_successful(&result, "editorsBroker transfers");
        assert_eq!(
            stored_editor(&setup, "badge", id),
            Some(setup.editor.id),
            "a grantee's transfer names it"
        );

        let returned = setup.stored("badge", id).expect("the badge");
        let result = setup
            .update_price_of(Who::Editor, "badge", &returned, 400)
            .await;
        assert_successful(&result, "editorsBroker lists it");
        let listed = setup.stored("badge", id).expect("the badge");
        assert_eq!(listed.editor_id(), Some(setup.editor.id));
        let result = setup.purchase(Who::Editor, "badge", &listed, 400).await;
        assert_successful(&result, "editorsBuy");
        let bought = setup.stored("badge", id).expect("the badge");
        assert_eq!(bought.owner_id(), setup.editor.id);
        assert_eq!(bought.editor_id(), None, "a purchase names no editor");
    }

    /// A role leaf checking the actor against a list (`inList`) bills the list's collection as a
    /// `listElement` reference does: `where_list_credits_per_element` for each element, before
    /// the actor is looked up, whether it is listed or not, and once for a decision's reads
    /// however many times its leaves check against the list.
    #[tokio::test]
    async fn should_bill_the_collection_of_the_list_a_role_leaf_reads_once() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load_full();
        let (keeper, keeper_signer, keeper_key) =
            setup_identity(&mut platform, 9801, dash_to_credits!(1.0));
        let (member, _, _) = setup_identity(&mut platform, 9802, dash_to_credits!(1.0));
        let (stranger, _, _) = setup_identity(&mut platform, 9803, dash_to_credits!(1.0));
        let mut rng = StdRng::seed_from_u64(9800);

        let club = contract_json(
            json!({ "rosterMember": versioned_role(json!({
                "documentType": "roster",
                "findBy": { "$id": "rosterId" },
                "inList": "members"
            })) }),
            serde_json::Value::Null,
            json!({
                "roster": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "members": { "type": "array", "maxItems": 4, "items": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier"
                        }, "position": 0 }
                    },
                    "required": ["members"],
                    "additionalProperties": false,
                    "permissions": {
                        "keeperLists": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
                    }
                },
                "pin": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "immutable": ["rosterId"],
                    "properties": {
                        "rosterId": { "type": "identifier", "position": 0 },
                        "label": { "type": "string", "maxLength": 63, "position": 1 }
                    },
                    "required": ["rosterId", "label"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "rosterMembersRelabel": { "roles": "@rosterMember", "actions": ["replace"], "fields": ["label"] }
                    }
                }
            }),
        );
        let mut club = DataContract::from_value(
            to_value(club).expect("the club converts"),
            true,
            platform_version,
        )
        .expect("expected the club to register");
        club.set_owner_id(keeper.id());
        platform
            .drive
            .apply_contract(
                &club,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the club");
        // Three elements, one repeated: the collection reads all three
        let listed = [keeper.id(), member.id(), member.id()];
        let (roster, result) = create_document(
            &platform,
            &platform_state,
            &club,
            "roster",
            &[(
                "members",
                Value::Array(
                    listed
                        .iter()
                        .map(|id| Value::Identifier(id.to_buffer()))
                        .collect(),
                ),
            )],
            keeper.id(),
            &keeper_key,
            2,
            &keeper_signer,
            &mut rng,
            platform_version,
        )
        .await;
        assert_successful(&result, "the keeper lists three members");

        let pin = club.document_type_for_name("pin").expect("the pin type");
        let Some(RoleTarget::Lookup(leaf)) = pin
            .permissions()
            .and_then(|permissions| permissions.roles.get("rosterMember"))
        else {
            panic!("expected the rosterMember leaf");
        };
        let acted_on = BTreeMap::from([
            (
                "rosterId".to_string(),
                Value::Identifier(roster.id().to_buffer()),
            ),
            ("label".to_string(), Value::from("hello")),
        ]);
        let state = platform.state.load();
        let platform_ref = PlatformStateRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
        };
        let per_element = platform_version
            .fee_version
            .document_reference
            .where_list_credits_per_element;
        let collection = ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(listed.len() as u64 * per_element),
        );
        // `checks` actors checked in turn against one decision's reads: whether each holds the
        // leaf, and the operations billed
        let decide = |actors: &[Identifier]| {
            let mut reads = RoleLeafReads::default();
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let held: Vec<bool> = actors
                .iter()
                .map(|actor| {
                    role_leaf_holds(
                        &club,
                        pin,
                        &acted_on,
                        keeper.id(),
                        *actor,
                        &DocumentSystemValues::default(),
                        leaf,
                        actor.to_buffer(),
                        "rosterMember",
                        &mut reads,
                        &platform_ref,
                        &BlockInfo::default(),
                        None,
                        &mut execution_context,
                        platform_version,
                    )
                    .expect("expected the leaf to resolve")
                })
                .collect();
            (held, execution_context.operations_slice().to_vec())
        };

        let (held, billed) = decide(&[member.id()]);
        assert_eq!(held, vec![true]);
        let collections = |billed: &[ValidationOperation]| {
            billed
                .iter()
                .filter(|operation| **operation == collection)
                .count()
        };
        assert_eq!(
            collections(&billed),
            1,
            "the member's check collects the list"
        );

        let (held, refused) = decide(&[stranger.id()]);
        assert_eq!(held, vec![false]);
        assert_eq!(refused, billed, "an actor not listed pays the same");

        let (held, twice) = decide(&[member.id(), stranger.id()]);
        assert_eq!(held, vec![true, false]);
        assert_eq!(
            collections(&twice),
            1,
            "a second check against the same list is a set lookup"
        );
    }

    /// How long a `guestPass` lasts.
    const GUEST_PASS_TTL_MS: u64 = 3_600_000;

    /// The wiki with a `guests` role held by a `guestPass` that expires an hour after it is
    /// issued, a `board` whose text guests fix, a `guestNote` naming a pass by a reference of its
    /// own, and a `passBoard` whose owner edits its text only while holding the pass it names by
    /// id: a pass that expires may leave the role, so the role is open and its rule carries the
    /// owner check.
    fn wiki_with_guest_passes() -> serde_json::Value {
        let mut contract = wiki_contract();
        contract["config"]["roles"]["guests"] = versioned_role(find_by_identity("guestPass"));
        contract["config"]["roles"]["passHolder"] = versioned_role(json!({
            "documentType": "guestPass",
            "findBy": { "$id": "passId" },
            "where": { "identityId": "$actorId" }
        }));
        let mut guest_pass = membership_type(
            json!({}),
            json!({
                "ownerIssues": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
            }),
        );
        guest_pass["ttl"] = json!(GUEST_PASS_TTL_MS / 1_000);
        guest_pass["required"] = json!(["identityId", "$createdAt"]);
        let schemas = &mut contract["documentSchemas"];
        schemas["guestPass"] = guest_pass;
        schemas["board"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "text": { "type": "string", "maxLength": 64, "position": 0 }
            },
            "required": ["text"],
            "additionalProperties": false,
            "permissions": {
                "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "guestsFixText": { "roles": "@guests", "actions": ["replace"], "fields": ["text"] }
            }
        });
        schemas["passBoard"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "immutable": ["passId"],
            "properties": {
                "passId": { "type": "identifier", "position": 0 },
                "text": { "type": "string", "maxLength": 64, "position": 1 }
            },
            "required": ["passId", "text"],
            "additionalProperties": false,
            "permissions": {
                "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "passHolderEditsOwn": {
                    "roles": "@passHolder",
                    "actions": ["replace"],
                    "fields": ["text"],
                    "when": { "equal": ["$actorId", "$old.$ownerId"] }
                }
            }
        });
        schemas["guestNote"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "passId": {
                    "type": "identifier",
                    "position": 0,
                    "refersTo": { "type": "deletableDocument", "documentType": "guestPass" }
                }
            },
            "required": ["passId"],
            "additionalProperties": false
        });
        contract
    }

    /// The wiki with guest passes, a `guestPass` the contract owner issued the stranger in the
    /// block at time 0, and the author's `board`.
    async fn guest_pass_setup() -> (Setup, Document, Document) {
        let mut setup = Setup::with_contract(wiki_with_guest_passes()).await;
        let guest_id = setup.stranger.id;
        let (pass, result) = setup
            .create(
                Who::ContractOwner,
                "guestPass",
                &[("identityId", Value::Identifier(guest_id.to_buffer()))],
            )
            .await;
        assert_successful(
            &result,
            "the contract owner issues the stranger a guest pass",
        );
        let (board, result) = setup
            .create(Who::Author, "board", &[("text", "draft".into())])
            .await;
        assert_successful(&result, "anyone writes a board");
        (setup, pass, board)
    }

    fn block_at(time_ms: u64) -> BlockInfo {
        BlockInfo {
            time_ms,
            ..Default::default()
        }
    }

    /// A guest fixes the text of the author's board in the block at `time_ms`.
    async fn guest_fixes_the_board(
        setup: &mut Setup,
        board: &Document,
        time_ms: u64,
    ) -> StateTransitionsProcessingResult {
        let transition = setup
            .replace_transition(Who::Stranger, "board", board, &[("text", "fixed".into())])
            .await;
        process_and_commit_at(
            &setup.platform,
            &setup.platform_state,
            &transition,
            &block_at(time_ms),
            PlatformVersion::latest(),
        )
    }

    /// A membership past its `ttl` no longer holds the role, as an expired document is already
    /// refused for writes and skipped by `chooseFirst`: in the block whose time reaches the
    /// guest pass's expiry, which the block-end cleanup has not removed yet, the guest's fix is
    /// refused once the role is read.
    #[tokio::test]
    async fn should_not_hold_a_role_by_a_membership_past_its_ttl_before_the_cleanup_removes_it() {
        let (mut setup, pass, board) = guest_pass_setup().await;

        let result = guest_fixes_the_board(&mut setup, &board, GUEST_PASS_TTL_MS).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::NotPermitted,
            "the guest's pass has expired, so the guest holds no guests role",
        );
        assert!(
            setup.stored("guestPass", pass.id()).is_some(),
            "the expired pass is still in state: no block-end cleanup has run"
        );
        assert_eq!(
            setup
                .stored("board", board.id())
                .expect("the board stays")
                .get("text"),
            Some(&Value::from("draft"))
        );
    }

    /// The same guest, one millisecond before the pass expires, holds the role and fixes the
    /// author's board.
    #[tokio::test]
    async fn should_hold_a_role_by_a_membership_until_its_ttl_passes() {
        let (mut setup, _, board) = guest_pass_setup().await;

        let result = guest_fixes_the_board(&mut setup, &board, GUEST_PASS_TTL_MS - 1).await;
        assert_successful(&result, "the guest's pass has not expired yet");
        assert_eq!(
            setup
                .stored("board", board.id())
                .expect("the board stays")
                .get("text"),
            Some(&Value::from("fixed"))
        );
    }

    /// A role leaf finding its document by id expires with it: the guest's `passBoard` names its
    /// pass, and the guest edits the board one millisecond before the pass expires and is
    /// refused from the block whose time reaches the expiry, the pass still in state.
    #[tokio::test]
    async fn should_not_hold_a_by_id_role_leaf_by_a_document_past_its_ttl() {
        for (time_ms, held) in [(GUEST_PASS_TTL_MS - 1, true), (GUEST_PASS_TTL_MS, false)] {
            let (mut setup, pass, _) = guest_pass_setup().await;
            let (pass_board, result) = setup
                .create(
                    Who::Stranger,
                    "passBoard",
                    &[
                        ("passId", Value::Identifier(pass.id().to_buffer())),
                        ("text", "draft".into()),
                    ],
                )
                .await;
            assert_successful(&result, "anyone writes a pass board");
            let transition = setup
                .replace_transition(
                    Who::Stranger,
                    "passBoard",
                    &pass_board,
                    &[("text", "fixed".into())],
                )
                .await;
            let result = process_and_commit_at(
                &setup.platform,
                &setup.platform_state,
                &transition,
                &block_at(time_ms),
                PlatformVersion::latest(),
            );
            if held {
                assert_successful(&result, "the guest still holds the pass its board names");
            } else {
                assert_not_permitted(
                    &result,
                    DocumentActionRefusal::NotPermitted,
                    "the pass the board names has expired",
                );
                assert!(
                    setup.stored("guestPass", pass.id()).is_some(),
                    "the expired pass is still in state: no block-end cleanup has run"
                );
            }
        }
    }

    /// A write's ordinary reference is an existence check, whatever the referenced document's `ttl`:
    /// a note naming the guest pass after it expired, and before the cleanup removed it, is
    /// written as before.
    #[tokio::test]
    async fn should_still_find_an_expired_document_not_yet_removed_for_a_writes_own_reference() {
        let (mut setup, pass, _) = guest_pass_setup().await;

        let author = &mut setup.author;
        let nonce = author.next_nonce();
        let (_, note) = create_transition(
            &setup.contract,
            "guestNote",
            &[("passId", Value::Identifier(pass.id().to_buffer()))],
            author.id,
            &author.key,
            nonce,
            &author.signer,
            &mut setup.rng,
            PlatformVersion::latest(),
        )
        .await;
        let result = process_and_commit_at(
            &setup.platform,
            &setup.platform_state,
            &note,
            &block_at(GUEST_PASS_TTL_MS),
            PlatformVersion::latest(),
        );
        assert_successful(
            &result,
            "the expired pass is still in state, which is all the note's reference asks",
        );
    }

    /// The bar the contract's moderation set on the identity a result was refused for.
    fn assert_banned(result: &StateTransitionsProcessingResult, because: &str) {
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ContractUserBannedError(_)),
                ..
            }] => {}
            other => panic!("{because}: expected the ban to refuse it, got {other:?}"),
        }
    }

    /// The wiki with a `post` its author can not delete, only retract by setting `deleted`,
    /// which an editor may also do to anyone's post.
    fn wiki_with_retractable_posts() -> serde_json::Value {
        let mut contract = wiki_contract();
        contract["documentSchemas"]["post"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": false,
            "properties": {
                "text": { "type": "string", "maxLength": 64, "position": 0 },
                "deleted": { "type": "boolean", "position": 1 }
            },
            "additionalProperties": false,
            "retractedWhen": { "present": "deleted" },
            "permissions": {
                "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                "editorsRetract": { "roles": "@editors", "actions": ["replace"], "fields": ["deleted"] }
            }
        });
        contract
    }

    /// A bar lets a retraction through only on the barred identity's own document: an editor
    /// retracts the author's post, and once banned is refused with the ban retracting another;
    /// the banned author may still retract its own post, but not otherwise edit it.
    #[tokio::test]
    async fn should_let_a_barred_identity_retract_only_its_own_document() {
        let mut setup = Setup::with_contract(wiki_with_retractable_posts()).await;
        let (first, result) = setup
            .create(Who::Author, "post", &[("text", "first".into())])
            .await;
        assert_successful(&result, "the author writes a post");
        let (second, result) = setup
            .create(Who::Author, "post", &[("text", "second".into())])
            .await;
        assert_successful(&result, "the author writes another post");

        let result = setup
            .replace(Who::Editor, "post", &first, &[("deleted", true.into())])
            .await;
        assert_successful(&result, "editorsRetract grants the editor a retraction");

        setup.ban(Who::Editor);
        let result = setup
            .replace(Who::Editor, "post", &second, &[("deleted", true.into())])
            .await;
        assert_banned(
            &result,
            "a banned editor retracts no post it does not own, whatever its rules grant",
        );

        setup.ban(Who::Author);
        let result = setup
            .replace(Who::Author, "post", &second, &[("text", "edited".into())])
            .await;
        assert_banned(&result, "a banned author's replace that retracts nothing");
        let result = setup
            .replace(Who::Author, "post", &second, &[("deleted", true.into())])
            .await;
        assert_successful(&result, "a banned author still retracts its own post");
        assert_eq!(
            setup
                .stored("post", second.id())
                .expect("the post stays")
                .get("deleted"),
            Some(&Value::Bool(true))
        );
    }

    /// The wiki with a `thread` its author closes whenever it likes, and the contract owner
    /// only while no `reply` points at it: its delete rule reads `$actorId` and a total.
    fn wiki_with_threads() -> serde_json::Value {
        let mut contract = wiki_contract();
        let schemas = &mut contract["documentSchemas"];
        schemas["thread"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "title": { "type": "string", "maxLength": 64, "position": 0 }
            },
            "required": ["title"],
            "additionalProperties": false,
            "deleteConstraints": {
                "quietUnlessTheAuthor": { "anyOf": [
                    { "equal": ["$actorId", "$ownerId"] },
                    { "equal": [{ "countOf": ["reply", { "threadId": "$id" }] }, 0] }
                ] }
            },
            "permissions": {
                "anyoneOpens": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "authorCloses": { "roles": "$owner", "actions": ["delete"] },
                "contractOwnerCloses": { "roles": "$contractOwner", "actions": ["delete"] }
            }
        });
        schemas["reply"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "threadId": {
                    "type": "identifier",
                    "position": 0,
                    "refersTo": { "type": "deletableDocument", "documentType": "thread" }
                }
            },
            "required": ["threadId"],
            "indices": [
                { "name": "byThread", "properties": [{ "threadId": "asc" }], "countable": "countable" }
            ],
            "additionalProperties": false
        });
        contract
    }

    /// The delete was refused, paid, by the delete rule `rule`.
    fn assert_delete_constraint_broken(
        result: &StateTransitionsProcessingResult,
        rule: &str,
        because: &str,
    ) {
        match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::DocumentDeleteConstraintViolatedError(error)),
                ..
            }] => assert_eq!(error.constraint(), rule, "{because}"),
            other => panic!("{because}: expected a paid 40147 refusal, got {other:?}"),
        }
    }

    /// A type's delete rules bind every delete its permissions allow, not only the owner's, and
    /// read `$actorId` as the identity deleting: the contract owner may close the author's
    /// thread only once its reply is gone, while the author closes its own with a reply.
    #[tokio::test]
    async fn should_hold_a_deleter_other_than_the_owner_to_the_delete_rules() {
        let mut setup = Setup::with_contract(wiki_with_threads()).await;
        let (thread, result) = setup
            .create(Who::Author, "thread", &[("title", "Hello".into())])
            .await;
        assert_successful(&result, "the author opens a thread");
        let (other_thread, result) = setup
            .create(Who::Author, "thread", &[("title", "Again".into())])
            .await;
        assert_successful(&result, "the author opens another thread");
        let mut replies = Vec::new();
        for replied in [&thread, &other_thread] {
            let (reply, result) = setup
                .create(
                    Who::Stranger,
                    "reply",
                    &[("threadId", Value::Identifier(replied.id().to_buffer()))],
                )
                .await;
            assert_successful(&result, "the stranger replies");
            replies.push(reply);
        }

        let result = setup.delete(Who::ContractOwner, "thread", &thread).await;
        assert_delete_constraint_broken(
            &result,
            "quietUnlessTheAuthor",
            "the contract owner is not the author, and the thread has a reply",
        );
        assert!(setup.stored("thread", thread.id()).is_some());

        let result = setup.delete(Who::Stranger, "reply", &replies[0]).await;
        assert_successful(&result, "the stranger deletes its reply");
        let result = setup.delete(Who::ContractOwner, "thread", &thread).await;
        assert_successful(&result, "the thread has no reply left");
        assert!(setup.stored("thread", thread.id()).is_none());

        let result = setup.delete(Who::Author, "thread", &other_thread).await;
        assert_successful(&result, "the author closes its own thread, reply or not");
    }

    /// The shared roles of the resolver test: a `member` and an `admin` membership the contract
    /// owner keeps, `staff`, either of them, and `board`, an admin who is also a member.
    fn staffed_contract() -> serde_json::Value {
        let issued = json!({
            "ownerIssues": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
        });
        contract_json(
            json!({
                "staff": versioned_role(json!({
                    "anyOf": [find_by_identity("member"), find_by_identity("admin")]
                })),
                "board": versioned_role(json!({
                    "allOf": [find_by_identity("admin"), find_by_identity("member")]
                }))
            }),
            serde_json::Value::Null,
            json!({
                "member": membership_type(json!({}), issued.clone()),
                "admin": membership_type(json!({}), issued),
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "properties": {
                        "text": { "type": "string", "maxLength": 64, "position": 0 }
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                        "staffEdits": { "roles": "@staff", "actions": ["replace"], "fields": ["text"] },
                        "boardDeletes": { "roles": "@board", "actions": ["delete"] }
                    }
                }
            }),
        )
    }

    /// A role expression is walked in declared order and stops as soon as it is decided, each
    /// leaf billed as it is reached and once per decision: `staff` (`anyOf[member, admin]`)
    /// holds a member after one lookup and an admin after two; `board`
    /// (`allOf[admin, member]`) refuses a member after its first lookup and holds a director, who
    /// is both, after two; and judged after `staff` in the same decision, it reads nothing again.
    #[tokio::test]
    async fn should_walk_a_role_expression_in_order_and_read_each_leaf_once() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load_full();
        let (keeper, keeper_signer, keeper_key) =
            setup_identity(&mut platform, 9901, dash_to_credits!(1.0));
        let (member, _, _) = setup_identity(&mut platform, 9902, dash_to_credits!(1.0));
        let (admin, _, _) = setup_identity(&mut platform, 9903, dash_to_credits!(1.0));
        let (director, _, _) = setup_identity(&mut platform, 9904, dash_to_credits!(1.0));
        let mut rng = StdRng::seed_from_u64(9900);

        let mut contract = DataContract::from_value(
            to_value(staffed_contract()).expect("the contract converts"),
            true,
            platform_version,
        )
        .expect("expected the contract to register");
        contract.set_owner_id(keeper.id());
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
        // The director holds both memberships
        for (nonce, (membership, holder)) in [
            ("member", member.id()),
            ("admin", admin.id()),
            ("member", director.id()),
            ("admin", director.id()),
        ]
        .into_iter()
        .enumerate()
        {
            let (_, result) = create_document(
                &platform,
                &platform_state,
                &contract,
                membership,
                &[("identityId", Value::Identifier(holder.to_buffer()))],
                keeper.id(),
                &keeper_key,
                nonce as u64 + 2,
                &keeper_signer,
                &mut rng,
                platform_version,
            )
            .await;
            assert_successful(&result, "the contract owner issues the membership");
        }

        let note = contract
            .document_type_for_name("note")
            .expect("the note type");
        let role = |name: &str| -> RoleTarget {
            note.permissions()
                .and_then(|permissions| permissions.roles.get(name))
                .cloned()
                .unwrap_or_else(|| panic!("expected the {name} role"))
        };
        let (staff, board) = (role("staff"), role("board"));
        let RoleTarget::AnyOf(staff_operands) = &staff else {
            panic!("expected staff to be an anyOf");
        };
        let [RoleTarget::Lookup(member_leaf), RoleTarget::Lookup(admin_leaf)] =
            staff_operands.operands()
        else {
            panic!("expected staff's two lookups");
        };
        let acted_on = BTreeMap::from([("text".to_string(), Value::from("hello"))]);
        let system = DocumentSystemValues::default();
        let state = platform.state.load();
        let platform_ref = PlatformStateRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
        };
        let block_info = BlockInfo::default();
        let new_context = || {
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("expected an execution context")
        };
        // What resolving one leaf alone for `actor` bills
        let leaf_alone = |leaf, actor: Identifier| {
            let mut execution_context = new_context();
            role_leaf_holds(
                &contract,
                note,
                &acted_on,
                keeper.id(),
                actor,
                &system,
                leaf,
                actor.to_buffer(),
                "staff",
                &mut RoleLeafReads::default(),
                &platform_ref,
                &block_info,
                None,
                &mut execution_context,
                platform_version,
            )
            .expect("expected the leaf to resolve");
            let billed = execution_context.operations_slice().to_vec();
            // Each lookup is billed, found or not: the comparisons below would hold vacuously
            // if no lookup were
            let paid = billed
                .iter()
                .filter(|operation| {
                    let mut fee = FeeResult::default();
                    ValidationOperation::add_many_to_fee_result(
                        std::slice::from_ref(*operation),
                        &mut fee,
                        platform_version,
                    )
                    .expect("expected a processing cost");
                    fee.processing_fee > 0
                })
                .count();
            assert_eq!(paid, 1, "one paid lookup for the leaf, held or not");
            billed
        };
        // Whether `actor` holds each of `roles` in turn, all in one decision, and what the
        // decision bills
        let decide = |roles: &[(&str, &RoleTarget)], actor: Identifier| {
            let mut execution_context = new_context();
            let mut resolver = DocumentPermissionResolver::new(
                &platform_ref,
                &block_info,
                &contract,
                note,
                &system,
                ActedOnVersions {
                    written: None,
                    stored: None,
                },
                &mut execution_context,
                None,
                platform_version,
            );
            let held: Vec<bool> = roles
                .iter()
                .map(|(name, role)| {
                    resolver
                        .holds_role(name, role, &acted_on, actor, keeper.id())
                        .expect("expected the role to resolve")
                })
                .collect();
            drop(resolver);
            (held, execution_context.operations_slice().to_vec())
        };

        let (held, billed) = decide(&[("staff", &staff)], member.id());
        assert_eq!(held, vec![true], "a member is staff");
        assert_eq!(
            billed,
            leaf_alone(member_leaf, member.id()),
            "the member leaf decides the anyOf: the admin leaf is not read"
        );

        let (held, admin_billed) = decide(&[("staff", &staff)], admin.id());
        assert_eq!(held, vec![true], "an admin is staff");
        assert_eq!(
            admin_billed,
            [
                leaf_alone(member_leaf, admin.id()),
                leaf_alone(admin_leaf, admin.id())
            ]
            .concat(),
            "the admin is no member: both leaves are read, in declared order"
        );

        let (held, billed) = decide(&[("board", &board)], member.id());
        assert_eq!(
            held,
            vec![false],
            "a member who is no admin is not on the board"
        );
        assert_eq!(
            billed,
            leaf_alone(admin_leaf, member.id()),
            "the admin leaf decides the allOf: the member leaf is not read"
        );

        let (held, billed) = decide(&[("board", &board)], director.id());
        assert_eq!(
            held,
            vec![true],
            "an admin who is also a member is on the board"
        );
        assert_eq!(
            billed,
            [
                leaf_alone(admin_leaf, director.id()),
                leaf_alone(member_leaf, director.id())
            ]
            .concat(),
            "both leaves of the allOf are read, in declared order"
        );

        let (held, billed) = decide(&[("staff", &staff), ("board", &board)], admin.id());
        assert_eq!(held, vec![true, false], "the admin is staff, and no member");
        assert_eq!(
            billed, admin_billed,
            "board's leaves were read for staff in the same decision: nothing is read again"
        );
    }

    /// The wiki with an `heirloom` only its owner hands on.
    fn wiki_with_heirlooms() -> serde_json::Value {
        let mut contract = wiki_contract();
        contract["documentSchemas"]["heirloom"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "transferable": 1,
            "properties": {
                "name": { "type": "string", "maxLength": 63, "position": 0 }
            },
            "required": ["name"],
            "additionalProperties": false,
            "permissions": {
                "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "ownerGives": { "roles": "$owner", "actions": ["transfer"] }
            }
        });
        contract
    }

    /// Check tx refuses, before permission lookups, a transfer, a price update or a purchase no
    /// rule could permit: only the owner hands on an heirloom (`ownerGives`) and reprices an item
    /// (`ownerPrices`), and no rule grants a purchase of an item.
    #[tokio::test]
    async fn should_keep_out_of_the_mempool_an_asset_action_no_rule_could_permit() {
        let mut setup = Setup::with_contract(wiki_with_heirlooms()).await;
        let (heirloom, result) = setup
            .create(Who::Author, "heirloom", &[("name", "Ring".into())])
            .await;
        assert_successful(&result, "anyone mints an heirloom");
        let giving = setup
            .transfer_transition(Who::Stranger, "heirloom", &heirloom, Who::Editor)
            .await;
        let (errors, fees) = setup.check_tx(&giving);
        assert_eq!(
            errors,
            vec![40156],
            "only the owner hands it on: refused before permission lookups"
        );
        assert_eq!(fees, None, "a refusal in check tx is not paid");

        let (item, result) = setup
            .create(
                Who::Author,
                "item",
                &[("name", "Lamp".into()), ("notes", "a".into())],
            )
            .await;
        assert_successful(&result, "anyone lists an item");
        let result = setup.update_price(Who::Author, &item, 500).await;
        assert_successful(&result, "ownerPrices lets the author list the item");
        let listed = setup.stored("item", item.id()).expect("the item");

        let repricing = setup
            .update_price_transition(Who::Stranger, "item", &listed, 1)
            .await;
        let (errors, fees) = setup.check_tx(&repricing);
        assert_eq!(
            errors,
            vec![40156],
            "only the owner reprices: refused before permission lookups"
        );
        assert_eq!(fees, None, "a refusal in check tx is not paid");

        let buying = setup
            .purchase_transition(Who::Editor, "item", &listed, 500)
            .await;
        let (errors, fees) = setup.check_tx(&buying);
        assert_eq!(
            errors,
            vec![40156],
            "no rule grants a purchase: refused before permission lookups"
        );
        assert_eq!(fees, None, "a refusal in check tx is not paid");
    }

    /// The wiki with a `vault` whose rules for each asset action read a different number of
    /// role leaves and totals, a `ledger` whose erase rule reads more, and a `plainLedger`
    /// without permissions, the ledger's twin.
    fn wiki_with_vaults() -> serde_json::Value {
        let mut contract = wiki_contract();
        // A condition reading one total of each of `types`
        let while_few = |types: &[&str]| {
            let mut conditions: Vec<serde_json::Value> = types
                .iter()
                .map(|counted| json!({ "lessThan": [{ "countOf": [counted] }, 100] }))
                .collect();
            if conditions.len() == 1 {
                conditions.remove(0)
            } else {
                json!({ "allOf": conditions })
            }
        };
        let schemas = &mut contract["documentSchemas"];
        schemas["vault"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "documentsCountable": true,
            "transferable": 1,
            "tradeMode": 1,
            "properties": {
                "name": { "type": "string", "maxLength": 63, "position": 0 }
            },
            "required": ["name"],
            "additionalProperties": false,
            "permissions": {
                "anyoneMints": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "ownerPrices": { "roles": "$owner", "actions": ["update_price"] },
                "editorsMove": { "roles": "@editors", "actions": ["transfer"] },
                "editorsBuyWhileFew": {
                    "roles": "@editors",
                    "actions": ["purchase"],
                    "when": while_few(&["vault"])
                },
                "editorsClearWhileFew": {
                    "roles": "@editors",
                    "actions": ["delete"],
                    "when": while_few(&["vault", "memo"])
                }
            }
        });
        let ledger = |permissions: serde_json::Value| {
            let mut ledger = json!({
                "type": "object",
                "documentsKeepHistory": true,
                "documentsMutable": true,
                "canBeDeleted": true,
                "canBeErased": true,
                "properties": {
                    "entry": { "type": "string", "maxLength": 63, "position": 0 }
                },
                "required": ["entry"],
                "additionalProperties": false
            });
            if !permissions.is_null() {
                ledger["permissions"] = permissions;
            }
            ledger
        };
        schemas["ledger"] = ledger(json!({
            "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
            "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
            "editorsEraseWhileFew": {
                "roles": "@editors",
                "actions": ["erase"],
                "when": while_few(&["vault", "memo", "ticket"])
            }
        }));
        schemas["plainLedger"] = ledger(serde_json::Value::Null);
        contract
    }

    /// Check tx reserves for each action the reads of the rules granting that action: on a
    /// `vault` an editor's transfer one role leaf, its purchase a leaf and a total, its delete a
    /// leaf and two totals; on a `ledger` an editor's erase a leaf and three totals beyond what
    /// an erase of a `plainLedger` reserves. A transition read as another action would
    /// reserve another number.
    #[tokio::test]
    async fn should_reserve_for_each_asset_action_the_reads_of_its_own_rules() {
        let mut setup = Setup::with_contract(wiki_with_vaults()).await;
        let allowance = PlatformVersion::latest()
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        let (vault, result) = setup
            .create(Who::Author, "vault", &[("name", "Gold".into())])
            .await;
        assert_successful(&result, "anyone mints a vault");
        let reserved = |setup: &Setup, transition: &StateTransition, action: &str| {
            let (errors, fees) = setup.check_tx(transition);
            assert_eq!(errors, Vec::<u32>::new(), "check tx admits the {action}");
            fees.unwrap_or_else(|| panic!("expected an estimated fee for the {action}"))
                .1
        };

        let moving = setup
            .transfer_transition(Who::Editor, "vault", &vault, Who::Stranger)
            .await;
        assert_eq!(
            reserved(&setup, &moving, "transfer"),
            allowance,
            "the transfer reserves the leaf of @editors"
        );

        let deleting = setup.delete_transition(Who::Editor, "vault", &vault).await;
        assert_eq!(
            reserved(&setup, &deleting, "delete"),
            3 * allowance,
            "the delete reserves the leaf of @editors and two totals"
        );

        let result = setup
            .update_price_of(Who::Author, "vault", &vault, 500)
            .await;
        assert_successful(&result, "ownerPrices lets the author list the vault");
        let listed = setup.stored("vault", vault.id()).expect("the vault");
        let buying = setup
            .purchase_transition(Who::Editor, "vault", &listed, 500)
            .await;
        assert_eq!(
            reserved(&setup, &buying, "purchase"),
            2 * allowance,
            "the purchase reserves the leaf of @editors and a total"
        );

        let mut erasures = Vec::new();
        // The editor erases the ledger's entry, which a rule grants it; the author, its owner,
        // the plain ledger's
        for (type_name, eraser) in [("ledger", Who::Editor), ("plainLedger", Who::Author)] {
            let (entry, result) = setup
                .create(Who::Author, type_name, &[("entry", "opened".into())])
                .await;
            assert_successful(&result, "the author writes a ledger entry");
            let result = setup.delete(Who::Author, type_name, &entry).await;
            assert_successful(&result, "the author deletes its entry");
            let type_name = type_name.to_string();
            let erasing = setup
                .sign(
                    eraser,
                    move |contract, key, nonce, signer, options| async move {
                        BatchTransition::new_document_erase_transition_from_document(
                            entry,
                            contract
                                .document_type_for_name(&type_name)
                                .expect("the type"),
                            key,
                            nonce,
                            0,
                            signer,
                            PlatformVersion::latest(),
                            Some(options),
                        )
                        .await
                        .expect("expected the erase transition")
                    },
                )
                .await;
            erasures.push(erasing);
        }
        assert_eq!(
            reserved(&setup, &erasures[0], "erase") - reserved(&setup, &erasures[1], "erase"),
            4 * allowance,
            "the erase reserves the leaf of @editors and three totals"
        );
    }

    /// A text of 200 characters, one byte each.
    fn long_text() -> String {
        "t".repeat(200)
    }

    async fn author_page_of(setup: &mut Setup, text: &str) -> Document {
        let (page, result) = setup
            .create(
                Who::Author,
                "page",
                &[("title", "Home".into()), ("text", text.into())],
            )
            .await;
        assert_successful(&result, "anyone writes a page");
        page
    }

    /// The author's page is stored at the author's expense. An editor who shortens its text pays
    /// the fee of the write, and the storage it frees is refunded to the author.
    #[tokio::test]
    async fn should_refund_the_owner_for_the_storage_a_grantees_shrinking_replace_frees() {
        let mut setup = Setup::new().await;
        let page = author_page_of(&mut setup, &long_text()).await;

        let before = setup.balances();
        let result = setup
            .replace(Who::Editor, "page", &page, &[("text", "s".into())])
            .await;
        let (_, refunds) = setup.settled(&before, Who::Editor, &result, "the editor's shortening");

        assert_eq!(
            refunds.keys().collect::<Vec<_>>(),
            vec![&setup.author.id],
            "the freed storage was the author's, and the editor who freed it is refunded nothing"
        );
        assert!(refunds[&setup.author.id] > 0);
    }

    /// An editor who lengthens the author's page pays for the bytes it adds, and hands them to
    /// the author with the page: nobody is refunded by the write, and once an editor deletes the
    /// page the author's refund covers the added bytes too.
    #[tokio::test]
    async fn should_charge_a_grantee_for_the_storage_it_adds_and_leave_it_to_the_owner() {
        let mut setup = Setup::new().await;
        let grown = author_page_of(&mut setup, "s").await;
        let fixed = author_page_of(&mut setup, "s").await;
        // An identity's first write on a contract also stores its nonce there
        let first = author_page_of(&mut setup, "s").await;
        let result = setup
            .replace(Who::Editor, "page", &first, &[("text", "f".into())])
            .await;
        assert_successful(&result, "editorsFixText");

        // Both writes record the editor as `$editorId`; only the second adds text
        let mut added_storage = vec![];
        for (page, text) in [(&fixed, "f".to_string()), (&grown, long_text())] {
            let before = setup.balances();
            let result = setup
                .replace(Who::Editor, "page", page, &[("text", text.into())])
                .await;
            let (fee, refunds) = setup.settled(&before, Who::Editor, &result, "the editor's fix");
            assert_eq!(refunds, BTreeMap::new(), "the fix frees no storage");
            added_storage.push(fee.storage_fee);
        }
        let per_byte = PlatformVersion::latest()
            .fee_version
            .storage
            .storage_disk_usage_credit_per_byte;
        assert_eq!(
            added_storage[0],
            32 * per_byte,
            "a fix of the same length stores the `$editorId` alone, not the page again"
        );
        let added_bytes = (added_storage[1] - added_storage[0]) / per_byte;
        assert!(
            (199..=207).contains(&added_bytes),
            "the editor pays for the 199 characters it adds and their longer length prefixes, \
             and for nothing the page already held: {added_bytes} bytes"
        );

        let mut refunded = vec![];
        for page in [&fixed, &grown] {
            let before = setup.balances();
            let result = setup.delete(Who::Editor, "page", page).await;
            let (_, refunds) = setup.settled(&before, Who::Editor, &result, "the editor's delete");
            assert_eq!(
                refunds.keys().collect::<Vec<_>>(),
                vec![&setup.author.id],
                "the storage is the author's, whoever paid for part of it"
            );
            refunded.push(refunds[&setup.author.id]);
        }
        assert!(
            refunded[1] > refunded[0],
            "the author's refund covers the text the editor added: {refunded:?}"
        );
    }

    /// Whoever a rule lets delete the author's page, the author is refunded its storage, the
    /// same amount as by its own delete, and the deleter pays the fee and is refunded nothing.
    #[tokio::test]
    async fn should_refund_the_owner_in_full_whoever_a_rule_lets_delete_its_document() {
        let mut setup = Setup::new().await;
        let mut refunded = vec![];
        for deleter in [Who::Author, Who::Editor, Who::ContractOwner] {
            let page = author_page_of(&mut setup, &long_text()).await;
            let before = setup.balances();
            let result = setup.delete(deleter, "page", &page).await;
            let (_, refunds) = setup.settled(&before, deleter, &result, "the delete");
            assert_eq!(
                refunds.keys().collect::<Vec<_>>(),
                vec![&setup.author.id],
                "the page's storage is the author's"
            );
            refunded.push(refunds[&setup.author.id]);
        }
        assert!(refunded[0] > 0);
        assert_eq!(
            refunded,
            vec![refunded[0]; 3],
            "the refund does not depend on who deletes the page"
        );
    }

    /// The wiki whose `page`, `badge` and `leaflet` cost their author one gold to create, the
    /// contract owner paying the gas of a create that asks for it. A `leaflet` is a page on a
    /// type without permissions, a badge's owner may delete it, and the stranger moderates the
    /// contract: its deletes of pages refund whoever holds their storage.
    fn wiki_sponsoring_creates() -> serde_json::Value {
        let mut contract = wiki_contract();
        contract["tokens"] = json!({ "0": {
            "$formatVersion": "0",
            "conventions": {
                "$formatVersion": "0",
                "localizations": { "en": {
                    "$formatVersion": "0",
                    "shouldCapitalize": true,
                    "singularForm": "gold",
                    "pluralForm": "gold"
                } },
                "decimals": 0
            },
            "maxSupply": null
        } });
        let (stranger, _, _) = setup_identity_without_adding_it(STRANGER_SEED, 0);
        contract["config"]["moderation"]["moderators"] = json!({
            "$type": "appointedModerators",
            "identities": [stranger.id().to_string(Encoding::Base58)]
        });
        let types = &mut contract["documentSchemas"];
        types["badge"]["permissions"]["ownerDeletes"] =
            json!({ "roles": "$owner", "actions": ["delete"] });
        let mut leaflet = types["page"].clone();
        leaflet
            .as_object_mut()
            .expect("the page type is an object")
            .remove("permissions");
        types["leaflet"] = leaflet;
        types["page"]["moderatorAbilities"] = json!({ "delete": true, "deleteRefundsOwner": true });
        for type_name in ["page", "badge", "leaflet"] {
            types[type_name]["tokenCost"] = json!({
                "create": { "tokenPosition": 0, "amount": 1, "gasFeesPaidBy": 1 }
            });
        }
        contract
    }

    impl Setup {
        /// The author's `type_name` document holding `properties`, whose create the contract
        /// owner sponsored, and the storage fee of that create.
        async fn create_sponsored(
            &mut self,
            type_name: &str,
            properties: &[(&str, Value)],
        ) -> (Document, Credits) {
            let platform_version = PlatformVersion::latest();
            let gold = self.contract.token_id(0).expect("the wiki's gold");
            add_tokens_to_identity(&self.platform, gold, self.author.id, 1);
            let document_type = self
                .contract
                .document_type_for_name(type_name)
                .expect("the type");
            let entropy = Bytes32::random_with_rng(&mut self.rng);
            let nonce = self.author.next_nonce();
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut self.rng,
                    self.author.id,
                    entropy,
                    DocumentFieldFillType::DoNotFillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random document");
            for (property, value) in properties {
                document.set(property, value.clone());
            }
            document
                .set_id_for_creation(document_type, &entropy.0, nonce, platform_version)
                .expect("expected the creation id");
            let create = BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                document_type,
                entropy.0,
                &self.author.key,
                nonce,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(1),
                    gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
                })),
                &self.author.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the sponsored create");
            let before = self.balances();
            let result = process(&self.platform, &self.platform_state, &create);
            let (fee, refunds) =
                self.settled(&before, Who::ContractOwner, &result, "the sponsored create");
            assert_eq!(refunds, BTreeMap::new(), "a create frees no storage");
            assert_eq!(
                self.storage_holder(type_name, document.id()),
                Some(self.contract_owner.id),
                "the sponsor holds the storage it paid for"
            );
            (document, fee.storage_fee)
        }

        /// The identity the storage flags of the stored document `id` of `type_name` name.
        fn storage_holder(&self, type_name: &str, id: Identifier) -> Option<Identifier> {
            let query = DriveDocumentQuery::new_primary_key_single_item_query(
                &self.contract,
                self.contract
                    .document_type_for_name(type_name)
                    .expect("the type"),
                id,
            );
            let (_, storage_flags) = self
                .platform
                .drive
                .query_documents_with_flags(query, None, false, None, None)
                .expect("expected to query the document")
                .documents_owned()
                .pop()
                .expect("expected the document to be stored");
            storage_flags
                .and_then(|flags| flags.owner_id().copied())
                .map(Identifier::from)
        }

        /// The stranger, as the contract's moderator, deletes the page `id`.
        async fn moderator_deletes_page(
            &mut self,
            id: Identifier,
        ) -> StateTransitionsProcessingResult {
            let (moderator, _, _) = setup_identity_without_adding_it(STRANGER_SEED, 0);
            assert_eq!(moderator.id(), self.stranger.id);
            let nonce = self.stranger.next_nonce();
            let transition = ContractUserModerationTransition::try_from_identity_with_signer(
                &moderator,
                &self.stranger.key.id(),
                self.contract.id(),
                ContractUserModerationAction::DeleteDocument {
                    document_type_name: "page".to_string(),
                    document_id: id,
                    reason: ContractModerationReason::from_text("spam"),
                },
                nonce,
                0,
                &self.stranger.signer,
                PlatformVersion::latest(),
                None,
            )
            .await
            .expect("expected the moderator's delete");
            process(&self.platform, &self.platform_state, &transition)
        }
    }

    /// The refund follows the storage, not the ownership of the document: a page whose create
    /// the contract owner sponsored is the author's, its storage the contract owner's, and what
    /// an editor's shortening and then its delete free is refunded to the contract owner.
    #[tokio::test]
    async fn should_refund_the_sponsor_for_the_storage_a_grantee_frees_of_a_sponsored_document() {
        let mut setup = Setup::with_contract(wiki_sponsoring_creates()).await;
        let (page, _) = setup
            .create_sponsored(
                "page",
                &[("title", "Home".into()), ("text", long_text().into())],
            )
            .await;

        let before = setup.balances();
        let result = setup
            .replace(Who::Editor, "page", &page, &[("text", "s".into())])
            .await;
        let (_, shortened) =
            setup.settled(&before, Who::Editor, &result, "the editor's shortening");
        let before = setup.balances();
        let result = setup.delete(Who::Editor, "page", &page).await;
        let (_, deleted) = setup.settled(&before, Who::Editor, &result, "the editor's delete");
        for (refunds, write) in [(shortened, "shortening"), (deleted, "delete")] {
            assert_eq!(
                refunds.keys().collect::<Vec<_>>(),
                vec![&setup.contract_owner.id],
                "the {write} frees storage the contract owner paid for"
            );
            assert!(refunds[&setup.contract_owner.id] > 0);
        }
    }

    /// The author who grows a page the contract owner sponsored takes its storage over: the
    /// contract owner is refunded what it held, the author pays for the whole page, within what
    /// check tx required, and whoever then deletes the page, the author, a grantee, the contract
    /// owner or a moderator, its refund is the author's.
    #[tokio::test]
    async fn should_refund_the_owner_who_grew_a_sponsored_document_whoever_deletes_it() {
        let mut setup = Setup::with_contract(wiki_sponsoring_creates()).await;
        let small = [("title", "Home".into()), ("text", "s".into())];

        // What the contract owner holds of a sponsored page nobody else wrote
        let (untouched, _) = setup.create_sponsored("page", &small).await;
        let before = setup.balances();
        let result = setup.delete(Who::Author, "page", &untouched).await;
        let (_, refunds) = setup.settled(&before, Who::Author, &result, "the untouched page");
        let held_by_the_sponsor = refunds[&setup.contract_owner.id];
        assert_eq!(
            refunds.len(),
            1,
            "the author is refunded nothing it did not pay for"
        );

        let mut refunded = vec![];
        for deleter in [Who::Author, Who::Editor, Who::ContractOwner, Who::Stranger] {
            let (page, _) = setup.create_sponsored("page", &small).await;

            let growth = setup
                .replace_transition(Who::Author, "page", &page, &[("text", long_text().into())])
                .await;
            let (codes, fees) = setup.check_tx(&growth);
            assert_eq!(codes, Vec::<u32>::new());
            let (required, _) = fees.expect("check tx estimates the fee");
            let before = setup.balances();
            let result = process(&setup.platform, &setup.platform_state, &growth);
            let (fee, refunds) = setup.settled(&before, Who::Author, &result, "the growth");
            assert_eq!(
                refunds,
                BTreeMap::from([(setup.contract_owner.id, held_by_the_sponsor)]),
                "the contract owner gets back all it held"
            );
            assert!(
                fee.total_base_fee() <= required,
                "the handover costs {} and check tx required {required}",
                fee.total_base_fee()
            );
            assert_eq!(
                setup.storage_holder("page", page.id()),
                Some(setup.author.id)
            );

            let before = setup.balances();
            let result = match deleter {
                Who::Stranger => setup.moderator_deletes_page(page.id()).await,
                deleter => setup.delete(deleter, "page", &page).await,
            };
            let (_, refunds) = setup.settled(&before, deleter, &result, "the delete");
            assert_eq!(
                refunds.keys().collect::<Vec<_>>(),
                vec![&setup.author.id],
                "the author paid for the page's storage"
            );
            refunded.push(refunds[&setup.author.id]);
        }
        assert!(
            refunded[0] > held_by_the_sponsor,
            "the refund covers the text the author added"
        );
        assert_eq!(
            refunded,
            vec![refunded[0]; 4],
            "the refund does not depend on who deletes the page"
        );
    }

    /// An editor's write moves no storage, whoever holds it: the contract owner of a sponsored
    /// page, and the author once its own write took the storage over. The bytes the editor pays
    /// for are refunded to that holder.
    #[tokio::test]
    async fn should_leave_the_storage_of_a_sponsored_document_with_its_holder_when_a_grantee_grows_it(
    ) {
        let mut setup = Setup::with_contract(wiki_sponsoring_creates()).await;
        let half = "t".repeat(100);
        // An identity's first write on a contract also stores its nonce there
        let (first, _) = setup
            .create_sponsored("page", &[("title", "Home".into()), ("text", "s".into())])
            .await;
        let result = setup
            .replace(Who::Editor, "page", &first, &[("text", "f".into())])
            .await;
        assert_successful(&result, "editorsFixText");
        for taken_over in [false, true] {
            let (page, _) = setup
                .create_sponsored("page", &[("title", "Home".into()), ("text", "s".into())])
                .await;
            let holder = if taken_over {
                let result = setup
                    .replace(Who::Author, "page", &page, &[("title", "Mine".into())])
                    .await;
                assert_successful(&result, "authorEdits");
                setup.author.id
            } else {
                setup.contract_owner.id
            };

            let mut paid_by_the_editor = 0;
            for text in [half.clone(), long_text()] {
                let stored = setup.stored("page", page.id()).expect("the page");
                let before = setup.balances();
                let result = setup
                    .replace(Who::Editor, "page", &stored, &[("text", text.into())])
                    .await;
                let (fee, refunds) =
                    setup.settled(&before, Who::Editor, &result, "the editor's growth");
                assert_eq!(refunds, BTreeMap::new(), "nobody hands any storage over");
                assert!(fee.storage_fee > 0, "the editor pays for what it adds");
                assert_eq!(setup.storage_holder("page", page.id()), Some(holder));
                paid_by_the_editor += fee.storage_fee;
            }

            let before = setup.balances();
            let result = setup.delete(Who::Editor, "page", &page).await;
            let (_, refunds) = setup.settled(&before, Who::Editor, &result, "the editor's delete");
            assert_eq!(
                refunds.keys().collect::<Vec<_>>(),
                vec![&holder],
                "the bytes the editor added are the holder's"
            );
            assert!(
                refunds[&holder] > paid_by_the_editor,
                "the refund covers the whole page, the bytes the editor paid for included"
            );
        }
    }

    /// A price update moves a sponsored badge's storage as a replace does: an editor's leaves it
    /// with the contract owner, and the author's hands it over, the unchanged index entries
    /// included.
    #[tokio::test]
    async fn should_hand_a_sponsored_document_over_when_its_owner_reprices_it_and_not_a_grantee() {
        let mut setup = Setup::with_contract(wiki_sponsoring_creates()).await;
        let (badge, _) = setup
            .create_sponsored("badge", &[("name", "gold".into())])
            .await;

        let before = setup.balances();
        let result = setup
            .update_price_of(Who::Editor, "badge", &badge, 100)
            .await;
        let (_, refunds) = setup.settled(&before, Who::Editor, &result, "editorsBroker");
        assert_eq!(refunds, BTreeMap::new(), "nobody hands any storage over");
        assert_eq!(
            setup.storage_holder("badge", badge.id()),
            Some(setup.contract_owner.id)
        );

        let repriced = setup.stored("badge", badge.id()).expect("the badge");
        let before = setup.balances();
        let result = setup
            .update_price_of(Who::Author, "badge", &repriced, 200)
            .await;
        let (_, refunds) = setup.settled(&before, Who::Author, &result, "ownerTrades");
        assert_eq!(
            refunds.keys().collect::<Vec<_>>(),
            vec![&setup.contract_owner.id],
            "the contract owner gets back what it held"
        );
        assert_eq!(
            setup.storage_holder("badge", badge.id()),
            Some(setup.author.id)
        );

        let before = setup.balances();
        let result = setup.delete(Who::Author, "badge", &badge).await;
        let (_, refunds) = setup.settled(&before, Who::Author, &result, "ownerDeletes");
        // All that stayed the contract owner's are the index trees its sponsored create made
        let refunded = |id| refunds.get(&id).copied().unwrap_or_default();
        assert!(
            refunded(setup.author.id) > refunded(setup.contract_owner.id),
            "the badge and its index entries are the author's, got {refunds:?}"
        );
    }

    /// An owner's write moves the storage of a sponsored document alike whether or not its type
    /// has permissions: a page and a leaflet of the same contents cost and refund the same
    /// through a sponsored create, the author's growth and the author's delete.
    #[tokio::test]
    async fn should_hand_a_sponsored_document_to_its_owner_alike_with_and_without_permissions() {
        let mut setup = Setup::with_contract(wiki_sponsoring_creates()).await;
        let small = [("title", "Home".into()), ("text", "s".into())];
        let mut lives = vec![];
        // The first life of each type also stores what any first write there does
        for type_name in ["page", "leaflet", "page", "leaflet"] {
            let (document, created) = setup.create_sponsored(type_name, &small).await;
            let before = setup.balances();
            let result = setup
                .replace(
                    Who::Author,
                    type_name,
                    &document,
                    &[("text", long_text().into())],
                )
                .await;
            let (grown, handed_over) =
                setup.settled(&before, Who::Author, &result, "the author's growth");
            assert_eq!(
                setup.storage_holder(type_name, document.id()),
                Some(setup.author.id)
            );
            let before = setup.balances();
            let result = setup.delete(Who::Author, type_name, &document).await;
            let (_, deleted) = setup.settled(&before, Who::Author, &result, "the author's delete");
            assert_eq!(
                (
                    handed_over.keys().collect::<Vec<_>>(),
                    deleted.keys().collect::<Vec<_>>()
                ),
                (vec![&setup.contract_owner.id], vec![&setup.author.id])
            );
            lives.push((created, grown.storage_fee, handed_over, deleted));
        }
        assert_eq!(lives[2], lives[3]);
    }
}
