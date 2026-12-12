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
mod tests;
