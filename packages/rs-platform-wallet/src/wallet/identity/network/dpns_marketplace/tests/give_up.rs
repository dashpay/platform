//! Tests for giving up a DPNS name (choices, preflight refusals, hold-when-signed,
//! durable forgetting, key fallback, and re-registration guards).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use dash_sdk::dapi_client::mock::MockResult;
use dash_sdk::dapi_client::transport::TransportRequest;
use dash_sdk::dapi_client::{DumpData, ExecutionResponse};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as WaitResult, Version as WaitVersion,
    WaitForStateTransitionResultResponseV0,
};
use dash_sdk::dapi_grpc::platform::v0::{
    BroadcastStateTransitionResponse, Proof, ResponseMetadata,
    WaitForStateTransitionResultResponse,
};
use dash_sdk::platform::dpns_usernames::normalize_dpns_label;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
use dash_sdk::{Sdk, SdkBuilder};
use dpp::address_funds::AddressWitness;
use dpp::data_contracts::SystemDataContract;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::BinaryData;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use crate::test_support::doubles::{ScriptedIdentitySigner, StaticContractProvider};
use crate::util::lock_unpoisoned;

use super::super::super::signing_key::tests::{
    assert_sent_once_with_the_next_key, KeyFilter, MismatchedStoredKeys,
};
use super::super::give_up::{DpnsGiveUpTarget, DpnsOperationGate, HoldWhenSigned};
use super::*;

const PLAIN_LABEL: &str = "Alice7";
const CONTESTED_LABEL: &str = "Alice";
const KEPT_LABEL: &str = "Keeper77";
const OWNER: [u8; 32] = [0xC1; 32];
const DOCUMENT: [u8; 32] = [0xC2; 32];
const STORED_NONCE: u64 = 4;

fn domain_document(label: &str, document_id: Identifier, owner: Identifier) -> Document {
    let properties = BTreeMap::from([
        ("label".to_string(), Value::Text(label.to_string())),
        (
            "normalizedLabel".to_string(),
            Value::Text(convert_to_homograph_safe_chars(label)),
        ),
        (
            "normalizedParentDomainName".to_string(),
            Value::Text(DPNS_PARENT_DOMAIN.to_string()),
        ),
    ]);
    Document::V0(DocumentV0 {
        id: document_id,
        owner_id: owner,
        properties,
        revision: Some(1),
        created_at: Some(1_700_000_000_000),
        ..Default::default()
    })
}

async fn sdk_holding(label: &str, domain: Option<Document>) -> Sdk {
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap(),
    );
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(StaticContractProvider::new().with_contract(Arc::clone(&contract)))
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.as_ref().clone()))
        .await
        .unwrap();
    let docs: Documents = domain.into_iter().map(|d| (d.id(), Some(d))).collect();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            domain_by_normalized_label_query(
                contract,
                convert_to_homograph_safe_chars(dpns_label(label)),
            ),
            Some(docs),
        )
        .await
        .unwrap();
    sdk
}

async fn sdk_holding_with_nonce(label: &str, owner: Identifier) -> Sdk {
    let mut sdk = sdk_holding(
        label,
        Some(domain_document(label, Identifier::from(DOCUMENT), owner)),
    )
    .await;
    sdk.mock()
        .expect_fetch(
            (owner, dpns_contract_id()),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    sdk
}

async fn wallet_holding_over(
    sdk: Sdk,
    labels: &[&str],
    mirror: MirrorPersister,
) -> (IdentityWallet, Arc<MirrorPersister>) {
    let mirror = Arc::new(mirror);
    let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), sdk).await;
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    owner.set_id(Identifier::from(OWNER));
    {
        let mut wm = wallet.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id).unwrap();
        info.identity_manager
            .add_identity(owner, 0, wallet.wallet_id, &wallet.persister)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&Identifier::from(OWNER))
            .unwrap()
            .set_dpns_names(
                labels
                    .iter()
                    .map(|l| DpnsNameInfo {
                        label: l.to_string(),
                        acquired_at: Some(1),
                    })
                    .collect(),
                &wallet.persister,
            );
    }
    (wallet, mirror)
}

async fn wallet_holding(sdk: Sdk, labels: &[&str]) -> (IdentityWallet, Arc<MirrorPersister>) {
    wallet_holding_over(sdk, labels, MirrorPersister::hydrated(Vec::new())).await
}

async fn wallet_with_name(
    label: &str,
    domain_owner: Identifier,
) -> (IdentityWallet, Arc<MirrorPersister>) {
    let sdk = sdk_holding(
        label,
        Some(domain_document(
            label,
            Identifier::from(DOCUMENT),
            domain_owner,
        )),
    )
    .await;
    wallet_holding(sdk, &[label, KEPT_LABEL]).await
}

fn plain_target(owner: Identifier) -> DpnsGiveUpTarget {
    let doc = domain_document(PLAIN_LABEL, Identifier::from(DOCUMENT), owner);
    DpnsGiveUpTarget {
        choices: DpnsNameGiveUpChoices {
            document_id: Identifier::from(DOCUMENT),
            label: PLAIN_LABEL.to_string(),
            can_delete: true,
            can_tombstone: true,
        },
        state: DpnsDomainState::from_document(&doc).unwrap(),
        domain: doc,
    }
}

fn owned_row(document_id: Identifier, owner: Identifier, label: &str) -> DpnsNameStateEntry {
    let mut row = name_state_entry(document_id, owner, DpnsNameSaleStatus::Owned);
    row.label = label.to_string();
    row.normalized_label = convert_to_homograph_safe_chars(label);
    row
}

fn refused_broadcast(error: &str) -> StateTransition {
    let start = error
        .find("state_transition: [")
        .map(|at| at + "state_transition: [".len())
        .unwrap_or_else(|| panic!("no refused broadcast in {error}"));
    let end = start + error[start..].find(']').unwrap();
    let bytes: Vec<u8> = error[start..end]
        .split(',')
        .map(|b| b.trim().parse().unwrap())
        .collect();
    StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, PlatformVersion::latest())
        .unwrap()
}

fn is_unconfirmed(error: &PlatformWalletError) -> bool {
    matches!(error, PlatformWalletError::Sdk(s) if s.is_state_transition_result_unconfirmed())
}

#[test]
fn should_clear_main_name_pick_and_release_holds_by_attempt() {
    assert!(give_up_clears_main_dpns_name("Alice7", "Alice7"));
    assert!(give_up_clears_main_dpns_name("alice7.dash", "Alice7"));
    assert!(give_up_clears_main_dpns_name("A1ICE7", "alice7.DASH"));
    assert!(!give_up_clears_main_dpns_name("Keeper77", "Alice7"));
    assert!(!give_up_clears_main_dpns_name("Alice", "Alice7"));
    assert!(!give_up_clears_main_dpns_name("", "Alice7"));
    assert!(!give_up_clears_main_dpns_name(".dash", ".DASH"));
    assert!(!give_up_clears_main_dpns_name("", ""));

    let gate = DpnsOperationGate::default();
    let key = (
        Identifier::from(OWNER),
        convert_to_homograph_safe_chars(PLAIN_LABEL),
    );
    let seen = gate.holder(&key);
    let later = gate.hold(key.clone());
    gate.release(&key, seen);
    assert_eq!(gate.holder(&key), Some(later));
    let seen = gate.holder(&key);
    let newer = gate.hold(key.clone());
    gate.release(&key, seen);
    assert_eq!(gate.holder(&key), Some(newer));
    gate.release(&key, Some(newer));
    assert!(gate.holds_nothing());
}

#[tokio::test]
async fn should_report_dpns_give_up_choices_and_enforce_protocol_version() {
    let owner = Identifier::from(OWNER);
    let doc_id = Identifier::from(DOCUMENT);

    // Choices: plain, contested, foreign, missing, pre-PV15
    let (w, _) = wallet_with_name(PLAIN_LABEL, owner).await;
    assert_eq!(
        w.dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .unwrap(),
        DpnsNameGiveUpChoices {
            document_id: doc_id,
            label: PLAIN_LABEL.into(),
            can_delete: true,
            can_tombstone: true
        }
    );
    let (w, _) = wallet_with_name(CONTESTED_LABEL, owner).await;
    let c = w
        .dpns_name_give_up_choices(&owner, "Alice.dash")
        .await
        .unwrap();
    assert!(!c.can_delete && c.can_tombstone);
    let (w, _) = wallet_with_name(PLAIN_LABEL, Identifier::from([0xD1; 32])).await;
    assert!(matches!(
        w.dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .unwrap_err(),
        PlatformWalletError::InvalidParameter(_)
    ));
    let (w, _) = wallet_holding(sdk_holding(PLAIN_LABEL, None).await, &[]).await;
    assert!(matches!(
        w.dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .unwrap_err(),
        PlatformWalletError::DpnsNameNotFound { .. }
    ));

    let sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(PLAIN_LABEL, doc_id, owner)),
    )
    .await;
    sdk.mock_verified_protocol_version(14).unwrap();
    let (w, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;
    let not_active = |e: &PlatformWalletError| {
        matches!(
            e,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required: 15,
                network: 14,
                pinned: false,
                cause: None,
                ..
            })
        )
    };
    assert!(not_active(
        &w.dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .unwrap_err()
    ));
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        assert!(not_active(
            &w.give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &doc_id,
                method,
                &lock_checking_signer(&w)
            )
            .await
            .unwrap_err()
        ));
    }
    assert_eq!(
        dpns_labels(&w, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert!(mirror.stored_dpns_removals().is_empty());
}

#[tokio::test]
async fn should_refuse_ineligible_dpns_give_up_before_signing() {
    let owner = Identifier::from(OWNER);
    let doc_id = Identifier::from(DOCUMENT);

    // Pre-sign refusals: contested delete, re-registered doc id, unavailable signer, nonce failure
    let (w, mirror) = wallet_with_name(CONTESTED_LABEL, owner).await;
    let err = w
        .give_up_dpns_name(
            &owner,
            CONTESTED_LABEL,
            &doc_id,
            DpnsNameGiveUpMethod::Delete,
            &lock_checking_signer(&w),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::InvalidParameter(m) if m.contains("can only be tombstoned"))
    );
    assert!(mirror.stored_dpns_removals().is_empty());

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let err = w
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from([0xEE; 32]),
                method,
                &lock_checking_signer(&w),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidParameter(m) if m.contains("registered again"))
        );
    }
    assert!(mirror.stored_dpns_removals().is_empty());

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    w.record_dpns_name_states(vec![owned_row(doc_id, owner, PLAIN_LABEL)], vec![])
        .await;
    let err = w
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &doc_id,
            DpnsNameGiveUpMethod::Delete,
            &lock_checking_signer(&w),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref m))) if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
    );
    assert_eq!(
        w.local_dpns_name_states(Some(&owner)).await.unwrap().len(),
        1
    );
    assert!(mirror.stored_dpns_removals().is_empty());

    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
        w.record_dpns_name_states(vec![owned_row(doc_id, owner, PLAIN_LABEL)], vec![])
            .await;
        let err = w
            .give_up_dpns_name(&owner, PLAIN_LABEL, &doc_id, method, &KeyFilter(|_| true))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("GetIdentityContractNonceRequest"));
        assert!(w.dpns_operation_gate.holds_nothing() && mirror.stored_dpns_removals().is_empty());
    }
}

#[tokio::test]
async fn should_manage_dpns_give_up_holds_and_settle_when_gone() {
    let owner = Identifier::from(OWNER);
    let doc_id = Identifier::from(DOCUMENT);

    // HoldWhenSigned + duplicate blocking + settle when gone
    let key = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    )
    .public_keys()
    .values()
    .next()
    .unwrap()
    .clone();
    for signs in [false, true] {
        let held = AtomicBool::new(false);
        let hold = || held.store(true, Ordering::SeqCst);
        let signer = ScriptedIdentitySigner::fixed().with_sign(move |_, _| {
            if signs {
                Ok(BinaryData::new(vec![7u8; 65]))
            } else {
                Err(ProtocolError::Generic("the host declined".into()))
            }
        });
        let wrapped = HoldWhenSigned {
            signer: &signer,
            hold: &hold,
        };
        assert_eq!(wrapped.sign(&key, b"transition").await.is_ok(), signs);
        assert_eq!(held.load(Ordering::SeqCst), signs);
    }

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    w.dpns_operation_gate
        .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));
    assert!(is_unconfirmed(
        &w.dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .unwrap_err()
    ));
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        assert!(is_unconfirmed(
            &w.give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &doc_id,
                method,
                &lock_checking_signer(&w)
            )
            .await
            .unwrap_err()
        ));
    }
    assert!(mirror.stored_dpns_removals().is_empty());

    for query_name in [PLAIN_LABEL.to_string(), format!("{PLAIN_LABEL}.DASH")] {
        let (w, _) = wallet_holding(sdk_holding(PLAIN_LABEL, None).await, &[]).await;
        w.dpns_operation_gate
            .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));
        assert!(matches!(
            w.dpns_name_give_up_choices(&owner, &query_name)
                .await
                .unwrap_err(),
            PlatformWalletError::DpnsNameNotFound { .. }
        ));
        assert!(w.dpns_operation_gate.holds_nothing());
    }
}

#[tokio::test]
async fn should_durably_forget_given_up_dpns_rows_and_preserve_siblings() {
    let (owner, doc, again, kept) = (
        Identifier::from(OWNER),
        Identifier::from(DOCUMENT),
        Identifier::from([0xC3; 32]),
        Identifier::from([0xC4; 32]),
    );

    // 1. Durable forget ordering, persistence failures, cold wallet, and sibling parent preservation
    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    w.record_dpns_name_states(
        vec![
            owned_row(doc, owner, PLAIN_LABEL),
            owned_row(again, owner, PLAIN_LABEL),
            owned_row(kept, owner, KEPT_LABEL),
        ],
        vec![],
    )
    .await;
    let before = mirror.store_order().len();
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert_eq!(
        (
            dpns_labels(&w, &owner).await,
            &mirror.store_order()[before..]
        ),
        (vec![KEPT_LABEL.into()], ["rows", "identity"].as_slice())
    );
    assert_eq!(
        mirror
            .stored_dpns_removals()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        [doc, again].into_iter().collect()
    );
    assert_eq!(
        w.local_dpns_name_states(Some(&owner))
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.document_id)
            .collect::<Vec<_>>(),
        vec![kept]
    );

    for fail_flush in [false, true] {
        let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
        w.record_dpns_name_states(vec![owned_row(doc, owner, PLAIN_LABEL)], vec![])
            .await;
        if fail_flush {
            mirror.fail_flushes();
        } else {
            mirror.fail_stores();
        }
        w.forget_given_up_dpns_name(&owner, &plain_target(owner))
            .await;
        assert_eq!(
            (
                dpns_labels(&w, &owner).await,
                w.local_dpns_name_states(Some(&owner)).await.unwrap().len()
            ),
            (vec![PLAIN_LABEL.into(), KEPT_LABEL.into()], 1)
        );
    }

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    mirror.fail_stores();
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert_eq!(
        w.local_dpns_name_states(Some(&owner))
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.document_id)
            .collect::<Vec<_>>(),
        vec![doc]
    );

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    w.record_dpns_name_states(vec![owned_row(doc, owner, PLAIN_LABEL)], vec![])
        .await;
    mirror.fail_identity_stores();
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert!(
        mirror.stored_dpns_removals() == vec![doc]
            && w.local_dpns_name_states(Some(&owner))
                .await
                .unwrap()
                .is_empty()
            && dpns_labels(&w, &owner).await == vec![PLAIN_LABEL, KEPT_LABEL]
    );

    let older = Identifier::from([0xC5; 32]);
    let sdk = sdk_holding(PLAIN_LABEL, Some(domain_document(PLAIN_LABEL, doc, owner))).await;
    let (w, mirror) = wallet_holding_over(
        sdk,
        &[PLAIN_LABEL, KEPT_LABEL],
        MirrorPersister::hydrated(vec![owned_row(older, owner, PLAIN_LABEL)]),
    )
    .await;
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert_eq!(
        mirror
            .stored_dpns_removals()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        [doc, older].into_iter().collect()
    );
    assert_eq!(dpns_labels(&w, &owner).await, vec![KEPT_LABEL]);

    let sdk = sdk_holding(PLAIN_LABEL, Some(domain_document(PLAIN_LABEL, doc, owner))).await;
    let (w, mirror) = wallet_holding_over(
        sdk,
        &[PLAIN_LABEL, KEPT_LABEL],
        MirrorPersister::failing_with(PersistenceErrorKind::Fatal),
    )
    .await;
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert!(
        mirror.stored_dpns_removals() == vec![doc]
            && dpns_labels(&w, &owner).await == vec![PLAIN_LABEL, KEPT_LABEL]
    );

    let (w, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    let mut sibling = owned_row(Identifier::from([0xC6; 32]), owner, PLAIN_LABEL);
    sibling.normalized_parent_domain_name = "f00.dash".into();
    sibling.price = Some(5_000);
    w.record_dpns_name_states(
        vec![owned_row(doc, owner, PLAIN_LABEL), sibling.clone()],
        vec![],
    )
    .await;
    w.forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;
    assert!(
        mirror.stored_dpns_removals() == vec![doc]
            && w.local_dpns_name_states(Some(&owner)).await.unwrap() == vec![sibling]
            && dpns_labels(&w, &owner).await == vec![PLAIN_LABEL, KEPT_LABEL]
    );
}

#[tokio::test]
async fn should_broadcast_distinct_delete_and_tombstone_transitions_including_hash160() {
    let (owner, doc) = (Identifier::from(OWNER), Identifier::from(DOCUMENT));

    // 2. Distinct delete vs tombstone broadcast + ECDSA_HASH160 support
    let fixed = ScriptedIdentitySigner::fixed();
    let contract = dpns_contract_fixture();
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let mut sdk = sdk_holding_with_nonce(PLAIN_LABEL, owner).await;
        let (w, mirror) = wallet_holding(sdk.clone(), &[PLAIN_LABEL, KEPT_LABEL]).await;
        let err = w
            .give_up_dpns_name(&owner, PLAIN_LABEL, &doc, method, &fixed)
            .await
            .unwrap_err();
        let checked = sdk
            .dpns_name_give_up_options(PLAIN_LABEL)
            .await
            .unwrap()
            .unwrap()
            .domain;
        let first_key = w
            .clone_identity(&owner)
            .await
            .unwrap()
            .public_keys()
            .values()
            .next()
            .unwrap()
            .clone();
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            checked,
            contract.document_type_for_name(DPNS_DOCUMENT_TYPE).unwrap(),
            &first_key,
            STORED_NONCE + 1,
            0,
            None,
            &fixed,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap();
        let deletes_sent = sdk
            .mock()
            .request_count(&delete.broadcast_request_for_state_transition().unwrap())
            .await;
        match method {
            DpnsNameGiveUpMethod::Delete => assert_eq!(deletes_sent, 1),
            DpnsNameGiveUpMethod::Tombstone => {
                assert_eq!(deletes_sent, 0);
                let StateTransition::Batch(batch) = refused_broadcast(&err.to_string()) else {
                    panic!("batch")
                };
                assert_eq!((batch.owner_id(), batch.transitions_len()), (owner, 1));
                let Some(BatchedTransitionRef::Document(DocumentTransition::Create(create))) =
                    batch.first_transition()
                else {
                    panic!("create")
                };
                assert_eq!(create.base().document_type_name(), "tombstone");
                assert_eq!(
                    (
                        create.data().get("normalizedLabel"),
                        create.data().get("normalizedParentDomainName")
                    ),
                    (
                        Some(&Value::Text(normalize_dpns_label(PLAIN_LABEL))),
                        Some(&Value::Text("dash".into()))
                    )
                );
            }
        }
        assert!(mirror.stored_dpns_removals().is_empty());
    }

    let sdk = sdk_holding(PLAIN_LABEL, Some(domain_document(PLAIN_LABEL, doc, owner))).await;
    let w =
        mirror_backed_identity_wallet_with_sdk(Arc::new(MirrorPersister::hydrated(vec![])), sdk)
            .await;
    let mut h160 = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_HASH160,
    );
    h160.set_id(owner);
    w.write_wallet_info(|info| {
        info.identity_manager
            .add_identity(h160, 0, w.wallet_id, &w.persister)
            .unwrap()
    })
    .await
    .unwrap();
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        assert!(w
            .give_up_dpns_name(&owner, PLAIN_LABEL, &doc, method, &KeyFilter(|_| true))
            .await
            .unwrap_err()
            .to_string()
            .contains("GetIdentityContractNonceRequest"));
    }
}

#[tokio::test]
async fn should_fallback_keys_check_reregistration_and_hold_unconfirmed_dpns_give_up() {
    let (owner, doc) = (Identifier::from(OWNER), Identifier::from(DOCUMENT));
    let contract = dpns_contract_fixture();

    // 3. Key fallback, tombstone re-registration check, and unconfirmed broadcast hold
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let (w, mirror) = wallet_holding(
            sdk_holding_with_nonce(PLAIN_LABEL, owner).await,
            &[PLAIN_LABEL, KEPT_LABEL],
        )
        .await;
        let s = MismatchedStoredKeys::new(&[1]);
        assert_sent_once_with_the_next_key(
            &s,
            &[1],
            2,
            &(
                method,
                w.give_up_dpns_name(&owner, PLAIN_LABEL, &doc, method, &s)
                    .await
                    .unwrap_err(),
            ),
        );
        assert!(w.dpns_operation_gate.holds_nothing() && mirror.stored_dpns_removals().is_empty());
    }

    let sdk = sdk_holding_with_nonce(PLAIN_LABEL, owner).await;
    let signer = ReRegisteredWhileRefusing {
        keys: MismatchedStoredKeys::new(&[1]),
        sdk: Mutex::new(Some(sdk.clone())),
        replacement: domain_document(PLAIN_LABEL, Identifier::from([0xC3; 32]), owner),
    };
    let (w, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;
    let err = w
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &doc,
            DpnsNameGiveUpMethod::Tombstone,
            &signer,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PlatformWalletError::InvalidParameter(m) if m.contains("registered again"))
            && signer.keys.asked() == vec![1]
            && w.dpns_operation_gate.holds_nothing()
            && mirror.stored_dpns_removals().is_empty()
    );

    fn save<R: TransportRequest>(dir: &tempfile::TempDir, req: &R, res: &MockResult<R>) {
        let d = DumpData::new(req, res);
        d.save(&dir.path().join(d.filename().unwrap())).unwrap();
    }
    fn resp<T>(inner: T) -> ExecutionResponse<T> {
        ExecutionResponse {
            inner,
            retries: 0,
            address: "http://127.0.0.1".parse().unwrap(),
        }
    }
    let mut sdk = sdk_holding_with_nonce(PLAIN_LABEL, owner).await;
    let (w, _) = wallet_holding(sdk.clone(), &[PLAIN_LABEL, KEPT_LABEL]).await;
    let checked = sdk
        .dpns_name_give_up_options(PLAIN_LABEL)
        .await
        .unwrap()
        .unwrap()
        .domain;
    let second_key = w.clone_identity(&owner).await.unwrap().public_keys()[&2].clone();
    let dir = tempfile::tempdir().unwrap();
    for nonce in [STORED_NONCE + 1, STORED_NONCE + 2] {
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            checked.clone(),
            contract.document_type_for_name(DPNS_DOCUMENT_TYPE).unwrap(),
            &second_key,
            nonce,
            0,
            None,
            &MismatchedStoredKeys::new(&[]),
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap();
        save(
            &dir,
            &delete.broadcast_request_for_state_transition().unwrap(),
            &Ok(resp(BroadcastStateTransitionResponse {})),
        );
        save(
            &dir,
            &delete.wait_for_state_transition_result_request().unwrap(),
            &Ok(resp(WaitForStateTransitionResultResponse {
                version: Some(WaitVersion::V0(WaitForStateTransitionResultResponseV0 {
                    result: Some(WaitResult::Proof(Proof::default())),
                    metadata: Some(ResponseMetadata {
                        protocol_version: PlatformVersion::latest().protocol_version,
                        ..Default::default()
                    }),
                    state_before_block: None,
                })),
            })),
        );
    }
    sdk.mock().load_expectations_sync(dir.path()).unwrap();
    let s1 = MismatchedStoredKeys::new(&[1]);
    assert!(is_unconfirmed(
        &w.give_up_dpns_name(&owner, PLAIN_LABEL, &doc, DpnsNameGiveUpMethod::Delete, &s1)
            .await
            .unwrap_err()
    ));
    assert!(s1.asked() == vec![1, 2] && !w.dpns_operation_gate.holds_nothing());
    let s2 = MismatchedStoredKeys::new(&[]);
    assert!(
        is_unconfirmed(
            &w.give_up_dpns_name(&owner, PLAIN_LABEL, &doc, DpnsNameGiveUpMethod::Delete, &s2)
                .await
                .unwrap_err()
        ) && s2.asked().is_empty()
    );
}

struct ReRegisteredWhileRefusing {
    keys: MismatchedStoredKeys,
    sdk: Mutex<Option<Sdk>>,
    replacement: Document,
}

impl std::fmt::Debug for ReRegisteredWhileRefusing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReRegisteredWhileRefusing")
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for ReRegisteredWhileRefusing {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let signed = self.keys.sign(key, data).await;
        let sdk = if signed.is_err() {
            lock_unpoisoned(&self.sdk).take()
        } else {
            None
        };
        if let Some(mut sdk) = sdk {
            let query = domain_by_normalized_label_query(
                Arc::new(dpns_contract_fixture()),
                convert_to_homograph_safe_chars(dpns_label(PLAIN_LABEL)),
            );
            let mut mock = sdk.mock();
            assert!(
                mock.remove_fetch_expectation::<Document, _>(query.clone())
                    .await
            );
            mock.expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some(Documents::from([(
                    self.replacement.id(),
                    Some(self.replacement.clone()),
                )])),
            )
            .await
            .unwrap();
        }
        signed
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.keys.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.keys.can_sign_with(key)
    }
}
