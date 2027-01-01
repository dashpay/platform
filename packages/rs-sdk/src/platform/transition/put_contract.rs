use std::collections::BTreeMap;

use crate::{Error, Sdk};

use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::validate_private_document_entry_size;
use dpp::data_contract::DataContract;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, PartialIdentity, SecurityLevel};
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::StateTransition;

use super::broadcast::TypedWaitResult;
use super::fee_shares::fee_shares_requirement;
use super::validation::ensure_valid_state_transition_structure;
use super::waitable::Waitable;

/// The security levels of the AUTHENTICATION keys that sign a data contract create.
pub const CONTRACT_CREATE_SIGNING_LEVELS: [SecurityLevel; 2] =
    [SecurityLevel::CRITICAL, SecurityLevel::HIGH];

/// The security levels of the AUTHENTICATION keys that sign a data contract update.
pub const CONTRACT_UPDATE_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// Refuses `data_contract` when one of its private document types takes entries too small for
/// its largest payload in the standard private document envelope, or has a property with no
/// largest value. Platform registers such a type, since it never reads an entry, but no full
/// entry fits it and its entry size can never change, so the SDK refuses it before signing.
///
/// For an update, `stored_contract` is the contract as Platform holds it: a type it already
/// holds with the same properties is not checked, since the update does not change what its
/// entries carry, so an update is never refused for a type registered before it.
pub fn ensure_private_document_entries_fit(
    data_contract: &DataContract,
    stored_contract: Option<&DataContract>,
) -> Result<(), Error> {
    for (name, document_type) in data_contract.document_types() {
        let unchanged = stored_contract
            .and_then(|stored| stored.document_types().get(name))
            .is_some_and(|stored_type| stored_type.properties() == document_type.properties());
        if !unchanged {
            validate_private_document_entry_size(document_type.as_ref())?;
        }
    }
    Ok(())
}

/// [`ensure_private_document_entries_fit`] for an update of `data_contract`, against the contract
/// as Platform holds it. It fetches that only when `data_contract` declares a private document
/// type, the one case with anything to check.
pub async fn ensure_private_document_entries_fit_on_update(
    sdk: &Sdk,
    data_contract: &DataContract,
) -> Result<(), Error> {
    let declares_private_types = data_contract
        .document_types()
        .values()
        .any(|document_type| document_type.private_document().is_some());
    if !declares_private_types {
        return Ok(());
    }
    let stored_contract = DataContract::fetch(sdk, data_contract.id()).await?;
    ensure_private_document_entries_fit(data_contract, stored_contract.as_ref())
}

#[async_trait::async_trait]
/// A trait for putting a contract to platform
pub trait PutContract<S: Signer<IdentityPublicKey>>: Waitable {
    /// Puts a contract on platform
    /// Setting settings to `None` sets default connection behavior
    async fn put_to_platform(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    /// Puts a contract on platform and waits for the confirmation proof
    async fn put_to_platform_and_wait_for_response(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<DataContract, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> PutContract<S> for DataContract {
    async fn put_to_platform(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        // response is empty for a broadcast, result comes from the stream wait for state transition result
        sdk.sign_and_broadcast(settings, || {
            prepare_contract_state_transition(
                self,
                sdk,
                identity_public_key.clone(),
                signer,
                settings,
            )
        })
        .await
    }

    async fn put_to_platform_and_wait_for_response(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<DataContract, Error> {
        self.put_to_platform_and_wait_for_response_with_wait_result(
            sdk,
            identity_public_key,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// The [`PutContract`] write that returns the stored contract with what its wait established.
#[async_trait::async_trait]
pub trait PutContractWithWaitResult<S: Signer<IdentityPublicKey>>: PutContract<S> {
    /// [`PutContract::put_to_platform_and_wait_for_response`] that returns the contract with the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    async fn put_to_platform_and_wait_for_response_with_wait_result(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<DataContract>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> PutContractWithWaitResult<S> for DataContract {
    async fn put_to_platform_and_wait_for_response_with_wait_result(
        &self,
        sdk: &Sdk,
        identity_public_key: IdentityPublicKey,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<DataContract>, Error> {
        sdk.sign_and_wait(
            StateTransitionProofGuarantee::AffectedState,
            settings,
            || {
                prepare_contract_state_transition(
                    self,
                    sdk,
                    identity_public_key.clone(),
                    signer,
                    settings,
                )
            },
        )
        .await
    }
}

/// Construct and sign once; dispatch is chosen by the calling API.
async fn prepare_contract_state_transition<S: Signer<IdentityPublicKey>>(
    contract: &DataContract,
    sdk: &Sdk,
    identity_public_key: IdentityPublicKey,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<StateTransition, Error> {
    ensure_private_document_entries_fit(contract, None)?;
    // A config that declares fee shares is taken by nodes from protocol version 16. An SDK
    // seeded or pinned at that version builds one whatever the network runs, so the network
    // is shown to run it before a nonce is taken and the contract is signed.
    if contract.config().fee_shares().is_some() {
        sdk.establish_protocol_requirement(
            fee_shares_requirement(),
            settings.map(|settings| settings.request_settings),
        )
        .await?;
    }

    let key_id = identity_public_key.id();

    let partial_identity = PartialIdentity {
        id: contract.owner_id(),
        loaded_public_keys: BTreeMap::from([(key_id, identity_public_key)]),
        balance: None,
        revision: None,
        not_found_public_keys: Default::default(),
    };
    let partial_identity = &partial_identity;
    sdk.sign_with_identity_nonce(
        contract.owner_id(),
        settings,
        |new_identity_nonce| async move {
            let transition = DataContractCreateTransition::new_from_data_contract(
                contract.clone(),
                new_identity_nonce,
                partial_identity,
                key_id,
                signer,
                sdk.version(),
                None,
            )
            .await?;
            ensure_valid_state_transition_structure(&transition, sdk.version())?;
            Ok(transition)
        },
    )
    .await
}

#[cfg(all(test, feature = "mocks"))]
mod submission_tests {
    use super::*;
    use crate::platform::transition::broadcast::transition_protocol_requirement;
    use crate::sdk::put_test_support::{
        assert_answered_wait, assert_refused_with_receipt, entries_before, expect_executed,
        expect_refused, verify_receipts_of_test_quorum, PutFixture, StateBefore,
    };
    use dapi_grpc::tonic::Status;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
    use dpp::state_transition::proof_result::{
        EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use drive::drive::RootTree;
    use std::sync::atomic::Ordering;

    /// A contract whose config declares fee shares is taken by nodes from protocol version
    /// 16. An SDK seeded at that version builds it whatever the network runs, so the network
    /// is asked first: on a network a verified answer shows below 16 the create is refused
    /// with the structured activation error, before a nonce is taken or anything is signed,
    /// and it is signed once the network runs 16. A contract that declares none asks nothing.
    #[tokio::test]
    async fn should_show_the_network_runs_protocol_version_16_before_signing_a_fee_share_declaration(
    ) {
        let declaring = |fixture: &PutFixture| {
            let mut contract = fixture.contract.clone();
            let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
                total: 1_000_000,
                locked_until: None,
                allocations: vec![ContractFeeShareAllocation {
                    identity: contract.owner_id(),
                    shares: 1_000_000,
                    release: None,
                }],
            });
            contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
            contract
        };

        let mut fixture = PutFixture::new().await;
        fixture.sdk = fixture.sdk.with_protocol_gate_enforced();
        fixture.sdk.mock_verified_protocol_version(15).unwrap();
        let contract = declaring(&fixture);
        let prepare = |contract: DataContract, fixture: PutFixture| async move {
            let prepared = prepare_contract_state_transition(
                &contract,
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await;
            (prepared, fixture)
        };

        let (refused, fixture) = prepare(contract.clone(), fixture).await;
        let error = refused.expect_err("expected the declaration to be refused");
        assert!(
            matches!(
                &error,
                Error::ProtocolVersionNotActive {
                    required: 16,
                    network: 15,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(fixture.signer.0.load(Ordering::SeqCst), 0);

        // The same network takes a contract without fee shares.
        let (plain, fixture) = prepare(fixture.contract.clone(), fixture).await;
        plain.expect("expected a contract without fee shares to be signed");
        assert_eq!(fixture.signer.0.load(Ordering::SeqCst), 1);

        // Once the network runs protocol version 16 the declaration is signed, and the
        // broadcast names the same requirement.
        fixture.sdk.mock_verified_protocol_version(16).unwrap();
        let (signed, _) = prepare(contract, fixture).await;
        let signed = signed.expect("expected the declaration to be signed");
        assert_eq!(
            transition_protocol_requirement(&signed),
            Some(fee_shares_requirement())
        );
    }

    #[tokio::test]
    async fn should_wait_for_original_signed_transition_after_ambiguous_submission() {
        for (status, expected_waits) in [
            (Status::unavailable("acknowledgement lost"), 1),
            (Status::already_exists("tx already exists in cache"), 1),
            (
                Status::resource_exhausted("broadcasting state transition is timed out"),
                1,
            ),
            (Status::resource_exhausted("mempool is full"), 0),
        ] {
            let mut fixture = PutFixture::new().await;
            let prepared = prepare_contract_state_transition(
                &fixture.contract,
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .unwrap();
            let requests = fixture.expect_submission(&prepared, status).await;
            let result = fixture
                .contract
                .put_to_platform_and_wait_for_response(
                    &fixture.sdk,
                    fixture.key.clone(),
                    &fixture.signer,
                    PutFixture::settings(),
                )
                .await
                .map(|_| ());
            fixture
                .assert_calls(&requests, expected_waits, result)
                .await;
        }
    }

    #[tokio::test]
    async fn should_preserve_plain_broadcast_error_without_waiting() {
        let mut fixture = PutFixture::new().await;
        let prepared = prepare_contract_state_transition(
            &fixture.contract,
            &fixture.sdk,
            fixture.key.clone(),
            &fixture.signer,
            PutFixture::settings(),
        )
        .await
        .unwrap();
        let requests = fixture
            .expect_submission(&prepared, Status::unavailable("acknowledgement lost"))
            .await;
        let result = fixture
            .contract
            .put_to_platform(
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .map(|_| ());
        fixture.assert_calls(&requests, 0, result).await;
    }

    /// What the proof of the state before the create's block holds, as the reader reads a
    /// contract create's keys: the contract's key under the contracts tree, which the reader
    /// names `Other`, absent; and the owner's balance.
    fn no_contract_before(contract: &DataContract) -> StateBefore {
        StateBefore::with_owner_balance(StateTransitionProofResult::VerifiedStateEntries(vec![
            StateEntry {
                key: StateKey::Other {
                    path: vec![vec![RootTree::DataContractDocuments as u8]],
                    key: contract.id().to_vec(),
                },
                state: EntryState::Absent,
            },
        ]))
    }

    /// A fixture whose create of its contract is answered as a node that executed it answers
    /// ([`expect_executed`]), carrying the state before the block when `with_state_before`.
    async fn answered_create(with_state_before: bool) -> PutFixture {
        let mut fixture = PutFixture::new().await;
        let prepared = prepare_contract_state_transition(
            &fixture.contract,
            &fixture.sdk,
            fixture.key.clone(),
            &fixture.signer,
            PutFixture::settings(),
        )
        .await
        .expect("the create is prepared");
        // A fresh nonce cache, so that the put prepares the same bytes again
        fixture.sdk = PutFixture::new().await.sdk;
        verify_receipts_of_test_quorum(&fixture.sdk);
        expect_executed(
            &mut fixture.sdk,
            &prepared,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedDataContract(fixture.contract.clone()),
            ),
            with_state_before.then(|| no_contract_before(&fixture.contract)),
        )
        .await;
        fixture
    }

    #[tokio::test]
    async fn should_return_the_created_contract_with_the_state_before_its_block() {
        let fixture = answered_create(true).await;
        let waited = fixture
            .contract
            .put_to_platform_and_wait_for_response_with_wait_result(
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the create is confirmed");
        let fixture = answered_create(true).await;
        let plain = fixture
            .contract
            .put_to_platform_and_wait_for_response(
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the create is confirmed");

        assert_eq!(waited.value, plain);
        assert_eq!(waited.value, fixture.contract);
        assert_answered_wait(&waited, Some(no_contract_before(&fixture.contract)));
        // The contract's key, absent before the create's block, read through the typed result
        assert!(
            matches!(
                entries_before(&waited),
                [StateEntry {
                    state: EntryState::Absent,
                    ..
                }]
            ),
            "{:?}",
            entries_before(&waited)
        );
    }

    #[tokio::test]
    async fn should_report_no_state_before_the_block_of_a_contract_create_when_the_answer_has_none()
    {
        let fixture = answered_create(false).await;
        let waited = fixture
            .contract
            .put_to_platform_and_wait_for_response_with_wait_result(
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the create is confirmed");

        assert_eq!(waited.value, fixture.contract);
        assert_answered_wait(&waited, None);
    }

    /// A contract create is among the kinds whose paid refusal settles: both the plain put and
    /// its `_with_wait_result` twin end with Platform's refusal, carrying the receipt of it, the
    /// block and the fee it charged.
    #[tokio::test]
    async fn should_return_the_receipt_of_a_refused_contract_create_with_platforms_refusal() {
        for with_wait_result in [true, false] {
            let mut fixture = PutFixture::new().await;
            let prepared = prepare_contract_state_transition(
                &fixture.contract,
                &fixture.sdk,
                fixture.key.clone(),
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the create is prepared");
            // A fresh nonce cache, so that the put prepares the same bytes again
            fixture.sdk = PutFixture::new().await.sdk;
            verify_receipts_of_test_quorum(&fixture.sdk);
            expect_refused(&mut fixture.sdk, &prepared).await;
            let contract = &fixture.contract;
            let error = if with_wait_result {
                contract
                    .put_to_platform_and_wait_for_response_with_wait_result(
                        &fixture.sdk,
                        fixture.key.clone(),
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            } else {
                contract
                    .put_to_platform_and_wait_for_response(
                        &fixture.sdk,
                        fixture.key.clone(),
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            }
            .expect_err("the create is refused in its block");

            assert_refused_with_receipt(&error, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "mocks")]
    use crate::sdk::put_test_support::PutFixture;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::{platform_value, Identifier};
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    #[cfg(feature = "mocks")]
    use std::sync::atomic::Ordering;

    /// A contract with the private type `request` of `entry_size`-byte entries, whose largest
    /// payload is 8 + 69 = 77 bytes, so it needs 77 + 299 = 376; with `label`, an optional string
    /// of at most 20 bytes, 22 more.
    fn contract(entry_size: u32, label: bool) -> DataContract {
        let id = Identifier::from([7; 32]).to_string(Encoding::Base58);
        let owner_id = Identifier::from([8; 32]).to_string(Encoding::Base58);
        let mut properties = platform_value!({
            "reference": { "type": "integer", "position": 0 },
            "key": {
                "type": "array", "byteArray": true,
                "minItems": 69, "maxItems": 69, "position": 1
            }
        });
        if label {
            properties
                .set_value(
                    "label",
                    platform_value!({ "type": "string", "maxBytes": 20, "position": 2 }),
                )
                .expect("a map");
        }
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": id,
                "ownerId": owner_id,
                "version": 1,
                "documentSchemas": {
                    "request": {
                        "type": "object",
                        "private": { "entrySize": entry_size },
                        "documentsMutable": false,
                        "canBeDeleted": false,
                        "properties": properties,
                        "required": ["reference", "key"],
                        "additionalProperties": false
                    }
                }
            }),
            true,
            PlatformVersion::latest(),
        )
        .expect("the contract registers")
    }

    #[test]
    fn should_refuse_a_contract_whose_private_entries_cannot_hold_their_payload() {
        ensure_private_document_entries_fit(&contract(376, false), None)
            .expect("376 bytes hold the largest payload");
        match ensure_private_document_entries_fit(&contract(375, false), None) {
            Err(Error::Protocol(ProtocolError::PrivateDocumentEntrySizeTooSmall {
                document_type_name,
                entry_size,
                minimum_entry_size,
            })) => {
                assert_eq!(
                    (document_type_name.as_str(), entry_size, minimum_entry_size),
                    ("request", 375, 376)
                );
            }
            other => panic!("expected the entry size refusal, got {other:?}"),
        }
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_reject_undersized_entries_before_signing_in_both_submission_paths() {
        let fixture = PutFixture::new().await;
        let invalid_contract = contract(375, false);
        // No nonce expectation exists for this owner: validation must precede any fetch.
        for wait in [false, true] {
            let result = if wait {
                invalid_contract
                    .put_to_platform_and_wait_for_response(
                        &fixture.sdk,
                        fixture.key.clone(),
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            } else {
                invalid_contract
                    .put_to_platform(
                        &fixture.sdk,
                        fixture.key.clone(),
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            };
            assert!(matches!(
                result,
                Err(Error::Protocol(
                    ProtocolError::PrivateDocumentEntrySizeTooSmall { .. }
                ))
            ));
            assert_eq!(fixture.signer.0.load(Ordering::SeqCst), 0);
        }
    }

    /// An update checks the private types it adds or whose properties it changes, and leaves a
    /// type Platform already holds unchanged, even one too small, since the update does not
    /// change what its entries carry.
    #[test]
    fn should_check_only_the_private_types_an_update_adds_or_changes() {
        let stored = contract(375, false);
        ensure_private_document_entries_fit(&contract(375, false), Some(&stored))
            .expect("an unchanged type is not checked");
        assert!(matches!(
            ensure_private_document_entries_fit(&contract(375, true), Some(&stored),),
            Err(Error::Protocol(
                ProtocolError::PrivateDocumentEntrySizeTooSmall {
                    minimum_entry_size: 398,
                    ..
                }
            ))
        ));
        // A type the stored contract does not hold is new, and checked.
        let mut without_the_type = contract(4096, false);
        without_the_type.document_types_mut().clear();
        assert!(matches!(
            ensure_private_document_entries_fit(&contract(375, false), Some(&without_the_type),),
            Err(Error::Protocol(
                ProtocolError::PrivateDocumentEntrySizeTooSmall { .. }
            ))
        ));
    }

    /// A mock SDK at the latest protocol version, the first whose contracts declare private
    /// types.
    fn latest_mock_sdk() -> Sdk {
        crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK")
    }

    /// A contract holding only the public type `note`.
    fn public_contract() -> DataContract {
        let id = Identifier::from([7; 32]).to_string(Encoding::Base58);
        let owner_id = Identifier::from([8; 32]).to_string(Encoding::Base58);
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": id,
                "ownerId": owner_id,
                "version": 1,
                "documentSchemas": {
                    "note": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "maxLength": 63, "position": 0 }
                        },
                        "additionalProperties": false
                    }
                }
            }),
            true,
            PlatformVersion::latest(),
        )
        .expect("the contract registers")
    }

    /// An update declaring a private type is checked against the contract Platform holds,
    /// fetched: an unchanged undersized type passes, a changed one is refused, every type is new
    /// when Platform holds no such contract, and a fetch that fails stops the update. An update
    /// declaring no private type fetches nothing.
    #[tokio::test]
    async fn should_check_an_update_against_the_contract_platform_holds() {
        let stored = contract(375, false);
        let mut sdk = latest_mock_sdk();
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("an expectation");
        ensure_private_document_entries_fit_on_update(&sdk, &contract(375, false))
            .await
            .expect("an unchanged type is not checked");
        assert!(matches!(
            ensure_private_document_entries_fit_on_update(&sdk, &contract(375, true)).await,
            Err(Error::Protocol(
                ProtocolError::PrivateDocumentEntrySizeTooSmall {
                    minimum_entry_size: 398,
                    ..
                }
            ))
        ));

        let mut absent = latest_mock_sdk();
        absent
            .mock()
            .expect_fetch(stored.id(), None::<DataContract>)
            .await
            .expect("an expectation");
        assert!(matches!(
            ensure_private_document_entries_fit_on_update(&absent, &contract(375, false)).await,
            Err(Error::Protocol(
                ProtocolError::PrivateDocumentEntrySizeTooSmall { .. }
            ))
        ));

        // No expectation: the mock fails the fetch, and the update stops there.
        let failing = latest_mock_sdk();
        let error = ensure_private_document_entries_fit_on_update(&failing, &contract(376, false))
            .await
            .expect_err("the fetch fails");
        assert!(!matches!(error, Error::Protocol(_)), "{error:?}");
        ensure_private_document_entries_fit_on_update(&failing, &public_contract())
            .await
            .expect("a contract with no private type is not fetched");
    }
}
