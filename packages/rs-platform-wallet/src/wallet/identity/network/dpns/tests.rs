use super::*;
use crate::test_support::prelude::*;
use crate::PaymentDelivery;
use async_trait::async_trait;
use dpp::{address_funds::AddressWitness, ProtocolError};

fn key_unavailable() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
        "{}no key for the domain",
        crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
    )))
}

#[test]
fn should_class_a_domain_refusal_after_the_preorder_as_dispatched() {
    let before = dpns_registration_failure(key_unavailable(), "alice", false);
    assert_eq!(before.payment_delivery(), PaymentDelivery::NotSent);

    let after = dpns_registration_failure(key_unavailable(), "alice", true);
    assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!after.is_retryable());
    assert_matches!(after.dispatched_source(), PlatformWalletError::Sdk(_));
    assert_eq!(after.to_string(), before.to_string());

    let transport =
        dpns_registration_failure(dash_sdk::Error::Generic("transport".into()), "alice", false);
    assert_matches!(transport, PlatformWalletError::InvalidIdentityData(_));
}

/// A signer with no key for anything it is asked to sign: the SDK's
/// "key unavailable" refusal, `NotSent` on its own.
#[derive(Debug)]
struct KeylessSigner;

#[async_trait]
impl Signer<IdentityPublicKey> for KeylessSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic(format!(
            "{}no key for the domain",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        )))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("a DPNS registration signs no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

async fn registration_sdk(pending_preorder: bool) -> dash_sdk::Sdk {
    use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
    use dash_sdk::platform::documents::document_query::DocumentQuery;
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dashcore::hashes::sha256d;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::DocumentV0;
    use dpp::document::DocumentV0Getters;
    use dpp::platform_value::Value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    let contract =
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();

    let owner = Identifier::default();
    let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
    let mut documents = dash_sdk::query_types::Documents::new();
    if pending_preorder {
        let pending = dpp::document::Document::V0(DocumentV0 {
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
        .expect_fetch_many::<Identifier, dpp::document::Document, _, dash_sdk::query_types::Documents>(
            query,
            Some(documents),
        )
        .await
        .expect("the pending-preorder query is expected");
    sdk.mock()
        .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
        .await
        .unwrap();
    sdk
}

#[tokio::test]
async fn should_class_a_domain_refusal_after_a_revealed_preorder_as_dispatched() {
    use crate::test_support::signing::wallet_with_signing_keys_on;

    let owner = Identifier::default();
    let wallet = wallet_with_signing_keys_on(
        registration_sdk(true).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &KeylessSigner)
        .await
        .unwrap_err();

    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(m)))
                if m.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn should_register_with_the_next_key_the_signer_holds() {
    use crate::test_support::signing::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };

    let owner = Identifier::default();
    let wallet = wallet_with_signing_keys_on(
        registration_sdk(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[1]);

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &signer)
        .await
        .unwrap_err();

    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
}

#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    use crate::test_support::signing::wallet_and_signer_disabling_key_2;

    let owner = Identifier::default();
    let (wallet, signer) = wallet_and_signer_disabling_key_2(registration_sdk(false).await).await;

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &signer)
        .await
        .unwrap_err();

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}

/// What `register_name_with_external_signer` records once `label`'s registration is confirmed,
/// with the registration prepared against the latest DPNS contract, for an identity already
/// holding `owned`: the identity's owned and contested labels, and those of the last identity
/// snapshot handed to the persister.
async fn recorded_after_registering(
    label: &str,
    owned: &[&str],
) -> [(Vec<String>, Vec<String>); 2] {
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::signing::wallet_with_signing_keys_on;

    let owner = Identifier::default();
    let persister = Arc::new(RecordingPersister::new());
    let wallet =
        wallet_with_signing_keys_on(registration_sdk(false).await, Arc::clone(&persister)).await;
    let identity = wallet.identity();
    let registration = identity
        .core
        .sdk
        .prepare_dpns_name_registration(label, owner)
        .await
        .unwrap();
    {
        let mut wm = identity.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&identity.core.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .dpns_names = owned
            .iter()
            .map(|label| DpnsNameInfo {
                label: label.to_string(),
                acquired_at: Some(1),
            })
            .collect();
    }
    persister.clear_stored();

    identity
        .record_registered_dpns_name(&owner, label, &registration)
        .await;

    let held = {
        let wm = identity.core.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&identity.core.wallet_id)
            .unwrap()
            .identity_manager
            .identity(&owner)
            .unwrap();
        (
            managed.dpns_names.iter().map(|n| n.label.clone()).collect(),
            managed.contested_dpns_names.clone(),
        )
    };
    let snapshot = persister
        .stored_changesets()
        .into_iter()
        .rev()
        .find_map(|changeset| changeset.identities?.identities.remove(&owner))
        .expect("the registration queues an identity snapshot");
    let stored = (
        snapshot.dpns_names.into_iter().map(|n| n.label).collect(),
        snapshot.contested_dpns_names,
    );
    [held, stored]
}

/// A contested name the identity has joined is not owned until the contest awards it, so the
/// wallet lists it as a contest (by its normalized label, as a contest sync does) and the
/// snapshot the SDKs store owned-name rows from does not carry it, nor the name's row an
/// earlier wallet stored as owned (`BOB`).
#[tokio::test]
async fn should_record_a_contested_registration_as_a_contest_and_not_as_owned() {
    for already_owned in [&["Keeper7"][..], &["Keeper7", "BOB"]] {
        for (held_or_stored, (owned, contested)) in ["held", "stored"]
            .into_iter()
            .zip(recorded_after_registering("Bob", already_owned).await)
        {
            assert_eq!(
                owned,
                vec!["Keeper7".to_string()],
                "{held_or_stored} {already_owned:?}"
            );
            assert_eq!(
                contested,
                vec!["b0b".to_string()],
                "{held_or_stored} {already_owned:?}"
            );
        }
    }
}

#[tokio::test]
async fn should_record_an_uncontested_registration_as_owned() {
    for (held_or_stored, (owned, contested)) in ["held", "stored"]
        .into_iter()
        .zip(recorded_after_registering("abc2025", &[]).await)
    {
        assert_eq!(owned, vec!["abc2025".to_string()], "{held_or_stored}");
        assert_eq!(contested, Vec::<String>::new(), "{held_or_stored}");
    }
}

#[tokio::test]
async fn should_reveal_a_pending_preorder_with_the_next_key_the_signer_holds() {
    use crate::test_support::signing::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };

    let wallet = wallet_with_signing_keys_on(
        registration_sdk(true).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[1]);

    let error = wallet
        .identity()
        .register_name_with_external_signer(&Identifier::default(), "abc2025", None, &signer)
        .await
        .unwrap_err();

    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    let listed = |word: &[u8]| {
        word.iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let sent = format!("{error:?}");
    assert!(sent.contains(&listed(b"domain")), "{sent}");
    assert!(!sent.contains(&listed(b"preorder")), "{sent}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// A registration's result as the SDK hands it back, with `full_wait` for the domain.
fn registration_waits(
    expiring_preorder_delete: bool,
    preorder: DpnsPreorderWait,
) -> DpnsRegistrationWaits {
    use crate::write_evidence::test_waits::{full_wait, metadata, waited_at};
    use dash_sdk::platform::documents::transitions::DocumentDeleteResult;
    use dpp::document::{Document, DocumentV0};

    DpnsRegistrationWaits {
        expiring_preorder_delete: expiring_preorder_delete.then(|| {
            waited_at(metadata(40)).map(|()| DocumentDeleteResult::Deleted(Identifier::default()))
        }),
        preorder,
        domain: full_wait(RegisterDpnsNameResult {
            preorder_document: Document::V0(DocumentV0::default()),
            domain_document: Document::V0(DocumentV0::default()),
            full_domain_name: "alice.dash".to_string(),
        }),
    }
}

/// A registration is two state transitions, the preorder and the domain, and each wait's
/// evidence reaches the caller under its own step, in the order they were sent.
#[test]
fn should_return_the_evidence_of_the_preorders_wait_and_of_the_domains_in_that_order() {
    use crate::write_evidence::test_waits::{full_wait, metadata, waited_at};

    let written = dpns_registration_written(registration_waits(
        false,
        DpnsPreorderWait::Submitted(waited_at(metadata(41))),
    ));

    assert_eq!(written.value.full_domain_name, "alice.dash");
    assert_eq!(
        written.evidence.steps(),
        [
            StepEvidence {
                step: WriteStep::DpnsPreorder,
                wait: StepWait::Waited(waited_at(metadata(41))),
            },
            StepEvidence {
                step: WriteStep::DpnsDomain,
                wait: StepWait::Waited(full_wait(())),
            },
        ]
    );
}

/// A pending preorder an earlier registration left is revealed again: this call sent no
/// preorder and waited for none, and says so instead of handing out a wait it did not make.
#[test]
fn should_say_a_revealed_preorder_was_adopted_from_an_earlier_registration() {
    use crate::write_evidence::test_waits::full_wait;

    let written = dpns_registration_written(registration_waits(false, DpnsPreorderWait::Revealed));

    assert_eq!(
        written.evidence.steps(),
        [
            StepEvidence {
                step: WriteStep::DpnsPreorder,
                wait: StepWait::Absent(AbsentWait::EarlierResultAdopted),
            },
            StepEvidence {
                step: WriteStep::DpnsDomain,
                wait: StepWait::Waited(full_wait(())),
            },
        ]
    );
}

/// A pending preorder about to expire is deleted before the name is preordered anew: a third
/// transition, sent first, whose wait is the first step.
#[test]
fn should_put_the_delete_of_an_expiring_preorder_before_the_preorder_and_the_domain() {
    use crate::write_evidence::test_waits::{full_wait, metadata, waited_at};

    let written = dpns_registration_written(registration_waits(
        true,
        DpnsPreorderWait::Submitted(waited_at(metadata(41))),
    ));

    assert_eq!(
        written.evidence.steps(),
        [
            StepEvidence {
                step: WriteStep::DpnsExpiringPreorderDelete,
                wait: StepWait::Waited(waited_at(metadata(40))),
            },
            StepEvidence {
                step: WriteStep::DpnsPreorder,
                wait: StepWait::Waited(waited_at(metadata(41))),
            },
            StepEvidence {
                step: WriteStep::DpnsDomain,
                wait: StepWait::Waited(full_wait(())),
            },
        ]
    );
}

/// The settle step keeps the balance the domain's wait proved and records the name, and
/// returns the name with the evidence of both waits.
#[tokio::test]
async fn should_store_the_domains_proved_balance_and_record_the_registered_name() {
    use crate::test_support::signing::wallet_with_signing_keys_on;
    use crate::write_evidence::test_waits::{metadata, waited_at};

    let owner = Identifier::default();
    let wallet = wallet_with_signing_keys_on(
        registration_sdk(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let identity = wallet.identity();
    let registration = identity
        .core
        .sdk
        .prepare_dpns_name_registration("abc2025", owner)
        .await
        .unwrap();

    let written = identity
        .settle_dpns_registration(
            &owner,
            "abc2025",
            &registration,
            registration_waits(false, DpnsPreorderWait::Submitted(waited_at(metadata(41)))),
        )
        .await;

    assert_eq!(written.value, "alice.dash");
    assert_eq!(written.evidence.steps().len(), 2);
    // `full_wait`, the domain's, proves the owner 1,000 credits.
    assert_eq!(wallet.managed_balance(&owner).await, 1_000);
    let wm = identity.core.wallet_manager.read().await;
    let names: Vec<String> = wm
        .get_wallet_info(&identity.core.wallet_id)
        .unwrap()
        .identity_manager
        .identity(&owner)
        .unwrap()
        .dpns_names
        .iter()
        .map(|name| name.label.clone())
        .collect();
    assert_eq!(names, ["abc2025"]);
}
