//! One paid erase attempt, with its eligibility and observations owned by Rust.

use super::signing_key::SignerRef;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};

use dash_sdk::drive::query::document_history_drive_query::{
    DocumentHistoryFilter, DocumentHistoryLifecycle, DocumentHistoryState,
};
use dash_sdk::platform::documents::document_history_query::DocumentHistoryQuery;
use dash_sdk::platform::documents::transitions::DocumentEraseTransitionBuilder;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::DocumentHistory;
use dash_sdk::Error as SdkError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::DocumentType;
use dpp::document::DocumentV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose};
use dpp::prelude::{DataContract, Identifier};

use super::document::document_signing_key;
use super::signing_key::SigningAttempts;
use super::{IdentityWallet, SigningScope, WALLET_SIGNING_KEY_TYPES};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

/// A proved lifecycle, or a read that could not establish one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentLifecycleObservation {
    Observed(DocumentHistoryLifecycle),
    Unavailable,
}

/// Why no paid transition was submitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentEraseNotSubmittedReason {
    Active,
    Absent,
    NotNewestOwner { owner: Identifier },
    PreflightUnavailable,
}

/// Submission and observations are separate: an unavailable closing read does
/// not turn a submitted erase into a submission failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentEraseOutcome {
    NotSubmitted {
        reason: DocumentEraseNotSubmittedReason,
        before: DocumentLifecycleObservation,
    },
    Submitted {
        before: DocumentLifecycleObservation,
        after: DocumentLifecycleObservation,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum DocumentEraseDecision {
    NotSubmitted(DocumentEraseNotSubmittedReason),
    Submit,
}

fn decide(
    before: &DocumentLifecycleObservation,
    submitter: Identifier,
    newest_owner: Option<Identifier>,
) -> DocumentEraseDecision {
    use DocumentEraseNotSubmittedReason as Reason;
    let reason = match before {
        DocumentLifecycleObservation::Observed(lifecycle) => match lifecycle.state {
            DocumentHistoryState::Active => Reason::Active,
            DocumentHistoryState::Absent => Reason::Absent,
            DocumentHistoryState::Erasing => return DocumentEraseDecision::Submit,
            DocumentHistoryState::Deleted => match newest_owner {
                Some(owner) if owner == submitter => return DocumentEraseDecision::Submit,
                Some(owner) => Reason::NotNewestOwner { owner },
                None => Reason::PreflightUnavailable,
            },
        },
        DocumentLifecycleObservation::Unavailable => Reason::PreflightUnavailable,
    };
    DocumentEraseDecision::NotSubmitted(reason)
}

/// Shared by cloned wallet handles, including calls that outlive a host await.
#[derive(Debug, Default)]
pub(crate) struct DocumentEraseGate(Mutex<BTreeSet<(Identifier, Identifier)>>);

impl DocumentEraseGate {
    fn enter(
        &self,
        contract: Identifier,
        document: Identifier,
    ) -> Result<DocumentEraseGuard<'_>, PlatformWalletError> {
        if !self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((contract, document))
        {
            return Err(PlatformWalletError::DocumentEraseBusy);
        }
        Ok(DocumentEraseGuard {
            gate: self,
            key: (contract, document),
        })
    }
}

struct DocumentEraseGuard<'a> {
    gate: &'a DocumentEraseGate,
    key: (Identifier, Identifier),
}

impl Drop for DocumentEraseGuard<'_> {
    fn drop(&mut self) {
        self.gate
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

fn select_erase_key(
    identity: &Identity,
    document_type: &DocumentType,
    contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<IdentityPublicKey, PlatformWalletError> {
    let requirement = document_type.security_level_requirement();
    let scope = SigningScope::DocumentType {
        contract_id,
        document_type_name: document_type.name(),
    };
    document_signing_key(identity, signer, requirement, scope, stopped)?
        .cloned()
        .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: identity.id(),
            purposes: vec![Purpose::AUTHENTICATION],
            security_levels: requirement.document_signing_levels(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a {} document transition", document_type.name()),
        })
}

fn observation(history: Option<&DocumentHistory>) -> DocumentLifecycleObservation {
    history
        .and_then(|history| history.lifecycle.clone())
        .map(DocumentLifecycleObservation::Observed)
        .unwrap_or(DocumentLifecycleObservation::Unavailable)
}

fn validate_erasable_type(document_type: &DocumentType) -> Result<(), PlatformWalletError> {
    if !document_type.documents_keep_history()
        || !document_type.documents_can_be_erased()
        || document_type.find_contested_index().is_some()
    {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "Document type {:?} does not permit history erasure",
            document_type.name()
        )));
    }
    Ok(())
}

impl IdentityWallet {
    /// Fetch/register the contract, establish a free proved preflight, select a
    /// usable signer key, and submit at most once. Unreadable preflight fails
    /// closed. A deleted document requires the newest retained revision owner;
    /// any loaded identity may continue an erasing document. Key selection uses
    /// the real type requirement and the supplied signer. An unconfirmed
    /// submission is an error whose outcome is unknown;
    /// neither that error nor a successful return triggers automatic retries.
    /// An unproved consensus refusal after broadcast also has an unknown outcome.
    /// When more than one revision remains, deleted histories with gaps or
    /// more than 65,536 retained revisions return `PreflightUnavailable` because
    /// the newest owner cannot be established. This operation does not walk
    /// history pages.
    pub async fn erase_document_and_observe_with_signer<S>(
        &self,
        submitting_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        signer: &S,
    ) -> Result<DocumentEraseOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // A key the signer reports unavailable when asked to sign is passed over and the next
        // eligible key signs: the SDK signs the erase before it broadcasts it, so nothing was
        // submitted with a key passed over, and the erase is still submitted at most once.
        let attempts = SigningAttempts::new(signer);
        let attempts = &attempts;
        self.erase_and_observe_with_submit(
            submitting_identity_id,
            contract_id,
            document_type_name,
            document_id,
            attempts,
            |contract, key| async move {
                let builder = DocumentEraseTransitionBuilder::new(
                    contract,
                    document_type_name.to_owned(),
                    *document_id,
                    *submitting_identity_id,
                );
                self.core
                    .sdk
                    .document_erase(builder, &key, &SignerRef(attempts))
                    .await
                    .map(|_| ())
            },
        )
        .await
    }

    async fn read_erase_history(&self, query: DocumentHistoryQuery) -> Option<DocumentHistory> {
        match DocumentHistory::fetch(&self.core.sdk, query).await {
            Ok(history) => history,
            Err(error) => {
                tracing::warn!(%error, "Document erase lifecycle observation unavailable");
                None
            }
        }
    }

    /// The body of [`Self::erase_document_and_observe_with_signer`]. `submit` builds, signs
    /// (through `signer`) and submits the erase with the key it is given. It runs again with
    /// the next eligible key only when `signer` reports the key unavailable before it signed
    /// anything ([`SigningAttempts`]), so the erase is submitted at most once.
    #[allow(clippy::too_many_arguments)]
    async fn erase_and_observe_with_submit<S, F, Fut>(
        &self,
        submitting_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        signer: &SigningAttempts<'_, S>,
        submit: F,
    ) -> Result<DocumentEraseOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        F: Fn(Arc<DataContract>, IdentityPublicKey) -> Fut,
        Fut: Future<Output = Result<(), SdkError>>,
    {
        let _guard = self
            .operations
            .document_erase_gate
            .enter(*contract_id, *document_id)?;
        let contract = self
            .fetch_contract_arc_for_document_op(contract_id, document_type_name)
            .await?;
        let document_type = contract
            .document_type_cloned_for_name(document_type_name)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
        validate_erasable_type(&document_type)?;

        let query = DocumentHistoryQuery {
            data_contract_id: *contract_id,
            document_type_name: document_type_name.to_owned(),
            document_id: *document_id,
            filter: DocumentHistoryFilter::StartAtTime(0),
            limit: Some(1),
        };
        let history = self.read_erase_history(query.clone()).await;
        let before = observation(history.as_ref());
        let mut newest_owner = None;
        if let DocumentLifecycleObservation::Observed(lifecycle) = &before {
            if lifecycle.state == DocumentHistoryState::Deleted {
                let newest_revision = lifecycle.remaining_revisions;
                if newest_revision == 1 {
                    newest_owner = history.as_ref().and_then(|history| {
                        history
                            .entries
                            .first()
                            .map(|entry| entry.document.owner_id())
                    });
                } else if newest_revision != 0 {
                    let newest_query = DocumentHistoryQuery {
                        filter: DocumentHistoryFilter::Revision(newest_revision),
                        ..query.clone()
                    };
                    newest_owner = self
                        .read_erase_history(newest_query)
                        .await
                        .and_then(|page| {
                            if page.lifecycle.as_ref() != Some(lifecycle) {
                                return None;
                            }
                            page.entries
                                .iter()
                                .find(|entry| entry.revision == newest_revision)
                                .map(|entry| entry.document.owner_id())
                        });
                }
            }
        }
        if let DocumentEraseDecision::NotSubmitted(reason) =
            decide(&before, *submitting_identity_id, newest_owner)
        {
            return Ok(DocumentEraseOutcome::NotSubmitted { reason, before });
        }
        // Each key is chosen from the identity as the wallet holds it then, so a key disabled
        // while the host refused the previous one is not chosen. Signer callbacks may re-enter
        // the wallet; the manager lock is released before the signer is asked.
        let select_key = || async {
            let identity = {
                let manager = self.core.wallet_manager.read().await;
                // This handle's wallet generation only: a wallet removed and imported again
                // while the host signed supplies no key.
                let info = self.current_wallet_info(&manager)?;
                info.identity_manager
                    .identity(submitting_identity_id)
                    .map(|managed| managed.identity.clone())
                    .ok_or(PlatformWalletError::IdentityNotFound(
                        *submitting_identity_id,
                    ))?
            };
            select_erase_key(
                &identity,
                &document_type,
                *contract_id,
                signer,
                &self.core.sdk.stopped_key_types(),
            )
        };
        let (contract, submit) = (&contract, &submit);
        signer
            .sign_with_a_usable_key_after(select_key().await?, select_key, |key| async move {
                submit(Arc::clone(contract), key).await.map_err(|error| {
                    preserve_signer_key_unavailable_or(error, |error| {
                        PlatformWalletError::InvalidIdentityData(format!(
                            "Failed to erase document: {error}"
                        ))
                    })
                })
            })
            .await?;
        let after = observation(self.read_erase_history(query).await.as_ref());
        Ok(DocumentEraseOutcome::Submitted { before, after })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;
    use dash_sdk::dapi_grpc::platform::v0::GetDocumentHistoryRequest;
    use dash_sdk::drive::query::document_history_drive_query::DocumentHistoryLifecycleTimes;
    use dash_sdk::platform::Query;
    use dpp::document::DocumentV0Setters;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;

    fn observed(state: DocumentHistoryState) -> DocumentLifecycleObservation {
        let remaining_revisions = if state == DocumentHistoryState::Absent {
            0
        } else {
            3
        };
        DocumentLifecycleObservation::Observed(DocumentHistoryLifecycle {
            state,
            remaining_revisions,
            times: DocumentHistoryLifecycleTimes::default(),
        })
    }

    #[test]
    fn should_never_pay_without_an_eligible_preflight() {
        let submitter = Identifier::from([1; 32]);
        let other = Identifier::from([2; 32]);
        for (before, owner, expected) in [
            (
                observed(DocumentHistoryState::Active),
                None,
                DocumentEraseDecision::NotSubmitted(DocumentEraseNotSubmittedReason::Active),
            ),
            (
                observed(DocumentHistoryState::Absent),
                None,
                DocumentEraseDecision::NotSubmitted(DocumentEraseNotSubmittedReason::Absent),
            ),
            (
                DocumentLifecycleObservation::Unavailable,
                None,
                DocumentEraseDecision::NotSubmitted(
                    DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                None,
                DocumentEraseDecision::NotSubmitted(
                    DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                Some(other),
                DocumentEraseDecision::NotSubmitted(
                    DocumentEraseNotSubmittedReason::NotNewestOwner { owner: other },
                ),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                Some(submitter),
                DocumentEraseDecision::Submit,
            ),
            (
                observed(DocumentHistoryState::Erasing),
                Some(other),
                DocumentEraseDecision::Submit,
            ),
            (
                observed(DocumentHistoryState::Erasing),
                None,
                DocumentEraseDecision::Submit,
            ),
        ] {
            assert_eq!(decide(&before, submitter, owner), expected);
        }
    }

    #[test]
    fn should_release_the_in_flight_guard_on_drop() {
        let gate = DocumentEraseGate::default();
        let contract = Identifier::from([1; 32]);
        let document = Identifier::from([2; 32]);
        let guard = gate.enter(contract, document).unwrap();
        assert!(matches!(
            gate.enter(contract, document),
            Err(PlatformWalletError::DocumentEraseBusy)
        ));
        assert!(gate.enter(contract, Identifier::from([3; 32])).is_ok());
        drop(guard);
        assert!(gate.enter(contract, document).is_ok());
    }
    fn key(id: u32, level: dpp::identity::SecurityLevel) -> IdentityPublicKey {
        dpp::identity::identity_public_key::v0::IdentityPublicKeyV0 {
            id,
            purpose: dpp::identity::Purpose::AUTHENTICATION,
            security_level: level,
            key_type: KeyType::ECDSA_SECP256K1,
            data: vec![id as u8; 33].into(),
            ..Default::default()
        }
        .into()
    }

    fn bounds(
        key: &mut IdentityPublicKey,
        bounds: Option<dpp::identity::identity_public_key::contract_bounds::ContractBounds>,
    ) {
        if let IdentityPublicKey::V0(key) = key {
            key.contract_bounds = bounds;
        }
    }

    fn contract() -> DataContract {
        contract_with_requirement(dpp::identity::SecurityLevel::HIGH)
    }

    fn contract_with_requirement(requirement: dpp::identity::SecurityLevel) -> DataContract {
        use dpp::data_contract::factory::DataContractFactory;
        use dpp::platform_value::platform_value;
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .unwrap()
            .create_with_value_config(
                Identifier::from([1; 32]),
                1,
                platform_value!({
                    "note": { "type": "object", "documentsKeepHistory": true,
                        "canBeErased": true, "signatureSecurityLevelRequirement": requirement as u8,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}}, "additionalProperties": false }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned()
    }

    #[test]
    fn should_select_only_usable_erase_keys_for_the_real_type() {
        use super::super::signing_key::tests::available;
        use dpp::identity::accessors::IdentitySettersV0;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
        use dpp::identity::{Identity, SecurityLevel};
        let contract = contract();
        let document_type = contract.document_type_cloned_for_name("note").unwrap();
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        let mut wrong_contract = key(1, SecurityLevel::CRITICAL);
        bounds(
            &mut wrong_contract,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([9; 32]),
            }),
        );
        let mut wrong_type = key(2, SecurityLevel::CRITICAL);
        bounds(
            &mut wrong_type,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "other".into(),
            }),
        );
        let mut group = key(3, SecurityLevel::CRITICAL);
        bounds(
            &mut group,
            Some(ContractBounds::ContractGroup { id: contract.id() }),
        );
        let mut disabled = key(5, SecurityLevel::CRITICAL);
        disabled.set_disabled_at(1);
        for candidate in [
            key(0, SecurityLevel::MASTER),
            wrong_contract,
            wrong_type,
            group,
            key(4, SecurityLevel::CRITICAL).with_limits(None, Some(1)),
            disabled,
            key(6, SecurityLevel::HIGH).with_limits(Some(100), None),
            key(7, SecurityLevel::HIGH),
            key(8, SecurityLevel::CRITICAL),
        ] {
            identity.add_public_key(candidate);
        }
        let signer = available(&[0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(
            select_erase_key(
                &identity,
                &document_type,
                contract.id(),
                &signer,
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            7
        );
        let error = select_erase_key(
            &identity,
            &document_type,
            contract.id(),
            &available(&[0, 1, 2, 3, 4, 5]),
            &StoppedKeyTypes::none(),
        )
        .unwrap_err();
        assert!(error.to_string().contains(SIGNER_KEY_UNAVAILABLE_PREFIX));
        identity.set_public_keys(Default::default());
        identity.add_public_key(key(0, SecurityLevel::MASTER));
        assert!(matches!(
            select_erase_key(&identity, &document_type, contract.id(), &signer, &StoppedKeyTypes::none()),
            Err(PlatformWalletError::NoUsableSigningKey {
                purposes,
                ..
            }) if purposes == [Purpose::AUTHENTICATION]
        ));
    }

    #[test]
    fn should_select_an_ecdsa_hash160_erase_key() {
        use super::super::signing_key::tests::available;
        use dpp::identity::{Identity, SecurityLevel};
        let contract = contract();
        let document_type = contract.document_type_cloned_for_name("note").unwrap();
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        identity.add_public_key(
            dpp::identity::identity_public_key::v0::IdentityPublicKeyV0 {
                id: 1,
                purpose: dpp::identity::Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                key_type: KeyType::ECDSA_HASH160,
                data: vec![1; 20].into(),
                ..Default::default()
            }
            .into(),
        );
        assert_eq!(
            select_erase_key(
                &identity,
                &document_type,
                contract.id(),
                &available(&[1]),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            1
        );
    }

    #[derive(Default)]
    struct Contracts(
        std::sync::Mutex<Option<Arc<DataContract>>>,
        std::sync::Mutex<Option<dash_sdk::Sdk>>,
    );

    impl dash_sdk::platform::ContextProvider for Contracts {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _: &dpp::version::PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, dash_sdk::error::ContextProviderError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .as_ref()
                .filter(|c| c.id() == *id)
                .cloned())
        }
        fn register_data_contract(&self, contract: Arc<DataContract>) {
            let control = self.1.lock().unwrap().take();
            if let Some(mut control) = control {
                assert_eq!(
                    futures::executor::block_on(history_reads(
                        &mut control,
                        &contract,
                        DocumentHistoryFilter::StartAtTime(0)
                    )),
                    0,
                    "contract registration must precede every history read"
                );
            }
            *self.0.lock().unwrap() = Some(contract);
        }
        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<
            Option<dpp::data_contract::TokenConfiguration>,
            dash_sdk::error::ContextProviderError,
        > {
            Ok(None)
        }
        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], dash_sdk::error::ContextProviderError> {
            Err(dash_sdk::error::ContextProviderError::Config(
                "no test quorum".into(),
            ))
        }
        fn get_platform_activation_height(
            &self,
        ) -> Result<u32, dash_sdk::error::ContextProviderError> {
            Ok(1)
        }
    }

    fn history_query(
        contract: &DataContract,
        filter: DocumentHistoryFilter,
    ) -> DocumentHistoryQuery {
        DocumentHistoryQuery {
            data_contract_id: contract.id(),
            document_type_name: "note".into(),
            document_id: Identifier::from([2; 32]),
            filter,
            limit: Some(1),
        }
    }

    async fn history_reads(
        sdk: &mut dash_sdk::Sdk,
        contract: &DataContract,
        filter: DocumentHistoryFilter,
    ) -> usize {
        let request: GetDocumentHistoryRequest = history_query(contract, filter)
            .query(&sdk.query_settings())
            .unwrap();
        sdk.mock().request_count(&request).await
    }

    fn history(state: DocumentHistoryState, owner: Identifier, newest: bool) -> DocumentHistory {
        let absent = state == DocumentHistoryState::Absent;
        DocumentHistory {
            lifecycle: match observed(state) {
                DocumentLifecycleObservation::Observed(lifecycle) => Some(lifecycle),
                _ => unreachable!(),
            },
            entries: if absent {
                vec![]
            } else {
                vec![dash_sdk::query_types::DocumentHistoryEntry {
                    time_ms: 1,
                    revision: if newest { 3 } else { 1 },
                    document: dpp::document::DocumentV0 {
                        id: Identifier::from([2; 32]),
                        owner_id: owner,
                        revision: Some(if newest { 3 } else { 1 }),
                        ..Default::default()
                    }
                    .into(),
                }]
            },
        }
    }

    #[tokio::test]
    async fn should_register_the_contract_before_skipping_an_active_document() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        let contract = contract();
        let provider = Arc::new(Contracts::default());
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider_arc(provider.clone())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(
                    DocumentHistoryState::Active,
                    Identifier::default(),
                    true,
                )),
            )
            .await
            .unwrap();
        *provider.1.lock().unwrap() = Some(sdk.clone());
        let mut control = sdk.clone();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(provider.0.lock().unwrap().is_none());
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &SigningAttempts::new(&available(&[])),
                |_, _| async { panic!("ACTIVE must not submit") },
            )
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::Active,
                ..
            }
        ));
        assert_eq!(
            provider.0.lock().unwrap().as_ref().unwrap().id(),
            contract.id()
        );
        assert!(provider.1.lock().unwrap().is_none());
        assert_eq!(
            history_reads(
                &mut control,
                &contract,
                DocumentHistoryFilter::StartAtTime(0)
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn should_observe_once_after_submission_and_keep_closing_failure_separate() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        for closing_state in [
            Some(DocumentHistoryState::Active),
            Some(DocumentHistoryState::Absent),
            Some(DocumentHistoryState::Deleted),
            Some(DocumentHistoryState::Erasing),
            None,
        ] {
            let contract = contract();
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            let query = history_query(&contract, DocumentHistoryFilter::StartAtTime(0));
            sdk.mock()
                .expect_fetch(contract.id(), Some(contract.clone()))
                .await
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    query.clone(),
                    Some(history(
                        DocumentHistoryState::Erasing,
                        Identifier::from([9; 32]),
                        true,
                    )),
                )
                .await
                .unwrap();
            let control = sdk.clone();
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let outcome = wallet
                .identity()
                .erase_and_observe_with_submit(
                    &Identifier::default(),
                    &contract.id(),
                    "note",
                    &Identifier::from([2; 32]),
                    &SigningAttempts::new(&available(&[1])),
                    |_, _| {
                        let (mut control, query, calls) = (control.clone(), query.clone(), &calls);
                        async move {
                            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            control
                                .mock()
                                .remove_fetch_expectation::<DocumentHistory, _>(query.clone())
                                .await;
                            if let Some(state) = closing_state {
                                control
                                    .mock()
                                    .expect_fetch(
                                        query,
                                        Some(history(state, Identifier::from([9; 32]), true)),
                                    )
                                    .await
                                    .unwrap();
                            }
                            Ok(())
                        }
                    },
                )
                .await
                .unwrap();
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(
                outcome,
                DocumentEraseOutcome::Submitted {
                    before: observed(DocumentHistoryState::Erasing),
                    after: closing_state
                        .map(observed)
                        .unwrap_or(DocumentLifecycleObservation::Unavailable),
                }
            );
        }
    }

    #[tokio::test]
    async fn should_check_the_newest_deleted_owner_and_fail_closed_on_unread_preflight() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        let other = Identifier::from([9; 32]);
        for (state, metadata, newest, owner, owner_read, expected) in [
            (
                DocumentHistoryState::Absent,
                true,
                true,
                other,
                true,
                DocumentEraseNotSubmittedReason::Absent,
            ),
            (
                DocumentHistoryState::Deleted,
                false,
                true,
                other,
                true,
                DocumentEraseNotSubmittedReason::PreflightUnavailable,
            ),
            (
                DocumentHistoryState::Deleted,
                true,
                true,
                other,
                true,
                DocumentEraseNotSubmittedReason::NotNewestOwner { owner: other },
            ),
            (
                DocumentHistoryState::Deleted,
                true,
                false,
                other,
                true,
                DocumentEraseNotSubmittedReason::NotNewestOwner { owner: other },
            ),
            (
                DocumentHistoryState::Deleted,
                true,
                false,
                other,
                false,
                DocumentEraseNotSubmittedReason::PreflightUnavailable,
            ),
        ] {
            let contract = contract();
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch(contract.id(), Some(contract.clone()))
                .await
                .unwrap();
            let mut page = history(state, owner, newest);
            if newest && state == DocumentHistoryState::Deleted {
                page.lifecycle.as_mut().unwrap().remaining_revisions = 1;
            }
            if !metadata {
                page.lifecycle = None;
            }
            sdk.mock()
                .expect_fetch(
                    history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                    Some(page),
                )
                .await
                .unwrap();
            if !newest && owner_read {
                sdk.mock()
                    .expect_fetch(
                        history_query(&contract, DocumentHistoryFilter::Revision(3)),
                        Some(history(state, owner, true)),
                    )
                    .await
                    .unwrap();
            }
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            let outcome = wallet
                .identity()
                .erase_and_observe_with_submit(
                    &Identifier::default(),
                    &contract.id(),
                    "note",
                    &Identifier::from([2; 32]),
                    &SigningAttempts::new(&available(&[])),
                    |_, _| async { panic!("ineligible preflight must not submit") },
                )
                .await
                .unwrap();
            assert!(
                matches!(outcome, DocumentEraseOutcome::NotSubmitted { reason, .. } if reason == expected)
            );
        }
    }

    #[tokio::test]
    async fn should_not_pay_to_erase_gapped_history_as_its_oldest_owner() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        let contract = contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        let mut retained = history(DocumentHistoryState::Deleted, Identifier::default(), false);
        retained.lifecycle.as_mut().unwrap().remaining_revisions = 2;
        retained.entries[0].revision = 2;
        retained.entries[0].document.set_revision(Some(2));
        retained.entries.extend(
            history(
                DocumentHistoryState::Deleted,
                Identifier::from([9; 32]),
                true,
            )
            .entries,
        );
        // The preflight page exposes only revision 2, before the transfer.
        retained.entries.truncate(1);
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                Some(retained),
            )
            .await
            .unwrap();
        // Revision-count lookup cannot resolve a gapped history. The missing
        // Revision(2) expectation makes that read fail, as Drive would refuse it.
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &SigningAttempts::new(&available(&[1])),
                |_, _| async {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(matches!(
            outcome,
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ..
            }
        ));
    }

    #[test]
    fn should_skip_each_ineligible_key_even_when_the_signer_has_it() {
        use super::super::signing_key::tests::{available, identity};
        use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
        use dpp::identity::{Purpose, SecurityLevel};
        let contract = contract();
        let document_type = contract.document_type_cloned_for_name("note").unwrap();
        let mut wrong_contract = key(1, SecurityLevel::HIGH);
        bounds(
            &mut wrong_contract,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([9; 32]),
            }),
        );
        let mut wrong_type = key(1, SecurityLevel::HIGH);
        bounds(
            &mut wrong_type,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "other".into(),
            }),
        );
        let mut group = key(1, SecurityLevel::HIGH);
        bounds(
            &mut group,
            Some(ContractBounds::ContractGroup { id: contract.id() }),
        );
        for candidate in [
            wrong_contract,
            wrong_type,
            group,
            key(1, SecurityLevel::HIGH).with_limits(None, Some(1)),
            key(1, SecurityLevel::MASTER),
        ] {
            let mut subject = identity(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                KeyType::ECDSA_SECP256K1,
            );
            subject.add_public_key(candidate);
            assert_eq!(
                select_erase_key(
                    &subject,
                    &document_type,
                    contract.id(),
                    &available(&[1, 2]),
                    &StoppedKeyTypes::none()
                )
                .unwrap()
                .id(),
                2
            );
        }
    }

    #[test]
    fn should_refuse_a_stored_contested_type_even_when_it_allows_erasure() {
        use dpp::data_contract::config::DataContractConfig;
        use dpp::platform_value::platform_value;
        let version = PlatformVersion::latest();
        let config = DataContractConfig::default_for_version(version).unwrap();
        let document_type = DocumentType::try_from_schema(
            Identifier::from([1; 32]),
            1,
            config.version(),
            "note",
            platform_value!({
                "type": "object", "documentsKeepHistory": true,
                "documentsMutable": false, "canBeDeleted": true, "canBeErased": true,
                "indices": [{
                    "name": "byMessage", "properties": [{"message": "asc"}], "unique": true,
                    "contested": {
                        "fieldMatches": [{"field": "message", "regexPattern": "^[a-z]{3,10}$"}],
                        "resolution": 0
                    }
                }],
                "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}},
                "required": ["message"], "additionalProperties": false
            }),
            None,
            &Default::default(),
            &config,
            false,
            &mut vec![],
            version,
        )
        .unwrap();
        assert!(document_type.documents_keep_history());
        assert!(document_type.documents_can_be_erased());
        assert!(document_type.find_contested_index().is_some());
        assert!(validate_erasable_type(&document_type).is_err());
    }

    #[tokio::test]
    async fn should_refuse_contract_types_before_reading_or_signing() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        use dpp::data_contract::factory::DataContractFactory;
        use dpp::platform_value::platform_value;
        for keeps_history in [false, true] {
            let contract = DataContractFactory::new(
                PlatformVersion::latest().protocol_version,
            )
            .unwrap()
            .create_with_value_config(
                Identifier::from([1; 32]),
                1,
                platform_value!({
                    "note": { "type": "object", "documentsKeepHistory": keeps_history,
                        "canBeErased": false, "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}}, "additionalProperties": false }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned();
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch(contract.id(), Some(contract.clone()))
                .await
                .unwrap();
            let mut control = sdk.clone();
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            let result = wallet
                .identity()
                .erase_and_observe_with_submit(
                    &Identifier::default(),
                    &contract.id(),
                    "note",
                    &Identifier::from([2; 32]),
                    &SigningAttempts::new(&available(&[])),
                    |_, _| async { panic!("contract refusal must not submit") },
                )
                .await;
            assert!(matches!(
                result,
                Err(PlatformWalletError::InvalidIdentityData(_))
            ));
            assert_eq!(
                history_reads(
                    &mut control,
                    &contract,
                    DocumentHistoryFilter::StartAtTime(0)
                )
                .await,
                0
            );
        }
    }

    #[tokio::test]
    async fn should_submit_deleted_only_for_the_newest_owner_and_release_lock_before_signer() {
        use super::super::signing_key::tests::{
            available, lock_checking_signer, wallet_with_signing_keys_on,
        };
        let contract = contract();
        for no_key in [false, true] {
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch(contract.id(), Some(contract.clone()))
                .await
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                    Some(history(
                        DocumentHistoryState::Deleted,
                        Identifier::from([9; 32]),
                        false,
                    )),
                )
                .await
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    history_query(&contract, DocumentHistoryFilter::Revision(3)),
                    Some(history(
                        DocumentHistoryState::Deleted,
                        Identifier::default(),
                        true,
                    )),
                )
                .await
                .unwrap();
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            if no_key {
                let signer = lock_checking_signer(wallet.identity());
                let error = wallet
                    .identity()
                    .erase_and_observe_with_submit(
                        &Identifier::default(),
                        &contract.id(),
                        "note",
                        &Identifier::from([2; 32]),
                        &SigningAttempts::new(&signer),
                        |_, _| async { panic!("unavailable key must not submit") },
                    )
                    .await
                    .unwrap_err();
                assert!(error.to_string().contains(SIGNER_KEY_UNAVAILABLE_PREFIX));
            } else {
                let outcome = wallet
                    .identity()
                    .erase_and_observe_with_submit(
                        &Identifier::default(),
                        &contract.id(),
                        "note",
                        &Identifier::from([2; 32]),
                        &SigningAttempts::new(&available(&[1])),
                        |_, _| async { Ok(()) },
                    )
                    .await
                    .unwrap();
                assert!(matches!(outcome, DocumentEraseOutcome::Submitted { .. }));
            }
        }
    }

    #[tokio::test]
    async fn should_not_submit_when_the_preflight_read_fails() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        let contract = contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &SigningAttempts::new(&available(&[])),
                |_, _| async { panic!("unread preflight must not submit") },
            )
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                before: DocumentLifecycleObservation::Unavailable
            }
        ));
    }
    #[test]
    fn should_skip_an_expired_erase_key_even_when_it_is_available() {
        use super::super::signing_key::tests::{available, identity};
        use dpp::identity::{Purpose, SecurityLevel};
        let contract = contract();
        let document_type = contract.document_type_cloned_for_name("note").unwrap();
        let mut subject = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        subject.add_public_key(key(1, SecurityLevel::HIGH).with_limits(None, Some(1)));
        assert_eq!(
            select_erase_key(
                &subject,
                &document_type,
                contract.id(),
                &available(&[1, 2]),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            2
        );
    }

    #[test]
    fn should_prefer_an_unlimited_erase_key_over_an_earlier_budgeted_key() {
        use super::super::signing_key::tests::{available, identity};
        use dpp::identity::{Purpose, SecurityLevel};
        let contract = contract();
        let document_type = contract.document_type_cloned_for_name("note").unwrap();
        let mut subject = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        subject.add_public_key(key(1, SecurityLevel::HIGH).with_limits(Some(100), None));
        assert_eq!(
            select_erase_key(
                &subject,
                &document_type,
                contract.id(),
                &available(&[1, 2]),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            2
        );
    }

    #[test]
    fn should_use_the_real_document_requirement_and_exclude_master() {
        use super::super::signing_key::tests::{available, identity};
        use dpp::identity::{Purpose, SecurityLevel};
        for (requirement, expected) in [
            (SecurityLevel::CRITICAL, 3),
            (SecurityLevel::HIGH, 2),
            (SecurityLevel::MEDIUM, 1),
        ] {
            let contract = contract_with_requirement(requirement);
            let document_type = contract.document_type_cloned_for_name("note").unwrap();
            let mut subject = identity(
                Purpose::AUTHENTICATION,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
            );
            for candidate in [
                key(0, SecurityLevel::MASTER),
                key(2, SecurityLevel::HIGH),
                key(3, SecurityLevel::CRITICAL),
            ] {
                subject.add_public_key(candidate);
            }
            assert_eq!(
                select_erase_key(
                    &subject,
                    &document_type,
                    contract.id(),
                    &available(&[0, 1, 2, 3]),
                    &StoppedKeyTypes::none()
                )
                .unwrap()
                .id(),
                expected
            );
        }
    }

    async fn erasing_wallet() -> (Arc<PlatformWallet>, DataContract) {
        use super::super::signing_key::tests::wallet_with_signing_keys_on;
        let contract = contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(
                    DocumentHistoryState::Erasing,
                    Identifier::from([9; 32]),
                    false,
                )),
            )
            .await
            .unwrap();
        (
            wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await,
            contract,
        )
    }

    #[tokio::test]
    async fn should_reject_a_concurrent_erase_while_the_first_submission_is_pending() {
        use super::super::signing_key::tests::available;
        let (wallet, contract) = erasing_wallet().await;
        let submitter = Identifier::default();
        let contract_id = contract.id();
        let document_id = Identifier::from([2; 32]);
        let signer = available(&[1]);
        let first_attempts = SigningAttempts::new(&signer);
        let entered = tokio::sync::Notify::new();
        let mut first = Box::pin(wallet.identity().erase_and_observe_with_submit(
            &submitter,
            &contract_id,
            "note",
            &document_id,
            &first_attempts,
            |_, _| async {
                entered.notify_one();
                std::future::pending::<Result<(), SdkError>>().await
            },
        ));
        tokio::select! {
            _ = entered.notified() => {},
            result = &mut first => panic!("first submission must remain pending: {result:?}"),
        }
        let result = wallet
            .identity()
            .erase_and_observe_with_submit(
                &submitter,
                &contract_id,
                "note",
                &document_id,
                &SigningAttempts::new(&signer),
                |_, _| async { panic!("concurrent operation must not submit") },
            )
            .await;
        assert!(matches!(
            result,
            Err(PlatformWalletError::DocumentEraseBusy)
        ));
        drop(first);
    }

    #[tokio::test]
    async fn should_release_the_in_flight_guard_when_cancelled_during_submission() {
        use super::super::signing_key::tests::available;
        let (wallet, contract) = erasing_wallet().await;
        let submitter = Identifier::default();
        let contract_id = contract.id();
        let document_id = Identifier::from([2; 32]);
        let signer = available(&[1]);
        let first_attempts = SigningAttempts::new(&signer);
        let entered = tokio::sync::Notify::new();
        let mut first = Box::pin(wallet.identity().erase_and_observe_with_submit(
            &submitter,
            &contract_id,
            "note",
            &document_id,
            &first_attempts,
            |_, _| async {
                entered.notify_one();
                std::future::pending::<Result<(), SdkError>>().await
            },
        ));
        tokio::select! {
            _ = entered.notified() => {},
            result = &mut first => panic!("first submission must remain pending: {result:?}"),
        }
        drop(first);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &submitter,
                &contract_id,
                "note",
                &document_id,
                &SigningAttempts::new(&signer),
                |_, _| async {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(outcome, DocumentEraseOutcome::Submitted { .. }));
    }

    #[tokio::test]
    async fn should_not_submit_when_the_newest_owner_page_has_a_different_lifecycle() {
        use super::super::signing_key::tests::{available, wallet_with_signing_keys_on};
        let contract = contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(
                    DocumentHistoryState::Deleted,
                    Identifier::from([9; 32]),
                    false,
                )),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::Revision(3)),
                Some(history(
                    DocumentHistoryState::Erasing,
                    Identifier::default(),
                    true,
                )),
            )
            .await
            .unwrap();
        let mut control = sdk.clone();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &SigningAttempts::new(&available(&[1])),
                |_, _| async {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(matches!(
            outcome,
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ..
            }
        ));
        assert_eq!(
            history_reads(
                &mut control,
                &contract,
                DocumentHistoryFilter::StartAtTime(0)
            )
            .await,
            1
        );
        assert_eq!(
            history_reads(&mut control, &contract, DocumentHistoryFilter::Revision(3)).await,
            1
        );
    }

    /// An erase whose first signing key the host reports unavailable when asked to sign is
    /// signed with the next eligible key (#6588): one transition is signed, so the erase is
    /// still submitted at most once (see `assert_sent_once_with_the_next_key`).
    #[tokio::test]
    async fn should_erase_with_the_next_key_the_signer_holds() {
        use super::super::signing_key::tests::{
            assert_sent_once_with_the_next_key, MismatchedStoredKeys,
        };
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        let (wallet, contract) = erasing_wallet().await;
        let mut sdk = (*wallet.identity().core.sdk).clone();
        sdk.mock()
            .expect_fetch(
                (Identifier::default(), contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        let signer = MismatchedStoredKeys::new(&[1]);

        let error = wallet
            .identity()
            .erase_document_and_observe_with_signer(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &signer,
            )
            .await
            .expect_err("the mock answers no broadcast");

        assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    }

    /// The next key is chosen from the identity as the wallet holds it then: key 2, disabled
    /// while the host refused key 1, is not asked, and key 3 signs the one erase submitted.
    #[tokio::test]
    async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
        use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        let contract = contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&contract, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(
                    DocumentHistoryState::Erasing,
                    Identifier::from([9; 32]),
                    false,
                )),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (Identifier::default(), contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

        let error = wallet
            .identity()
            .erase_document_and_observe_with_signer(
                &Identifier::default(),
                &contract.id(),
                "note",
                &Identifier::from([2; 32]),
                &signer,
            )
            .await
            .expect_err("the mock answers no broadcast");

        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
        assert!(
            format!("{error:?}").contains("BroadcastStateTransitionRequest"),
            "expected the mock's refusal of the one broadcast, got {error:?}"
        );
    }
}
