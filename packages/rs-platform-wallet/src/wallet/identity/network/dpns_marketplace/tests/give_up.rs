//! Giving up a DPNS name: what a holder is offered, what is refused before anything is
//! signed, and that the wallet forgets a name only once the network confirmed it gone.

use super::super::give_up::{
    give_up_signing_levels, DpnsGiveUpTarget, DpnsOperationGate, HoldWhenSigned,
};
use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::test_support::signing::{CancelledPrompt, KeyFilter, MismatchedStoredKeys};
use crate::PaymentDelivery;
use dash_sdk::{query_types::Documents, Sdk, SdkBuilder};
use dpp::{data_contracts::SystemDataContract, system_data_contracts::load_system_data_contract};

use super::super::super::decision_proposal::tests::FixedSignatureSigner;
use dash_sdk::{
    platform::{
        dpns_usernames::normalize_dpns_label,
        transition::broadcast_request::BroadcastRequestForStateTransition,
    },
    query_types::IdentityContractNonceFetcher,
};
use dpp::state_transition::{
    batch_transition::{
        accessors::DocumentsBatchTransitionAccessorsV0,
        batched_transition::{document_transition::DocumentTransition, BatchedTransitionRef},
        document_base_transition::{
            document_base_transition_trait::DocumentBaseTransitionAccessors,
            v0::v0_methods::DocumentBaseTransitionV0Methods,
        },
        document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods,
        methods::v0::DocumentsBatchTransitionMethodsV0,
        BatchTransition,
    },
    StateTransition, StateTransitionOwned,
};

const PLAIN_LABEL: &str = "Alice7";
const CONTESTED_LABEL: &str = "Alice";
const KEPT_LABEL: &str = "Keeper77";

const OWNER: [u8; 32] = [0xC1; 32];
const DOCUMENT: [u8; 32] = [0xC2; 32];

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
    Document::V0(dpp::document::DocumentV0 {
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
        .with_context_provider(DpnsContractProvider(Arc::clone(&contract)))
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(dpns_contract_id(), Some(contract.as_ref().clone()))
        .await
        .unwrap();
    let documents: Documents = domain
        .into_iter()
        .map(|document| (document.id(), Some(document)))
        .collect();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            domain_by_normalized_label_query(
                contract,
                convert_to_homograph_safe_chars(dpns_label(label)),
            ),
            Some(documents),
        )
        .await
        .unwrap();
    sdk
}

async fn wallet_holding(sdk: Sdk, labels: &[&str]) -> (IdentityWallet, Arc<MirrorPersister>) {
    wallet_holding_over(sdk, labels, MirrorPersister::hydrated(Vec::new())).await
}

async fn wallet_holding_over(
    sdk: Sdk,
    labels: &[&str],
    mirror: MirrorPersister,
) -> (IdentityWallet, Arc<MirrorPersister>) {
    let mirror = Arc::new(mirror);
    let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), Arc::new(sdk));
    let mut owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    owner.set_id(Identifier::from(OWNER));
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.core.wallet_id);
        info.identity_manager
            .add_identity(owner, 0, wallet.core.wallet_id, &wallet.persister)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&Identifier::from(OWNER))
            .unwrap()
            .set_dpns_names(
                labels
                    .iter()
                    .map(|label| DpnsNameInfo {
                        label: label.to_string(),
                        acquired_at: Some(1),
                    })
                    .collect(),
                &wallet.persister,
            );
    }
    (wallet, mirror)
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

#[tokio::test]
async fn should_offer_a_delete_and_a_tombstone_for_a_name_that_is_not_contested() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_with_name(PLAIN_LABEL, owner).await;

    let choices = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap();
    assert_eq!(
        choices,
        DpnsNameGiveUpChoices {
            document_id: Identifier::from(DOCUMENT),
            label: PLAIN_LABEL.to_string(),
            can_delete: true,
            can_tombstone: true,
        }
    );
}

#[test]
fn should_clear_the_main_name_pick_only_for_the_name_given_up() {
    use super::super::give_up_clears_main_dpns_name;

    assert!(give_up_clears_main_dpns_name("Alice7", "Alice7"));
    assert!(give_up_clears_main_dpns_name("alice7.dash", "Alice7"));
    assert!(give_up_clears_main_dpns_name("A1ICE7", "alice7.DASH"));
    assert!(!give_up_clears_main_dpns_name("Keeper77", "Alice7"));
    assert!(!give_up_clears_main_dpns_name("Alice", "Alice7"));
    assert!(!give_up_clears_main_dpns_name("", "Alice7"));
    assert!(!give_up_clears_main_dpns_name(".dash", ".DASH"));
    assert!(!give_up_clears_main_dpns_name("", ""));
}

#[tokio::test]
async fn should_offer_only_a_tombstone_for_a_contested_name() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_with_name(CONTESTED_LABEL, owner).await;

    let choices = wallet
        .dpns_name_give_up_choices(&owner, "Alice.dash")
        .await
        .unwrap();
    assert!(!choices.can_delete);
    assert!(choices.can_tombstone);
}

#[tokio::test]
async fn should_offer_nothing_for_a_name_another_identity_holds() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_with_name(PLAIN_LABEL, identifier(0xD1)).await;

    let error = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::InvalidParameter(_));
}

#[tokio::test]
async fn should_report_a_name_that_is_not_registered_as_not_found() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_holding(sdk_holding(PLAIN_LABEL, None).await, &[]).await;

    let error = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::DpnsNameNotFound { .. });
}

#[tokio::test]
async fn should_refuse_to_give_up_a_name_on_a_network_below_protocol_version_15() {
    let owner = Identifier::from(OWNER);
    let sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    sdk.mock_verified_protocol_version(14).unwrap();
    let (wallet, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;

    let not_active = |error: &PlatformWalletError| {
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required: 15,
                network: 14,
                pinned: false,
                cause: None,
                ..
            })
        )
    };
    let read = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap_err();
    assert!(not_active(&read), "{read:?}");
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let written = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &lock_checking_signer(&wallet),
            )
            .await
            .unwrap_err();
        assert!(not_active(&written), "{method:?}: {written:?}");
    }
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert!(mirror.stored_dpns_removals().is_empty());
}

#[tokio::test]
async fn should_refuse_to_delete_a_contested_name_before_anything_is_signed() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(CONTESTED_LABEL, owner).await;

    let error = wallet
        .give_up_dpns_name(
            &owner,
            CONTESTED_LABEL,
            &Identifier::from(DOCUMENT),
            DpnsNameGiveUpMethod::Delete,
            &lock_checking_signer(&wallet),
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::InvalidParameter(ref message)
            if message.contains("can only be tombstoned"));
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![CONTESTED_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert!(mirror.stored_dpns_removals().is_empty());
}

#[tokio::test]
async fn should_keep_a_name_whose_give_up_was_not_accepted() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    let mut row = name_state_entry(Identifier::from(DOCUMENT), owner, DpnsNameSaleStatus::Owned);
    row.label = PLAIN_LABEL.to_string();
    row.normalized_label = convert_to_homograph_safe_chars(PLAIN_LABEL);
    wallet.record_dpns_name_states(vec![row], vec![]).await;

    let error = wallet
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &Identifier::from(DOCUMENT),
            DpnsNameGiveUpMethod::Delete,
            &lock_checking_signer(&wallet),
        )
        .await
        .unwrap_err();
    assert_matches!(error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(ref message)))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert!(mirror.stored_dpns_removals().is_empty());
    assert_eq!(
        wallet
            .local_dpns_name_states(Some(&owner))
            .await
            .unwrap()
            .len(),
        1
    );
}

fn plain_target(owner: Identifier) -> DpnsGiveUpTarget {
    DpnsGiveUpTarget {
        choices: DpnsNameGiveUpChoices {
            document_id: Identifier::from(DOCUMENT),
            label: PLAIN_LABEL.to_string(),
            can_delete: true,
            can_tombstone: true,
        },
        domain: domain_document(PLAIN_LABEL, Identifier::from(DOCUMENT), owner),
        state: DpnsDomainState::from_document(&domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        ))
        .expect("the domain reads as marketplace state"),
    }
}

fn owned_row(document_id: Identifier, owner: Identifier, label: &str) -> DpnsNameStateEntry {
    let mut row = name_state_entry(document_id, owner, DpnsNameSaleStatus::Owned);
    row.label = label.to_string();
    row.normalized_label = convert_to_homograph_safe_chars(label);
    row
}

#[tokio::test]
async fn should_forget_a_given_up_name_rows_first_and_keep_the_others() {
    let owner = Identifier::from(OWNER);
    let document_id = Identifier::from(DOCUMENT);
    let again = identifier(0xC3);
    let kept = identifier(0xC4);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .record_dpns_name_states(
            vec![
                owned_row(document_id, owner, PLAIN_LABEL),
                owned_row(again, owner, PLAIN_LABEL),
                owned_row(kept, owner, KEPT_LABEL),
            ],
            vec![],
        )
        .await;
    let stores_before = mirror.stored_dpns.lock().unwrap().len();
    let order_before = mirror.store_order().len();

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![KEPT_LABEL.to_string()]
    );
    let stored = mirror.stored_dpns.lock().unwrap().clone();
    assert_eq!(stored.len(), stores_before + 1);
    assert_eq!(mirror.store_order()[order_before..], ["rows", "identity"]);
    assert_eq!(
        stored.last().unwrap().removed,
        [(owner, document_id), (owner, again)].into_iter().collect()
    );
    assert_eq!(
        mirror.stored_label_lists(&owner).last(),
        Some(&vec![KEPT_LABEL.to_string()])
    );
    let rows = wallet.local_dpns_name_states(Some(&owner)).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.document_id).collect::<Vec<_>>(),
        vec![kept]
    );
}

#[tokio::test]
async fn should_keep_the_row_of_the_identity_that_sold_a_given_up_name() {
    let owner = Identifier::from(OWNER);
    let seller = identifier(0xC7);
    let document_id = Identifier::from(DOCUMENT);
    let (wallet, _mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet.core.wallet_id)
        .identity_manager
        .add_identity(
            fixtures::identity(seller, BTreeMap::new()),
            7,
            wallet.core.wallet_id,
            &wallet.persister,
        )
        .unwrap();
    let mut sold = owned_row(document_id, seller, PLAIN_LABEL);
    sold.status = DpnsNameSaleStatus::Sold { to: owner };
    wallet
        .record_dpns_name_states(
            vec![owned_row(document_id, owner, PLAIN_LABEL), sold.clone()],
            vec![],
        )
        .await;

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        wallet.local_dpns_name_states(None).await.unwrap(),
        vec![sold]
    );
}

#[tokio::test]
async fn should_keep_the_label_when_the_row_removal_is_not_stored() {
    let owner = Identifier::from(OWNER);
    let document_id = Identifier::from(DOCUMENT);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .record_dpns_name_states(vec![owned_row(document_id, owner, PLAIN_LABEL)], vec![])
        .await;
    mirror.fail_stores();

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert_eq!(
        wallet
            .local_dpns_name_states(Some(&owner))
            .await
            .unwrap()
            .len(),
        1
    );
}

fn signer_with_every_key() -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync> {
    KeyFilter(|_| true)
}

#[tokio::test]
async fn should_change_nothing_and_hold_nothing_when_a_give_up_stops_before_signing() {
    let owner = Identifier::from(OWNER);
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
        wallet
            .record_dpns_name_states(
                vec![owned_row(Identifier::from(DOCUMENT), owner, PLAIN_LABEL)],
                vec![],
            )
            .await;

        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &signer_with_every_key(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("GetIdentityContractNonceRequest"),
            "{method:?}: expected the give-up to stop at its nonce fetch, got {error}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(
            dpns_labels(&wallet, &owner).await,
            vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()],
            "{method:?}"
        );
        assert!(mirror.stored_dpns_removals().is_empty(), "{method:?}");
        assert!(
            wallet.operations.dpns_operation_gate.holds_nothing(),
            "{method:?}"
        );
        assert_eq!(
            wallet
                .local_dpns_name_states(Some(&owner))
                .await
                .unwrap()
                .len(),
            1,
            "{method:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_to_give_up_a_registration_the_user_was_not_shown() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;

    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &identifier(0xEE),
                method,
                &lock_checking_signer(&wallet),
            )
            .await
            .unwrap_err();
        assert_matches!(error, PlatformWalletError::InvalidParameter(ref message)
                if message.contains("registered again"),
            "{method:?}: {error:?}");
    }
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert!(mirror.stored_dpns_removals().is_empty());
}

#[tokio::test]
async fn should_keep_a_row_of_the_checked_document_when_a_cold_wallet_cannot_store_the_removal() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    mirror.fail_stores();

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    let rows = wallet.local_dpns_name_states(Some(&owner)).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.document_id).collect::<Vec<_>>(),
        vec![Identifier::from(DOCUMENT)]
    );
}

#[tokio::test]
async fn should_refuse_another_give_up_while_an_earlier_one_is_unconfirmed() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .operations
        .dpns_operation_gate
        .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));
    let unconfirmed = |error: &PlatformWalletError| matches!(error, PlatformWalletError::Sdk(sdk) if sdk.is_state_transition_result_unconfirmed());

    let read = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap_err();
    assert!(unconfirmed(&read), "{read:?}");
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let written = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &lock_checking_signer(&wallet),
            )
            .await
            .unwrap_err();
        assert!(unconfirmed(&written), "{method:?}: {written:?}");
    }
    assert!(mirror.stored_dpns_removals().is_empty());
}

#[tokio::test]
async fn should_settle_an_unconfirmed_give_up_once_the_name_is_gone() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_holding(sdk_holding(PLAIN_LABEL, None).await, &[]).await;
    wallet
        .operations
        .dpns_operation_gate
        .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));

    let error = wallet
        .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::DpnsNameNotFound { .. });
    assert!(wallet.operations.dpns_operation_gate.holds_nothing());
}

#[tokio::test]
async fn should_settle_an_unconfirmed_give_up_asked_for_with_a_mixed_case_suffix() {
    let owner = Identifier::from(OWNER);
    let (wallet, _mirror) = wallet_holding(sdk_holding(PLAIN_LABEL, None).await, &[]).await;
    wallet
        .operations
        .dpns_operation_gate
        .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));

    let error = wallet
        .dpns_name_give_up_choices(&owner, &format!("{PLAIN_LABEL}.DASH"))
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::DpnsNameNotFound { .. });
    assert!(wallet.operations.dpns_operation_gate.holds_nothing());
}

/// A signer answering every signature with `signs`, for [`HoldWhenSigned`].
#[derive(Debug)]
struct Answers {
    signs: bool,
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for Answers {
    async fn sign(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<BinaryData, dpp::ProtocolError> {
        if self.signs {
            Ok(vec![7u8; 65].into())
        } else {
            Err(dpp::ProtocolError::Generic("the host declined".to_string()))
        }
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        Err(dpp::ProtocolError::Generic("no witness here".to_string()))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[tokio::test]
async fn should_hold_a_give_up_only_once_it_is_signed() {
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
        let held = std::sync::atomic::AtomicBool::new(false);
        let hold = || held.store(true, std::sync::atomic::Ordering::SeqCst);
        let signer = Answers { signs };
        let wrapped = HoldWhenSigned {
            signer: &signer,
            hold: &hold,
        };
        let signed = wrapped.sign(&key, b"transition").await;
        assert_eq!(signed.is_ok(), signs);
        assert_eq!(held.load(std::sync::atomic::Ordering::SeqCst), signs);
    }
}

const STORED_NONCE: u64 = 4;

#[tokio::test]
async fn should_send_the_delete_of_the_checked_document_only_for_a_delete() {
    let owner = Identifier::from(OWNER);
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let mut sdk = sdk_holding(
            PLAIN_LABEL,
            Some(domain_document(
                PLAIN_LABEL,
                Identifier::from(DOCUMENT),
                owner,
            )),
        )
        .await;
        sdk.mock()
            .expect_fetch(
                (owner, dpns_contract_id()),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .unwrap();
        let (wallet, mirror) = wallet_holding(sdk.clone(), &[PLAIN_LABEL, KEPT_LABEL]).await;

        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &FixedSignatureSigner,
            )
            .await
            .unwrap_err();

        let checked = sdk
            .dpns_name_give_up_options(PLAIN_LABEL)
            .await
            .unwrap()
            .unwrap()
            .domain;
        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
        let owner_identity = {
            let wm = wallet.core.wallet_manager.read().await;
            wm.info(&wallet.core.wallet_id)
                .identity_manager
                .wallet_identity(&wallet.core.wallet_id, &owner)
                .unwrap()
                .identity
                .clone()
        };
        let first_key = owner_identity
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
            &FixedSignatureSigner,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap();
        let delete_broadcast = delete.broadcast_request_for_state_transition().unwrap();
        let deletes_sent = sdk.mock().request_count(&delete_broadcast).await;
        match method {
            DpnsNameGiveUpMethod::Delete => {
                assert_eq!(deletes_sent, 1)
            }
            DpnsNameGiveUpMethod::Tombstone => {
                assert_eq!(deletes_sent, 0);
                let sent = refused_broadcast(&error.to_string());
                let StateTransition::Batch(batch) = sent else {
                    panic!("a tombstone is a batch transition, got {sent:?}");
                };
                assert_eq!(batch.owner_id(), owner);
                assert_eq!(batch.transitions_len(), 1);
                let Some(BatchedTransitionRef::Document(DocumentTransition::Create(create))) =
                    batch.first_transition()
                else {
                    panic!("the tombstone is a document create");
                };
                assert_eq!(create.base().document_type_name(), "tombstone");
                assert_eq!(
                    create.data().get("normalizedLabel"),
                    Some(&Value::Text(normalize_dpns_label(PLAIN_LABEL)))
                );
                assert_eq!(
                    create.data().get("normalizedParentDomainName"),
                    Some(&Value::Text("dash".to_string()))
                );
            }
        }
        assert_eq!(
            dpns_labels(&wallet, &owner).await,
            vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()],
            "{method:?}"
        );
        assert!(mirror.stored_dpns_removals().is_empty(), "{method:?}");
    }
}

#[tokio::test]
async fn should_keep_the_label_and_row_when_the_row_removal_is_not_committed() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .record_dpns_name_states(
            vec![owned_row(Identifier::from(DOCUMENT), owner, PLAIN_LABEL)],
            vec![],
        )
        .await;
    mirror.fail_stores();

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
    assert_eq!(
        wallet
            .local_dpns_name_states(Some(&owner))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn should_keep_the_label_when_the_snapshot_without_it_is_not_stored() {
    let owner = Identifier::from(OWNER);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    wallet
        .record_dpns_name_states(
            vec![owned_row(Identifier::from(DOCUMENT), owner, PLAIN_LABEL)],
            vec![],
        )
        .await;
    mirror.fail_identity_stores();

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![(owner, Identifier::from(DOCUMENT))]
    );
    assert!(wallet
        .local_dpns_name_states(Some(&owner))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
}

#[test]
fn should_release_a_hold_only_for_the_attempt_a_read_saw() {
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

fn refused_broadcast(error: &str) -> StateTransition {
    let start = error
        .find("state_transition: [")
        .map(|at| at + "state_transition: [".len())
        .unwrap_or_else(|| panic!("no refused broadcast in {error}"));
    let end = start
        + error[start..]
            .find(']')
            .unwrap_or_else(|| panic!("an unterminated byte list in {error}"));
    let bytes: Vec<u8> = error[start..end]
        .split(',')
        .map(|byte| byte.trim().parse().unwrap())
        .collect();
    StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, PlatformVersion::latest())
        .unwrap()
}

#[tokio::test]
async fn should_remove_the_stored_row_of_an_older_registration_of_the_name() {
    let owner = Identifier::from(OWNER);
    let older = identifier(0xC5);
    let sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    let (wallet, mirror) = wallet_holding_over(
        sdk,
        &[PLAIN_LABEL, KEPT_LABEL],
        MirrorPersister::hydrated(vec![owned_row(older, owner, PLAIN_LABEL)]),
    )
    .await;

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    let removed: BTreeSet<DpnsNameStateKey> = mirror.stored_dpns_removals().into_iter().collect();
    assert_eq!(
        removed,
        [(owner, Identifier::from(DOCUMENT)), (owner, older)]
            .into_iter()
            .collect()
    );
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![KEPT_LABEL.to_string()]
    );
}

#[tokio::test]
async fn should_keep_the_label_when_the_stored_rows_can_not_be_read() {
    let owner = Identifier::from(OWNER);
    let sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    let (wallet, mirror) = wallet_holding_over(
        sdk,
        &[PLAIN_LABEL, KEPT_LABEL],
        MirrorPersister::failing_with(PersistenceErrorKind::Fatal),
    )
    .await;

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![(owner, Identifier::from(DOCUMENT))]
    );
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
}

#[tokio::test]
async fn should_leave_a_registration_of_the_label_under_another_parent_alone() {
    let owner = Identifier::from(OWNER);
    let sibling = identifier(0xC6);
    let (wallet, mirror) = wallet_with_name(PLAIN_LABEL, owner).await;
    let mut sibling_row = owned_row(sibling, owner, PLAIN_LABEL);
    sibling_row.normalized_parent_domain_name = "f00.dash".to_string();
    sibling_row.price = Some(5_000);
    wallet
        .record_dpns_name_states(
            vec![
                owned_row(Identifier::from(DOCUMENT), owner, PLAIN_LABEL),
                sibling_row.clone(),
            ],
            vec![],
        )
        .await;

    wallet
        .forget_given_up_dpns_name(&owner, &plain_target(owner))
        .await;

    assert_eq!(
        mirror.stored_dpns_removals(),
        vec![(owner, Identifier::from(DOCUMENT))]
    );
    let rows = wallet.local_dpns_name_states(Some(&owner)).await.unwrap();
    assert_eq!(rows, vec![sibling_row]);
    assert_eq!(
        dpns_labels(&wallet, &owner).await,
        vec![PLAIN_LABEL.to_string(), KEPT_LABEL.to_string()]
    );
}

#[tokio::test]
async fn should_give_up_with_an_ecdsa_hash160_key() {
    let owner = Identifier::from(OWNER);
    let sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
    let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), Arc::new(sdk));
    let mut hash160_owner = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_HASH160,
    );
    hash160_owner.set_id(owner);
    wallet
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet.core.wallet_id)
        .identity_manager
        .add_identity(hash160_owner, 0, wallet.core.wallet_id, &wallet.persister)
        .unwrap();

    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &signer_with_every_key(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("GetIdentityContractNonceRequest"),
            "{method:?}: expected the give-up to reach its nonce read, got {error}"
        );
    }
}

#[tokio::test]
async fn should_give_up_a_name_with_the_next_key_the_signer_holds() {
    use crate::test_support::signing::{assert_sent_once_with_the_next_key, MismatchedStoredKeys};

    let owner = Identifier::from(OWNER);
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let mut sdk = sdk_holding(
            PLAIN_LABEL,
            Some(domain_document(
                PLAIN_LABEL,
                Identifier::from(DOCUMENT),
                owner,
            )),
        )
        .await;
        sdk.mock()
            .expect_fetch(
                (owner, dpns_contract_id()),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .unwrap();
        let (wallet, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;
        let signer = MismatchedStoredKeys::new(&[1]);

        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &signer,
            )
            .await
            .unwrap_err();

        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &(method, error));
        assert!(
            wallet.operations.dpns_operation_gate.holds_nothing(),
            "{method:?}"
        );
        assert!(mirror.stored_dpns_removals().is_empty(), "{method:?}");
    }
}

/// A signer that refuses key 1, as [`MismatchedStoredKeys`] does, while another session
/// deletes the name and registers it again: once it refused, the mock answers the name's
/// domain with `replacement`.
struct ReRegisteredWhileRefusing {
    keys: MismatchedStoredKeys,
    sdk: std::sync::Mutex<Option<Sdk>>,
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
    ) -> Result<BinaryData, dpp::ProtocolError> {
        let signed = self.keys.sign(key, data).await;
        let sdk = self.sdk.lock().unwrap().take();
        if let (Err(_), Some(mut sdk)) = (&signed, sdk) {
            let contract = Arc::new(
                load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                    .unwrap(),
            );
            let query = domain_by_normalized_label_query(
                contract,
                convert_to_homograph_safe_chars(dpns_label(PLAIN_LABEL)),
            );
            let mut mock = sdk.mock();
            assert!(
                mock.remove_fetch_expectation::<Document, _>(query.clone())
                    .await,
                "the checked registration was answered"
            );
            let documents: Documents =
                Documents::from([(self.replacement.id(), Some(self.replacement.clone()))]);
            mock.expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
                .await
                .unwrap();
        }
        signed
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        self.keys.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.keys.can_sign_with(key)
    }
}

#[tokio::test]
async fn should_not_tombstone_a_name_registered_again_while_the_first_key_was_refused() {
    use crate::test_support::signing::MismatchedStoredKeys;

    let owner = Identifier::from(OWNER);
    let mut sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    sdk.mock()
        .expect_fetch(
            (owner, dpns_contract_id()),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let signer = ReRegisteredWhileRefusing {
        keys: MismatchedStoredKeys::new(&[1]),
        sdk: std::sync::Mutex::new(Some(sdk.clone())),
        replacement: domain_document(PLAIN_LABEL, identifier(0xC3), owner),
    };
    let (wallet, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;

    let error = wallet
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &Identifier::from(DOCUMENT),
            DpnsNameGiveUpMethod::Tombstone,
            &signer,
        )
        .await
        .unwrap_err();

    assert_matches!(&error, PlatformWalletError::InvalidParameter(message) if message.contains("registered again"));
    assert_eq!(signer.keys.asked(), vec![1]);
    assert!(wallet.operations.dpns_operation_gate.holds_nothing());
    assert!(mirror.stored_dpns_removals().is_empty());
}

/// A wallet holding [`PLAIN_LABEL`], with the two deletions of the name its second key can
/// sign, at the two identity contract nonces they can take.
async fn wallet_with_signed_deletes() -> (Sdk, IdentityWallet, Vec<StateTransition>) {
    let owner = Identifier::from(OWNER);
    let mut sdk = sdk_holding(
        PLAIN_LABEL,
        Some(domain_document(
            PLAIN_LABEL,
            Identifier::from(DOCUMENT),
            owner,
        )),
    )
    .await;
    sdk.mock()
        .expect_fetch(
            (owner, dpns_contract_id()),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let (wallet, _) = wallet_holding(sdk.clone(), &[PLAIN_LABEL, KEPT_LABEL]).await;

    let checked = sdk
        .dpns_name_give_up_options(PLAIN_LABEL)
        .await
        .unwrap()
        .unwrap()
        .domain;
    let contract =
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap();
    let second_key = {
        let wm = wallet.core.wallet_manager.read().await;
        wm.info(&wallet.core.wallet_id)
            .identity_manager
            .wallet_identity(&wallet.core.wallet_id, &owner)
            .unwrap()
            .identity
            .public_keys()
            .get(&2)
            .unwrap()
            .clone()
    };
    let mut deletes = Vec::new();
    for nonce in [STORED_NONCE + 1, STORED_NONCE + 2] {
        deletes.push(
            BatchTransition::new_document_deletion_transition_from_document(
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
            .unwrap(),
        );
    }
    (sdk, wallet, deletes)
}

#[tokio::test]
async fn should_hold_a_give_up_signed_by_the_next_key_while_it_is_unconfirmed() {
    use dash_sdk::dapi_client::mock::MockResult;
    use dash_sdk::dapi_client::transport::TransportRequest;
    use dash_sdk::dapi_client::{DumpData, ExecutionResponse};
    use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::Result as WaitResult, Version as WaitVersion,
        WaitForStateTransitionResultResponseV1,
    };
    use dash_sdk::dapi_grpc::platform::v0::{
        BroadcastStateTransitionResponse, Proof, ResponseMetadata,
        WaitForStateTransitionResultResponse,
    };
    use dash_sdk::platform::transition::broadcast::default_wait_request;

    fn save<R: TransportRequest>(
        directory: &tempfile::TempDir,
        request: &R,
        response: &MockResult<R>,
    ) {
        let dump = DumpData::new(request, response);
        dump.save(&directory.path().join(dump.filename().unwrap()))
            .unwrap();
    }
    fn response<R>(inner: R) -> ExecutionResponse<R> {
        ExecutionResponse {
            inner,
            retries: 0,
            address: "http://127.0.0.1".parse().unwrap(),
        }
    }

    let owner = Identifier::from(OWNER);
    let (mut sdk, wallet, deletes) = wallet_with_signed_deletes().await;
    let directory = tempfile::tempdir().unwrap();
    for delete in deletes {
        save(
            &directory,
            &delete.broadcast_request_for_state_transition().unwrap(),
            &Ok(response(BroadcastStateTransitionResponse {})),
        );
        save(
            &directory,
            // From protocol version 16 the wait is version 1
            &default_wait_request(delete.transaction_id().unwrap(), PlatformVersion::latest()),
            &Ok(response(WaitForStateTransitionResultResponse {
                version: Some(WaitVersion::V1(WaitForStateTransitionResultResponseV1 {
                    result: Some(WaitResult::Proof(Proof::default())),
                    metadata: Some(ResponseMetadata {
                        protocol_version: PlatformVersion::latest().protocol_version,
                        ..Default::default()
                    }),
                    ..Default::default()
                })),
            })),
        );
    }
    sdk.mock().load_expectations_sync(directory.path()).unwrap();
    let unconfirmed = |error: &PlatformWalletError| matches!(error, PlatformWalletError::Sdk(sdk) if sdk.is_state_transition_result_unconfirmed());

    let signer = MismatchedStoredKeys::new(&[1]);
    let first = wallet
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &Identifier::from(DOCUMENT),
            DpnsNameGiveUpMethod::Delete,
            &signer,
        )
        .await
        .unwrap_err();
    assert!(unconfirmed(&first), "{first:?}");
    assert_eq!(first.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(signer.asked(), vec![1, 2]);
    assert!(!wallet.operations.dpns_operation_gate.holds_nothing());

    let later = MismatchedStoredKeys::new(&[]);
    let second = wallet
        .give_up_dpns_name(
            &owner,
            PLAIN_LABEL,
            &Identifier::from(DOCUMENT),
            DpnsNameGiveUpMethod::Delete,
            &later,
        )
        .await
        .unwrap_err();
    assert!(unconfirmed(&second), "{second:?}");
    assert_eq!(second.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(later.asked().is_empty());
}

/// A failed CheckTx is one node's word, so the deletion it answered may still execute and the
/// name stays held.
#[tokio::test]
async fn should_hold_a_give_up_after_a_failed_check_tx() {
    let owner = Identifier::from(OWNER);
    for sent_before in [false, true] {
        let (mut sdk, wallet, deletes) = wallet_with_signed_deletes().await;
        let directory = tempfile::tempdir().unwrap();
        for delete in deletes {
            test_sdks::save_failed_check_tx(
                directory.path(),
                &delete.broadcast_request_for_state_transition().unwrap(),
                sent_before,
            );
        }
        sdk.mock().load_expectations_sync(directory.path()).unwrap();

        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                DpnsNameGiveUpMethod::Delete,
                &MismatchedStoredKeys::new(&[1]),
            )
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(
            matches!(&error, PlatformWalletError::Sdk(sdk) if sdk.is_state_transition_result_unconfirmed()),
            "{error:?}"
        );
        assert!(!wallet.operations.dpns_operation_gate.holds_nothing());
    }
}

#[tokio::test]
async fn should_report_a_give_up_whose_signature_was_cancelled_as_not_sent() {
    let owner = Identifier::from(OWNER);
    for method in [
        DpnsNameGiveUpMethod::Delete,
        DpnsNameGiveUpMethod::Tombstone,
    ] {
        let mut sdk = sdk_holding(
            PLAIN_LABEL,
            Some(domain_document(
                PLAIN_LABEL,
                Identifier::from(DOCUMENT),
                owner,
            )),
        )
        .await;
        sdk.mock()
            .expect_fetch(
                (owner, dpns_contract_id()),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .unwrap();
        let (wallet, mirror) = wallet_holding(sdk, &[PLAIN_LABEL, KEPT_LABEL]).await;
        let signer = CancelledPrompt::default();

        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                method,
                &signer,
            )
            .await
            .unwrap_err();

        assert_eq!(signer.times_asked(), 1, "{method:?}: {error:?}");
        assert!(
            error.to_string().contains("User not authenticated"),
            "{method:?}: {error}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{method:?}"
        );
        assert!(
            wallet.operations.dpns_operation_gate.holds_nothing(),
            "{method:?}"
        );
        assert!(mirror.stored_dpns_removals().is_empty(), "{method:?}");
        wallet
            .dpns_name_give_up_choices(&owner, PLAIN_LABEL)
            .await
            .expect("the name is still offered");
    }
}

/// A read that fails before a give-up is signed sent nothing, unless an earlier give-up of the
/// name is still unconfirmed: that one may execute.
#[tokio::test]
async fn should_report_a_failed_read_as_not_sent_only_without_an_earlier_give_up() {
    let owner = Identifier::from(OWNER);
    for (held, delivery) in [
        (false, PaymentDelivery::NotSent),
        (true, PaymentDelivery::MaybeSent),
    ] {
        // The mock answers for another name only.
        let (wallet, _mirror) =
            wallet_holding(sdk_holding(KEPT_LABEL, None).await, &[PLAIN_LABEL]).await;
        if held {
            wallet
                .operations
                .dpns_operation_gate
                .hold((owner, convert_to_homograph_safe_chars(PLAIN_LABEL)));
        }
        let error = wallet
            .give_up_dpns_name(
                &owner,
                PLAIN_LABEL,
                &Identifier::from(DOCUMENT),
                DpnsNameGiveUpMethod::Delete,
                &lock_checking_signer(&wallet),
            )
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), delivery, "held: {held}: {error}");
    }
}

/// The bundled DPNS contract with `tombstone` requiring `level`, built without validating
/// it, as the document meta-schemas accept no `MASTER` requirement.
fn dpns_with_unvalidated_tombstone_level(level: SecurityLevel) -> DataContract {
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::version::TryFromPlatformVersioned;

    let platform_version = PlatformVersion::latest();
    let mut format = DataContractInSerializationFormat::try_from_platform_versioned(
        load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("bundled DPNS contract"),
        platform_version,
    )
    .expect("serialization format")
    .into_schema_form();
    format
        .document_schemas_mut()
        .expect("schema form")
        .get_mut("tombstone")
        .expect("tombstone schema")
        .set_value("signatureSecurityLevelRequirement", Value::U8(level as u8))
        .expect("schema is a map");
    DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
        .expect("a contract")
}

/// One key signs a tombstone and consumes the domain, so it may have the levels of the
/// strongest of their requirements, as Platform takes for the batch: `MASTER` alone when one
/// type requires `MASTER`, not the empty overlap with the other type's levels.
#[test]
fn should_sign_a_give_up_at_the_levels_of_the_strongest_requirement() {
    let contract = dpns_with_unvalidated_tombstone_level(SecurityLevel::MASTER);
    for names in [["tombstone", "domain"], ["domain", "tombstone"]] {
        assert_eq!(
            give_up_signing_levels(&contract, &names).expect("the levels"),
            vec![SecurityLevel::MASTER],
            "{names:?}"
        );
    }
}

/// A give-up is one state transition, and what its wait established reaches the caller under
/// the step of the method that gave the name up: the delete of the domain, or the tombstone.
#[test]
fn should_return_the_evidence_of_a_give_ups_wait_under_the_step_of_its_method() {
    use super::super::give_up::{name_deleted, name_tombstoned};
    use crate::write_evidence::test_waits::full_wait;
    use crate::write_evidence::{WriteEvidence, WriteStep, Written};
    use dash_sdk::platform::documents::transitions::DocumentDeleteResult;

    let document_id = Identifier::from([7; 32]);

    assert_eq!(
        name_deleted(full_wait(DocumentDeleteResult::Deleted(document_id))),
        Written {
            value: DpnsNameGiveUpOutcome::Deleted,
            evidence: WriteEvidence::waited(WriteStep::DpnsNameDelete, full_wait(())),
        }
    );
    assert_eq!(
        name_tombstoned(full_wait(domain_document(
            "alice",
            document_id,
            Identifier::default()
        ))),
        Written {
            value: DpnsNameGiveUpOutcome::Tombstoned {
                tombstone_id: document_id
            },
            evidence: WriteEvidence::waited(WriteStep::DpnsNameTombstone, full_wait(())),
        }
    );
}
