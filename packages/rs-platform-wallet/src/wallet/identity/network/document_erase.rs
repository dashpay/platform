//! One paid erase attempt, with its eligibility and observations owned by Rust.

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

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::util::lock_unpoisoned;

use super::document::document_signing_key;
use super::signing_key::SigningAttempts;
use super::tx_pipeline::SignerRef;
use super::{IdentityWallet, SigningScope, WALLET_SIGNING_KEY_TYPES};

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
        if !lock_unpoisoned(&self.0).insert((contract, document)) {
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
        lock_unpoisoned(&self.gate.0).remove(&self.key);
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
    /// Fetch/register the contract, establish a proved preflight, select a
    /// usable signer key, and submit at most one erase transition.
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
        let attempts = &SigningAttempts::new(signer);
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
                self.sdk
                    .document_erase(builder, &key, &SignerRef(attempts))
                    .await
                    .map(|_| ())
            },
        )
        .await
    }

    async fn read_erase_history(&self, query: DocumentHistoryQuery) -> Option<DocumentHistory> {
        match DocumentHistory::fetch(&self.sdk, query).await {
            Ok(history) => history,
            Err(error) => {
                tracing::warn!(%error, "Document erase lifecycle observation unavailable");
                None
            }
        }
    }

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
        let _guard = self.document_erase_gate.enter(*contract_id, *document_id)?;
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
        let newest_owner = self
            .resolve_deleted_newest_owner(&before, history.as_ref(), &query)
            .await;

        if let DocumentEraseDecision::NotSubmitted(reason) =
            decide(&before, *submitting_identity_id, newest_owner)
        {
            return Ok(DocumentEraseOutcome::NotSubmitted { reason, before });
        }

        let select_key = || async {
            let identity = self
                .read_managed_if_current_generation(submitting_identity_id, |m| m.identity.clone())
                .await?;
            select_erase_key(
                &identity,
                &document_type,
                *contract_id,
                signer,
                &self.sdk.stopped_key_types(),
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

    async fn resolve_deleted_newest_owner(
        &self,
        before: &DocumentLifecycleObservation,
        history: Option<&DocumentHistory>,
        base_query: &DocumentHistoryQuery,
    ) -> Option<Identifier> {
        let DocumentLifecycleObservation::Observed(lifecycle) = before else {
            return None;
        };
        if lifecycle.state != DocumentHistoryState::Deleted {
            return None;
        }
        let newest_revision = lifecycle.remaining_revisions;
        if newest_revision == 1 {
            return history
                .and_then(|h| h.entries.first())
                .map(|e| e.document.owner_id());
        }
        if newest_revision == 0 {
            return None;
        }
        let newest_query = DocumentHistoryQuery {
            filter: DocumentHistoryFilter::Revision(newest_revision),
            ..base_query.clone()
        };
        self.read_erase_history(newest_query)
            .await
            .and_then(|page| {
                if page.lifecycle.as_ref() != Some(lifecycle) {
                    return None;
                }
                page.entries
                    .iter()
                    .find(|entry| entry.revision == newest_revision)
                    .map(|entry| entry.document.owner_id())
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dash_sdk::dapi_grpc::platform::v0::GetDocumentHistoryRequest;
    use dash_sdk::drive::query::document_history_drive_query::DocumentHistoryLifecycleTimes;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::{ContextProvider, Query};
    use dash_sdk::query_types::{DocumentHistoryEntry, IdentityContractNonceFetcher};
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::factory::DataContractFactory;
    use dpp::data_contract::TokenConfiguration;
    use dpp::document::{DocumentV0, DocumentV0Setters};
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::platform_value::platform_value;
    use dpp::version::PlatformVersion;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;

    use super::super::key_selection::tests::{bound_key, key};
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, available, identity, lock_checking_signer,
        wallet_and_signer_disabling_key_2, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::super::tx_pipeline::test_helpers::make_key;
    use super::*;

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

    fn contract_with_requirement(requirement: SecurityLevel) -> DataContract {
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .unwrap()
            .create_with_value_config(
                Identifier::from([1; 32]),
                1,
                platform_value!({
                    "note": {
                        "type": "object",
                        "documentsKeepHistory": true,
                        "canBeErased": true,
                        "signatureSecurityLevelRequirement": requirement as u8,
                        "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                        "additionalProperties": false
                    }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned()
    }

    fn contract() -> DataContract {
        contract_with_requirement(SecurityLevel::HIGH)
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
        let req: GetDocumentHistoryRequest = history_query(contract, filter)
            .query(&sdk.query_settings())
            .unwrap();
        sdk.mock().request_count(&req).await
    }

    fn history(state: DocumentHistoryState, owner: Identifier, newest: bool) -> DocumentHistory {
        let rev = if newest { 3 } else { 1 };
        DocumentHistory {
            lifecycle: match observed(state) {
                DocumentLifecycleObservation::Observed(lc) => Some(lc),
                DocumentLifecycleObservation::Unavailable => unreachable!(),
            },
            entries: if state == DocumentHistoryState::Absent {
                vec![]
            } else {
                vec![DocumentHistoryEntry {
                    time_ms: 1,
                    revision: rev,
                    document: DocumentV0 {
                        id: Identifier::from([2; 32]),
                        owner_id: owner,
                        revision: Some(rev),
                        ..Default::default()
                    }
                    .into(),
                }]
            },
        }
    }

    async fn mock_sdk_with_contract(contract: &DataContract) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk
    }

    async fn erasing_wallet() -> (Arc<PlatformWallet>, DataContract) {
        let c = contract();
        let mut sdk = mock_sdk_with_contract(&c).await;
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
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
            c,
        )
    }

    #[test]
    fn should_never_pay_without_an_eligible_preflight() {
        use DocumentEraseDecision::*;
        use DocumentEraseNotSubmittedReason::*;
        let submitter = Identifier::from([1; 32]);
        let other = Identifier::from([2; 32]);
        for (before, owner, expected) in [
            (
                observed(DocumentHistoryState::Active),
                None,
                NotSubmitted(Active),
            ),
            (
                observed(DocumentHistoryState::Absent),
                None,
                NotSubmitted(Absent),
            ),
            (
                DocumentLifecycleObservation::Unavailable,
                None,
                NotSubmitted(PreflightUnavailable),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                None,
                NotSubmitted(PreflightUnavailable),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                Some(other),
                NotSubmitted(NotNewestOwner { owner: other }),
            ),
            (
                observed(DocumentHistoryState::Deleted),
                Some(submitter),
                Submit,
            ),
            (observed(DocumentHistoryState::Erasing), Some(other), Submit),
            (observed(DocumentHistoryState::Erasing), None, Submit),
        ] {
            assert_eq!(decide(&before, submitter, owner), expected);
        }
    }

    #[test]
    fn should_release_the_in_flight_guard_on_drop() {
        let gate = DocumentEraseGate::default();
        let (c, d) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let guard = gate.enter(c, d).unwrap();
        assert!(matches!(
            gate.enter(c, d),
            Err(PlatformWalletError::DocumentEraseBusy)
        ));
        assert!(gate.enter(c, Identifier::from([3; 32])).is_ok());
        drop(guard);
        assert!(gate.enter(c, d).is_ok());
    }

    #[test]
    fn should_select_only_usable_erase_keys_respecting_bounds_limits_levels_and_types() {
        let c = contract();
        let doc_type = c.document_type_cloned_for_name("note").unwrap();
        let mut id = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        let mut disabled = key(5, SecurityLevel::CRITICAL);
        disabled.set_disabled_at(1);
        for candidate in [
            key(0, SecurityLevel::MASTER),
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContract {
                    id: Identifier::from([9; 32]),
                }),
            ),
            bound_key(
                2,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: c.id(),
                    document_type_name: "other".into(),
                }),
            ),
            bound_key(
                3,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: c.id() }),
            ),
            key(4, SecurityLevel::CRITICAL).with_limits(None, Some(1)),
            disabled,
            key(6, SecurityLevel::HIGH).with_limits(Some(100), None),
            key(7, SecurityLevel::HIGH),
            key(8, SecurityLevel::CRITICAL),
        ] {
            id.add_public_key(candidate);
        }
        assert_eq!(
            select_erase_key(
                &id,
                &doc_type,
                c.id(),
                &available(&[0, 1, 2, 3, 4, 5, 6, 7]),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            7
        );
        assert!(select_erase_key(
            &id,
            &doc_type,
            c.id(),
            &available(&[0, 1, 2, 3, 4, 5]),
            &StoppedKeyTypes::none()
        )
        .unwrap_err()
        .to_string()
        .contains(SIGNER_KEY_UNAVAILABLE_PREFIX));
        id.set_public_keys(Default::default());
        id.add_public_key(key(0, SecurityLevel::MASTER));
        assert!(matches!(
            select_erase_key(&id, &doc_type, c.id(), &available(&[0]), &StoppedKeyTypes::none()),
            Err(PlatformWalletError::NoUsableSigningKey { purposes, .. }) if purposes == [Purpose::AUTHENTICATION]
        ));

        // ECDSA_HASH160 fallback
        let mut h160 = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        h160.add_public_key(make_key(
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_HASH160,
        ));
        assert_eq!(
            select_erase_key(
                &h160,
                &doc_type,
                c.id(),
                &available(&[1]),
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .id(),
            1
        );

        // Ineligible / expired / budgeted key 1 skipped in favor of key 2
        for bad in [
            bound_key(
                1,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContract {
                    id: Identifier::from([9; 32]),
                }),
            ),
            bound_key(
                1,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContractDocumentType {
                    id: c.id(),
                    document_type_name: "other".into(),
                }),
            ),
            bound_key(
                1,
                SecurityLevel::HIGH,
                Some(ContractBounds::ContractGroup { id: c.id() }),
            ),
            key(1, SecurityLevel::HIGH).with_limits(None, Some(1)),
            key(1, SecurityLevel::HIGH).with_limits(Some(100), None),
            key(1, SecurityLevel::MASTER),
        ] {
            let mut subj = identity(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                KeyType::ECDSA_SECP256K1,
            );
            subj.add_public_key(bad);
            assert_eq!(
                select_erase_key(
                    &subj,
                    &doc_type,
                    c.id(),
                    &available(&[1, 2]),
                    &StoppedKeyTypes::none()
                )
                .unwrap()
                .id(),
                2
            );
        }

        // Security-level requirement matrix excluding MASTER
        for (req, expected) in [
            (SecurityLevel::CRITICAL, 3),
            (SecurityLevel::HIGH, 2),
            (SecurityLevel::MEDIUM, 1),
        ] {
            let rc = contract_with_requirement(req);
            let rdt = rc.document_type_cloned_for_name("note").unwrap();
            let mut subj = identity(
                Purpose::AUTHENTICATION,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
            );
            for k in [
                key(0, SecurityLevel::MASTER),
                key(2, SecurityLevel::HIGH),
                key(3, SecurityLevel::CRITICAL),
            ] {
                subj.add_public_key(k);
            }
            assert_eq!(
                select_erase_key(
                    &subj,
                    &rdt,
                    rc.id(),
                    &available(&[0, 1, 2, 3]),
                    &StoppedKeyTypes::none()
                )
                .unwrap()
                .id(),
                expected
            );
        }
    }

    #[derive(Default)]
    struct RegistrationOrderProvider(
        Mutex<Option<Arc<DataContract>>>,
        Mutex<Option<dash_sdk::Sdk>>,
    );

    impl ContextProvider for RegistrationOrderProvider {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(lock_unpoisoned(&self.0)
                .as_ref()
                .filter(|c| c.id() == *id)
                .cloned())
        }
        fn register_data_contract(&self, contract: Arc<DataContract>) {
            if let Some(mut control) = lock_unpoisoned(&self.1).take() {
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
            *lock_unpoisoned(&self.0) = Some(contract);
        }
        fn get_token_configuration(
            &self,
            _: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }
        fn get_quorum_public_key(
            &self,
            _: u32,
            _: [u8; 32],
            _: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config("no test quorum".into()))
        }
        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    async fn erase_no_submit(
        wallet: &PlatformWallet,
        cid: Identifier,
        keys: &[u32],
    ) -> Result<DocumentEraseOutcome, PlatformWalletError> {
        wallet
            .identity()
            .erase_and_observe_with_submit(
                &Identifier::default(),
                &cid,
                "note",
                &Identifier::from([2; 32]),
                &SigningAttempts::new(&available(keys)),
                |_, _| async { panic!("must not submit") },
            )
            .await
    }

    #[tokio::test]
    async fn should_register_contract_observe_once_and_check_deleted_preflight() {
        // 1. Contract registered before skipping active document
        let c = contract();
        let provider = Arc::new(RegistrationOrderProvider::default());
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider_arc(provider.clone())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(c.id(), Some(c.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(
                    DocumentHistoryState::Active,
                    Identifier::default(),
                    true,
                )),
            )
            .await
            .unwrap();
        *lock_unpoisoned(&provider.1) = Some(sdk.clone());
        let mut control = sdk.clone();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let outcome = erase_no_submit(&wallet, c.id(), &[]).await.unwrap();
        assert!(matches!(
            outcome,
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::Active,
                ..
            }
        ));
        assert_eq!(lock_unpoisoned(&provider.0).as_ref().unwrap().id(), c.id());
        assert!(lock_unpoisoned(&provider.1).is_none());
        assert_eq!(
            history_reads(&mut control, &c, DocumentHistoryFilter::StartAtTime(0)).await,
            1
        );

        // 2. Observe once after submission and keep closing failure separate
        for closing_state in [
            Some(DocumentHistoryState::Active),
            Some(DocumentHistoryState::Absent),
            Some(DocumentHistoryState::Deleted),
            Some(DocumentHistoryState::Erasing),
            None,
        ] {
            let c = contract();
            let mut sdk = mock_sdk_with_contract(&c).await;
            let query = history_query(&c, DocumentHistoryFilter::StartAtTime(0));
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
            let calls = AtomicUsize::new(0);
            let outcome = wallet
                .identity()
                .erase_and_observe_with_submit(
                    &Identifier::default(),
                    &c.id(),
                    "note",
                    &Identifier::from([2; 32]),
                    &SigningAttempts::new(&available(&[1])),
                    |_, _| {
                        let (mut control, query, calls) = (control.clone(), query.clone(), &calls);
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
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
            assert_eq!(calls.load(Ordering::SeqCst), 1);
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

        // 3. Deleted preflight matrix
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
            let c = contract();
            let mut sdk = mock_sdk_with_contract(&c).await;
            let mut page = history(state, owner, newest);
            if newest && state == DocumentHistoryState::Deleted {
                page.lifecycle.as_mut().unwrap().remaining_revisions = 1;
            }
            if !metadata {
                page.lifecycle = None;
            }
            sdk.mock()
                .expect_fetch(
                    history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
                    Some(page),
                )
                .await
                .unwrap();
            if !newest && owner_read {
                sdk.mock()
                    .expect_fetch(
                        history_query(&c, DocumentHistoryFilter::Revision(3)),
                        Some(history(state, owner, true)),
                    )
                    .await
                    .unwrap();
            }
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            let outcome = erase_no_submit(&wallet, c.id(), &[]).await.unwrap();
            assert!(
                matches!(outcome, DocumentEraseOutcome::NotSubmitted { reason, .. } if reason == expected)
            );
        }

        // 4. Gapped history, unread preflight, and mismatched lifecycle across pages
        let c = contract();
        let mut sdk = mock_sdk_with_contract(&c).await;
        let mut retained = history(DocumentHistoryState::Deleted, Identifier::default(), false);
        retained.lifecycle.as_mut().unwrap().remaining_revisions = 2;
        retained.entries[0].revision = 2;
        retained.entries[0].document.set_revision(Some(2));
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
                Some(retained),
            )
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(matches!(
            erase_no_submit(&wallet, c.id(), &[1]).await.unwrap(),
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ..
            }
        ));

        let wallet = wallet_with_signing_keys_on(
            mock_sdk_with_contract(&c).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        assert!(matches!(
            erase_no_submit(&wallet, c.id(), &[]).await.unwrap(),
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                before: DocumentLifecycleObservation::Unavailable,
            }
        ));

        let mut sdk = mock_sdk_with_contract(&c).await;
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
                Some(history(DocumentHistoryState::Deleted, other, false)),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::Revision(3)),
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
        assert!(matches!(
            erase_no_submit(&wallet, c.id(), &[1]).await.unwrap(),
            DocumentEraseOutcome::NotSubmitted {
                reason: DocumentEraseNotSubmittedReason::PreflightUnavailable,
                ..
            }
        ));
        assert_eq!(
            history_reads(&mut control, &c, DocumentHistoryFilter::StartAtTime(0)).await,
            1
        );
        assert_eq!(
            history_reads(&mut control, &c, DocumentHistoryFilter::Revision(3)).await,
            1
        );
    }

    #[tokio::test]
    async fn should_refuse_ineligible_types_check_owner_locks_gate_and_key_fallback() {
        // 1. Contested & non-erasable document types refused before history reads
        let pv = PlatformVersion::latest();
        let config = DataContractConfig::default_for_version(pv).unwrap();
        let contested = DocumentType::try_from_schema(
            Identifier::from([1; 32]), 1, config.version(), "note",
            platform_value!({
                "type": "object", "documentsKeepHistory": true, "documentsMutable": false,
                "canBeDeleted": true, "canBeErased": true,
                "indices": [{
                    "name": "byMessage", "properties": [{"message": "asc"}], "unique": true,
                    "contested": { "fieldMatches": [{"field": "message", "regexPattern": "^[a-z]{3,10}$"}], "resolution": 0 }
                }],
                "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}},
                "required": ["message"], "additionalProperties": false
            }),
            None, &Default::default(), &config, false, &mut vec![], pv,
        ).unwrap();
        assert!(validate_erasable_type(&contested).is_err());

        for keeps_history in [false, true] {
            let c = DataContractFactory::new(pv.protocol_version).unwrap()
                .create_with_value_config(
                    Identifier::from([1; 32]), 1,
                    platform_value!({
                        "note": {
                            "type": "object", "documentsKeepHistory": keeps_history, "canBeErased": false,
                            "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                            "additionalProperties": false
                        }
                    }),
                    None, None,
                ).unwrap().data_contract_owned();
            let sdk = mock_sdk_with_contract(&c).await;
            let mut control = sdk.clone();
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            assert!(matches!(
                erase_no_submit(&wallet, c.id(), &[]).await,
                Err(PlatformWalletError::InvalidIdentityData(_))
            ));
            assert_eq!(
                history_reads(&mut control, &c, DocumentHistoryFilter::StartAtTime(0)).await,
                0
            );
        }

        // 2. Submit Deleted only for newest owner + release wallet lock before signer
        let c = contract();
        for no_key in [false, true] {
            let mut sdk = mock_sdk_with_contract(&c).await;
            sdk.mock()
                .expect_fetch(
                    history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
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
                    history_query(&c, DocumentHistoryFilter::Revision(3)),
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
                let err = wallet
                    .identity()
                    .erase_and_observe_with_submit(
                        &Identifier::default(),
                        &c.id(),
                        "note",
                        &Identifier::from([2; 32]),
                        &SigningAttempts::new(&signer),
                        |_, _| async { panic!("must not submit") },
                    )
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains(SIGNER_KEY_UNAVAILABLE_PREFIX));
            } else {
                let outcome = wallet
                    .identity()
                    .erase_and_observe_with_submit(
                        &Identifier::default(),
                        &c.id(),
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

        // 3. Concurrency gate & release on cancel
        let (wallet, c) = erasing_wallet().await;
        let (submitter, cid, did) = (Identifier::default(), c.id(), Identifier::from([2; 32]));
        let signer = available(&[1]);
        let first_attempts = SigningAttempts::new(&signer);
        let entered = tokio::sync::Notify::new();
        let mut first = Box::pin(wallet.identity().erase_and_observe_with_submit(
            &submitter,
            &cid,
            "note",
            &did,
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
        assert!(matches!(
            erase_no_submit(&wallet, cid, &[1]).await,
            Err(PlatformWalletError::DocumentEraseBusy)
        ));
        drop(first);
        let calls = AtomicUsize::new(0);
        let outcome = wallet
            .identity()
            .erase_and_observe_with_submit(
                &submitter,
                &cid,
                "note",
                &did,
                &SigningAttempts::new(&signer),
                |_, _| async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(outcome, DocumentEraseOutcome::Submitted { .. }));

        // 4. Fallback to next usable key & skip disabled key on retry
        let (wallet, c) = erasing_wallet().await;
        let mut sdk = (*wallet.identity().sdk).clone();
        sdk.mock()
            .expect_fetch(
                (Identifier::default(), c.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .erase_document_and_observe_with_signer(
                &Identifier::default(),
                &c.id(),
                "note",
                &did,
                &signer,
            )
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &err);

        let c = contract();
        let mut sdk = mock_sdk_with_contract(&c).await;
        sdk.mock()
            .expect_fetch(
                history_query(&c, DocumentHistoryFilter::StartAtTime(0)),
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
                (Identifier::default(), c.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;
        let err = wallet
            .identity()
            .erase_document_and_observe_with_signer(
                &Identifier::default(),
                &c.id(),
                "note",
                &did,
                &signer,
            )
            .await
            .unwrap_err();
        assert_eq!(*lock_unpoisoned(&signer.asked), vec![1, 3], "{err:?}");
        assert!(
            format!("{err:?}").contains("BroadcastStateTransitionRequest"),
            "{err:?}"
        );
    }
}
