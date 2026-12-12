//! DPNS name registration, resolution, search, and contest queries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dash_sdk::platform::dpns_usernames::DpnsUsername;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::voting::vote_info_storage::contested_document_vote_poll_winner_info::ContestedDocumentVotePollWinnerInfo;

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::util::now_ms;
use crate::wallet::identity::types::key_storage::{DpnsFetch, DpnsNameInfo};

use super::document::{check_document_signing_key, document_signing_key};
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;
use super::{IdentityWallet, DPNS_USERNAMES_MAX_PAGES, DPNS_USERNAMES_PAGE_LIMIT};

fn dpns_registration_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    dpns_contract_id: Identifier,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    document_signing_key(
        identity,
        signer,
        requirement,
        dpns_registration_scope(dpns_contract_id),
        stopped,
    )
}

fn check_dpns_registration_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    dpns_contract_id: Identifier,
) -> Result<(), dash_sdk::Error> {
    check_document_signing_key(
        key,
        signer,
        requirement,
        dpns_registration_scope(dpns_contract_id),
    )
}

/// Registration writes `preorder` and then `domain`, so its key must cover both types.
fn dpns_registration_scope(dpns_contract_id: Identifier) -> SigningScope<'static> {
    SigningScope::DocumentTypes {
        contract_id: dpns_contract_id,
        document_type_names: &["preorder", "domain"],
    }
}

/// Ephemeral snapshot of a DPNS contest's vote state (not cached on `ManagedIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContestVoteState {
    pub label: String,
    pub end_time_ms: u64,
    pub contenders: Vec<ContestContender>,
    pub abstain_votes: u32,
    pub lock_votes: u32,
    pub winner: ContestWinner,
}

/// One contender's summary within a [`ContestVoteState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContestContender {
    pub identity_id: Identifier,
    pub vote_tally: u32,
}

/// Contest resolution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContestWinner {
    #[default]
    None,
    WonByIdentity(Identifier),
    Locked,
}

fn dpns_registration_failure(
    error: dash_sdk::Error,
    name: &str,
    preorder_placed: bool,
) -> PlatformWalletError {
    let error = preserve_signer_key_unavailable_or(error, |e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to register DPNS name '{name}': {e}"
        ))
    });
    if preorder_placed {
        error.after_dispatch()
    } else {
        error
    }
}

impl IdentityWallet {
    /// Register a DPNS name using an externally-provided identity, key, and signer.
    pub async fn register_name_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: Identity,
        name: &str,
        identity_public_key: IdentityPublicKey,
        contest_fund: Option<Credits>,
        signer: S,
    ) -> Result<String, dash_sdk::Error> {
        let registration = self
            .sdk
            .prepare_dpns_name_registration(name, identity.id())
            .await?;
        check_dpns_registration_signing_key(
            &identity_public_key,
            &signer,
            registration.signing_security_level_requirement(),
            registration.dpns_contract_id(),
        )?;
        let (result, _owner_balance, _metadata) = self
            .sdk
            .submit_dpns_name_registration(
                registration,
                identity_public_key,
                &signer,
                None,
                contest_fund,
            )
            .await?;
        Ok(result.full_domain_name)
    }

    /// Register a DPNS name for a managed identity using an external signer.
    pub async fn register_name_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        name: &str,
        contest_fund: Option<Credits>,
        signer: &S,
    ) -> Result<String, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.read_managed(identity_id, |_| ()).await?;

        let registration = self
            .sdk
            .prepare_dpns_name_registration(name, *identity_id)
            .await
            .map_err(|e| dpns_registration_failure(e, name, false).before_dispatch())?;
        let requirement = registration.signing_security_level_requirement();
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self
                .read_managed_if_current_generation(identity_id, |m| m.identity.clone())
                .await?;
            dpns_registration_signing_key(
                &identity,
                &attempts,
                requirement,
                registration.dpns_contract_id(),
                &self.sdk.stopped_key_types(),
            )?
            .cloned()
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: requirement.document_signing_levels(),
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: "a DPNS name registration".to_string(),
            })
        };
        let auth_key = select_signing_key().await?;
        let preorder_placed = Arc::new(AtomicBool::new(false));

        let (registration, attempts_ref, preorder_placed_ref) =
            (&registration, &attempts, &preorder_placed);
        let (result, owner_balance, metadata) = attempts
            .sign_with_a_usable_key_after(auth_key, select_signing_key, |auth_key| {
                let placed = Arc::clone(preorder_placed_ref);
                async move {
                    self.sdk
                        .submit_dpns_name_registration(
                            registration.clone(),
                            auth_key,
                            attempts_ref,
                            Some(Box::new(move |_| {
                                placed.store(true, Ordering::Relaxed);
                            })),
                            contest_fund,
                        )
                        .await
                        .map_err(|e| {
                            dpns_registration_failure(
                                e,
                                name,
                                preorder_placed_ref.load(Ordering::Relaxed),
                            )
                        })
                }
            })
            .await?;
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;

        let acquired_at = Some(now_ms()).filter(|&t| t > 0);
        let label_to_store = name.to_string();
        let _ = self
            .write_wallet_info(|info| {
                if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                    if !managed.dpns_names.iter().any(|n| n.label == label_to_store) {
                        managed.add_dpns_name(
                            DpnsNameInfo {
                                label: label_to_store,
                                acquired_at,
                            },
                            &self.persister,
                        );
                    }
                }
            })
            .await;

        Ok(result.full_domain_name)
    }

    /// Resolve a DPNS name ("alice" or "alice.dash") to an identity id.
    pub async fn resolve_name(
        &self,
        name: &str,
    ) -> Result<Option<Identifier>, PlatformWalletError> {
        self.sdk.resolve_dpns_name(name).await.map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to resolve DPNS name '{name}': {e}"
            ))
        })
    }

    /// Page through all DPNS usernames owned by `identity_id`.
    pub(super) async fn fetch_owned_dpns_names(
        &self,
        identity_id: Identifier,
        acquired_at: Option<u64>,
    ) -> Result<(Vec<DpnsNameInfo>, DpnsFetch), dash_sdk::Error> {
        let (usernames, complete) = self
            .sdk
            .get_all_dpns_usernames_by_identity(
                identity_id,
                DPNS_USERNAMES_PAGE_LIMIT,
                DPNS_USERNAMES_MAX_PAGES,
            )
            .await?;
        let names = usernames
            .into_iter()
            .map(|u| DpnsNameInfo {
                label: u.label,
                acquired_at,
            })
            .collect();
        Ok((
            names,
            if complete {
                DpnsFetch::Complete
            } else {
                DpnsFetch::Partial
            },
        ))
    }

    /// Fetch DPNS usernames for `identity_id` and reconcile local cache + persister.
    pub async fn sync_dpns_names(
        &self,
        identity_id: &Identifier,
    ) -> Result<u32, PlatformWalletError> {
        let acquired_at = Some(now_ms()).filter(|&t| t > 0);
        let (names, fetch) = self
            .fetch_owned_dpns_names(*identity_id, acquired_at)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch DPNS usernames for identity {identity_id}: {e}",
                ))
            })?;
        let added = self
            .write_wallet_info(|info| {
                info.identity_manager
                    .managed_identity_mut(identity_id)
                    .map(|m| m.apply_fetched_dpns_names(names, fetch, &self.persister))
                    .unwrap_or(0)
            })
            .await
            .unwrap_or(0);
        Ok(added)
    }

    /// Fetch non-resolved DPNS contests for `identity_id` and replace the local list.
    pub async fn sync_contested_dpns_names(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<String>, PlatformWalletError> {
        let contests = self
            .sdk
            .get_non_resolved_dpns_contests_for_identity(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contested DPNS names for identity {identity_id}: {e}",
                ))
            })?;
        let labels: Vec<String> = contests.keys().cloned().collect();
        let _ = self
            .write_wallet_info(|info| {
                if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                    managed.set_contested_dpns_names(labels.clone(), &self.persister);
                }
            })
            .await;
        Ok(labels)
    }

    /// Fetch the live vote state for a contested DPNS label `identity_id` contends for.
    pub async fn contest_vote_state(
        &self,
        identity_id: &Identifier,
        label: &str,
    ) -> Result<Option<ContestVoteState>, PlatformWalletError> {
        let contests = self
            .sdk
            .get_non_resolved_dpns_contests_for_identity(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contest vote state for identity {identity_id}, label {label:?}: {e}",
                ))
            })?;
        let Some(contest_info) = contests.get(label) else {
            return Ok(None);
        };
        let contenders = contest_info
            .contenders
            .contenders
            .iter()
            .map(|(id, c)| ContestContender {
                identity_id: *id,
                vote_tally: c.vote_tally().unwrap_or(0),
            })
            .collect();
        let winner = match &contest_info.contenders.winner {
            Some((ContestedDocumentVotePollWinnerInfo::WonByIdentity(id), _)) => {
                ContestWinner::WonByIdentity(*id)
            }
            Some((ContestedDocumentVotePollWinnerInfo::Locked, _)) => ContestWinner::Locked,
            Some((ContestedDocumentVotePollWinnerInfo::NoWinner, _)) | None => ContestWinner::None,
        };
        Ok(Some(ContestVoteState {
            label: label.to_string(),
            end_time_ms: contest_info.end_time,
            contenders,
            abstain_votes: contest_info.contenders.abstain_vote_tally.unwrap_or(0),
            lock_votes: contest_info.contenders.lock_vote_tally.unwrap_or(0),
            winner,
        }))
    }

    /// Search for DPNS names by prefix.
    pub async fn search_names(
        &self,
        prefix: &str,
        limit: Option<u32>,
    ) -> Result<Vec<DpnsUsername>, PlatformWalletError> {
        self.sdk
            .search_dpns_names(prefix, limit)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to search DPNS names with prefix '{prefix}': {e}"
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
    use dash_sdk::platform::documents::document_query::DocumentQuery;
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
    use dashcore::hashes::sha256d;
    use dpp::consensus::signature::SignatureError;
    use dpp::contract_group::ContractGroupMember;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::{Document, DocumentV0, DocumentV0Getters};
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::KeyType;
    use dpp::platform_value::Value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
    use dpp::ProtocolError;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::util::lock_unpoisoned;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PaymentDelivery;

    use super::super::key_selection::tests::{bound_key, identity, key, signature_refusal_of};
    use super::super::key_selection::SigningBoundsCheck;
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_and_signer_disabling_key_2,
        wallet_with_identity_on, wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
    };
    use super::*;

    fn bundled_dpns() -> DataContract {
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap()
    }

    fn dpns_with_critical_domain() -> DataContract {
        let pv = PlatformVersion::latest();
        let mut format =
            DataContractInSerializationFormat::try_from_platform_versioned(bundled_dpns(), pv)
                .unwrap()
                .into_schema_form();
        for doc_type in ["domain", "tombstone"] {
            format
                .document_schemas_mut()
                .unwrap()
                .get_mut(doc_type)
                .unwrap()
                .set_value(
                    "signatureSecurityLevelRequirement",
                    Value::U8(SecurityLevel::CRITICAL as u8),
                )
                .unwrap();
        }
        DataContract::try_from_platform_versioned(format, true, &mut vec![], pv).unwrap()
    }

    async fn sdk_storing_dpns(dpns: &DataContract) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(dpns.id(), Some(dpns.clone()))
            .await
            .unwrap();
        sdk
    }

    async fn registration_sdk(pending_preorder: bool) -> dash_sdk::Sdk {
        let contract = bundled_dpns();
        let mut sdk = sdk_storing_dpns(&contract).await;
        let owner = Identifier::default();
        let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
        let mut documents = Documents::new();
        if pending_preorder {
            let pending = Document::V0(DocumentV0 {
                id: Identifier::new([7u8; 32]),
                owner_id: owner,
                properties: BTreeMap::from([("nameHash".to_string(), name_hash.clone())]),
                ..Default::default()
            });
            documents.insert(pending.id(), Some(pending));
        }
        let dpns_id = contract.id();
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: Arc::new(contract),
            document_type_name: "preorder".to_string(),
            where_clauses: vec![
                WhereClause {
                    field: "$ownerId".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(owner.to_buffer()),
                },
                WhereClause {
                    field: "nameHash".to_string(),
                    operator: WhereOperator::Equal,
                    value: name_hash,
                },
            ],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: 1,
            offset: None,
            start: None,
        };
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
            .await
            .unwrap();
        sdk
    }

    #[test]
    fn should_check_dpns_registration_scope_bounds_and_failure_classification() {
        let dpns = SystemDataContract::DPNS.id();
        let group_id = Identifier::from([0x77; 32]);
        let group_bound = bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group_id }),
        );
        assert_eq!(
            dpns_registration_scope(dpns).bounds_check(&group_bound),
            SigningBoundsCheck::RequiresContractGroupMemberships {
                contract_group_id: group_id,
                contract_id: dpns,
                members: vec![
                    ContractGroupMember::DocumentType("preorder".to_string()),
                    ContractGroupMember::DocumentType("domain".to_string()),
                ],
            }
        );

        let id = identity(vec![
            key(0, SecurityLevel::MASTER),
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: dpns,
                    document_type_name: "domain".to_string(),
                }),
            ),
            bound_key(
                2,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContract { id: dpns }),
            ),
        ]);
        assert_eq!(
            dpns_registration_signing_key(
                &id,
                &KeyFilter(|_| true),
                SecurityLevel::HIGH,
                dpns,
                &StoppedKeyTypes::none()
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );

        let unavailable = dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key for the domain"
        )));
        let before = dpns_registration_failure(unavailable, "alice", false);
        assert_eq!(before.payment_delivery(), PaymentDelivery::NotSent);
        let unavailable2 = dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key for the domain"
        )));
        let after = dpns_registration_failure(unavailable2, "alice", true);
        assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!after.is_retryable());
        assert!(matches!(
            after.dispatched_source(),
            PlatformWalletError::Sdk(_)
        ));
        assert_eq!(after.to_string(), before.to_string());
        assert!(matches!(
            dpns_registration_failure(dash_sdk::Error::Generic("transport".into()), "alice", false),
            PlatformWalletError::InvalidIdentityData(_)
        ));
    }

    #[tokio::test]
    async fn should_validate_dpns_registration_keys_and_contract_fetch_errors() {
        let id = identity(vec![key(0, SecurityLevel::MASTER)]);
        let w = wallet_with_identity_on(sdk_storing_dpns(&bundled_dpns()).await, id.clone()).await;
        let reg = |k| {
            w.identity().register_name_with_signer(
                id.clone(),
                "alice",
                k,
                None,
                KeyFilter(|_| true),
            )
        };
        let bound_dom = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: SystemDataContract::DPNS.id(),
                document_type_name: "domain".into(),
            }),
        );
        assert!(matches!(
            signature_refusal_of(&reg(bound_dom).await.unwrap_err()),
            Some(SignatureError::ContractBoundedKeyOutOfBoundsError(_))
        ));
        assert!(matches!(
            signature_refusal_of(&reg(key(0, SecurityLevel::MASTER)).await.unwrap_err()),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ));
        let mut h160 = key(2, SecurityLevel::HIGH);
        h160.set_key_type(KeyType::ECDSA_HASH160);
        assert!(matches!(
            reg(h160).await.unwrap_err(),
            dash_sdk::Error::DapiClientError(_)
        ));

        // CRITICAL contract refuses HIGH key explicitly & automatically
        let w = wallet_with_identity_on(
            sdk_storing_dpns(&dpns_with_critical_domain()).await,
            id.clone(),
        )
        .await;
        assert!(matches!(
            signature_refusal_of(
                &w.identity()
                    .register_name_with_signer(
                        id,
                        "alice",
                        key(1, SecurityLevel::HIGH),
                        None,
                        KeyFilter(|_| true)
                    )
                    .await
                    .unwrap_err()
            ),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ));
        let w = wallet_with_identity_on(
            sdk_storing_dpns(&dpns_with_critical_domain()).await,
            identity(vec![
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::HIGH),
            ]),
        )
        .await;
        let err = w
            .identity()
            .register_name_with_external_signer(
                &Identifier::from([1; 32]),
                "alice",
                None,
                &KeyFilter(|_| true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::NoUsableSigningKey { security_levels, .. } if *security_levels == SecurityLevel::CRITICAL.document_signing_levels())
        );

        // Failed DPNS contract fetch is NotSent
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let w = wallet_with_identity_on(
            sdk,
            identity(vec![
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::HIGH),
            ]),
        )
        .await;
        let err = w
            .identity()
            .register_name_with_external_signer(
                &Identifier::from([1; 32]),
                "alice",
                None,
                &KeyFilter(|_| true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ) && err.payment_delivery() == PaymentDelivery::NotSent
        );
    }

    #[tokio::test]
    async fn should_fallback_to_next_key_on_fresh_dpns_preorder_registration() {
        let owner = Identifier::default();

        // Fresh preorder fallback to key 2; disabled key 2 -> key 3
        let w = wallet_with_signing_keys_on(
            registration_sdk(false).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let s = MismatchedStoredKeys::new(&[1]);
        assert_sent_once_with_the_next_key(
            &s,
            &[1],
            2,
            &w.identity()
                .register_name_with_external_signer(&owner, "abc2025", None, &s)
                .await
                .unwrap_err(),
        );

        let (w, s) = wallet_and_signer_disabling_key_2(registration_sdk(false).await).await;
        let err = w
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &s)
            .await
            .unwrap_err();
        assert_eq!(*lock_unpoisoned(&s.asked), vec![1, 3]);
        assert!(format!("{err:?}").contains("BroadcastStateTransitionRequest"));
    }

    #[tokio::test]
    async fn should_resume_pending_dpns_preorder_and_classify_unavailable_signer() {
        // Pending preorder + unavailable signer -> MaybeSent, non-retryable
        let owner = Identifier::default();
        let keyless = ScriptedIdentitySigner::fixed().with_sign(|_, _| {
            Err(ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key for the domain"
            )))
        });
        let w = wallet_with_signing_keys_on(
            registration_sdk(true).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let err = w
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &keyless)
            .await
            .unwrap_err();
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(m))) if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
        );
        assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!err.is_retryable());

        // Pending preorder reveals domain with key 2
        let w = wallet_with_signing_keys_on(
            registration_sdk(true).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let s = MismatchedStoredKeys::new(&[1]);
        let err = w
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &s)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&s, &[1], 2, &err);
        let listed = |word: &[u8]| {
            word.iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let sent = format!("{err:?}");
        assert!(sent.contains(&listed(b"domain")) && !sent.contains(&listed(b"preorder")));
        assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}
