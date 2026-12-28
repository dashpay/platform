//! Proofs of a transfer on a document type without permissions. A transfer to the document's
//! owner takes a listed document off sale, and the document shows that owner before the
//! transfer too, so the owner alone does not show the transfer: the proved document is at least
//! at the revision the transfer gave it, and unlisted at that revision. Every generation of the
//! verifier checks this for a single transfer, for a proof made at any protocol version.

use super::*;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::platform_value;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Revision;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::DocumentTransferTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use serde_json::json;
use std::sync::Arc;

const DOCUMENT: [u8; 32] = [0x71; 32];
const LISTED_PRICE: Credits = 500;
/// Late enough for every case to be a card's real history: created at 1, listed at 2,
/// transferred at 3 and listed again at 4, for one.
const STORED_REVISION: Revision = 4;

/// Protocol versions of each generation of the verifier: 0 (protocol versions 1 to 13), 1 (14
/// and 15) and the latest version's.
fn protocol_versions() -> [u32; 4] {
    [1, 13, 15, PlatformVersion::latest().protocol_version]
}

struct Fixture {
    drive: Drive,
    contract: DataContract,
    owner: Identity,
    other: Identity,
    platform_version: &'static PlatformVersion,
}

/// A card its owner sells and transfers, on a type without permissions, stored at
/// `protocol_version` owned by `owner` at [`STORED_REVISION`], listed at [`LISTED_PRICE`] when
/// `listed`.
fn fixture(protocol_version: u32, listed: bool) -> Fixture {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = json!({
        "$formatVersion": "0",
        "id": Identifier::from([0x72; 32]).to_string(Encoding::Base58),
        "ownerId": Identifier::from([0x73; 32]).to_string(Encoding::Base58),
        "version": 1,
        "documentSchemas": {
            "card": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "transferable": 1,
                "tradeMode": 1,
                "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
                "required": ["text"],
                "additionalProperties": false
            }
        }
    });
    let contract = DataContract::from_value(
        platform_value::to_value(contract).expect("the contract converts"),
        true,
        platform_version,
    )
    .expect("the contract registers");
    drive
        .insert_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the contract");
    let identity = |seed| {
        let identity = Identity::random_identity(2, Some(seed), platform_version)
            .expect("expected a random identity");
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the identity");
        identity
    };
    let (owner, other) = (identity(81), identity(82));
    let document = Document::V0(DocumentV0 {
        id: Identifier::from(DOCUMENT),
        owner_id: owner.id(),
        properties: BTreeMap::from_iter(
            [("text".to_string(), Value::Text("a card".to_string()))]
                .into_iter()
                .chain(listed.then(|| (PRICE.to_string(), Value::U64(LISTED_PRICE)))),
        ),
        revision: Some(STORED_REVISION),
        ..Default::default()
    });
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type: contract
                    .document_type_for_name("card")
                    .expect("the card type"),
            },
            false,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the card");
    Fixture {
        drive,
        contract,
        owner,
        other,
        platform_version,
    }
}

impl Fixture {
    /// The owner's transfer of the card to `recipient`, which gives it `revision`.
    fn transfer_to(&self, recipient: Identifier, revision: Revision) -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: self.owner.id(),
            transitions: vec![DocumentTransition::Transfer(
                DocumentTransferTransition::V0(DocumentTransferTransitionV0 {
                    base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                        id: Identifier::from(DOCUMENT),
                        identity_contract_nonce: 1,
                        document_type_name: "card".to_string(),
                        data_contract_id: self.contract.id(),
                    }),
                    revision,
                    recipient_owner_id: recipient,
                }),
            )],
            ..Default::default()
        }))
    }

    /// The proof of `transition` a node at the fixture's protocol version makes of the stored
    /// card, verified at that version.
    fn verify(
        &self,
        transition: &StateTransition,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        let proof = self
            .drive
            .prove_state_transition(transition, None, self.platform_version)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(self.contract.clone());
        let known_contracts: &ContractLookupFn = &|_| Ok(Some(contract.clone()));
        Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            transition,
            &BlockInfo::default(),
            &proof,
            known_contracts,
            self.platform_version,
            self.platform_version,
        )
    }

    fn assert_refused(&self, transition: &StateTransition, case: &str) {
        let verified = self.verify(transition);
        assert!(
            matches!(verified, Err(Error::Proof(ProofError::IncorrectProof(_)))),
            "protocol version {}: {case}: expected the proof to be refused, got {verified:?}",
            self.platform_version.protocol_version
        );
    }

    /// The card a verified proof of `transition` holds.
    fn verified_card(&self, transition: &StateTransition, case: &str) -> Document {
        let (_, outcome) = self.verify(transition).unwrap_or_else(|error| {
            panic!(
                "protocol version {}: {case}: expected the proof to verify, got {error:?}",
                self.platform_version.protocol_version
            )
        });
        match outcome.into_result() {
            StateTransitionProofResult::VerifiedDocuments(mut documents) => documents
                .remove(&Identifier::from(DOCUMENT))
                .flatten()
                .expect("the card is proved"),
            other => panic!("expected the documents, got {other:?}"),
        }
    }
}

/// A transfer to the card's owner, to take it off sale, gives it the revision after the stored
/// one. The stored card, still listed, already shows that owner: a proof of it is of the card
/// before the transfer, and is refused.
#[test]
fn should_refuse_the_document_as_it_was_before_a_transfer_to_its_owner() {
    for protocol_version in protocol_versions() {
        let listed = fixture(protocol_version, true);
        listed.assert_refused(
            &listed.transfer_to(listed.owner.id(), STORED_REVISION + 1),
            "a listed card older than the transfer",
        );
        // Unlisted, an older card is still not the one the transfer left
        let unlisted = fixture(protocol_version, false);
        unlisted.assert_refused(
            &unlisted.transfer_to(unlisted.owner.id(), STORED_REVISION + 1),
            "an unlisted card older than the transfer",
        );
    }
}

/// A transfer removes the listing at the revision it gives the card: a card still listed at
/// that revision was written by something else.
#[test]
fn should_refuse_a_document_still_listed_at_the_revision_of_the_transfer() {
    for protocol_version in protocol_versions() {
        let listed = fixture(protocol_version, true);
        listed.assert_refused(
            &listed.transfer_to(listed.owner.id(), STORED_REVISION),
            "a card listed at the revision of the transfer",
        );
    }
}

/// The card a transfer leaves, owned by the recipient at the transfer's revision with no price,
/// verifies: every protocol version's transfer leaves it so.
#[test]
fn should_verify_the_unlisted_document_at_the_revision_of_the_transfer() {
    for protocol_version in protocol_versions() {
        let unlisted = fixture(protocol_version, false);
        let card = unlisted.verified_card(
            &unlisted.transfer_to(unlisted.owner.id(), STORED_REVISION),
            "an unlisted card at the revision of the transfer",
        );
        assert_eq!(card.owner_id(), unlisted.owner.id());
        assert_eq!(card.revision(), Some(STORED_REVISION));
        assert!(!card.properties().contains_key(PRICE));
    }
}

/// A card at a later revision is a later write's: its owner listed it again after the transfer,
/// and the proof of that state verifies.
#[test]
fn should_verify_a_document_listed_again_after_the_transfer() {
    for protocol_version in protocol_versions() {
        let listed = fixture(protocol_version, true);
        let card = listed.verified_card(
            &listed.transfer_to(listed.owner.id(), STORED_REVISION - 1),
            "a card listed again at a later revision",
        );
        assert_eq!(
            card.properties().get(PRICE),
            Some(&Value::U64(LISTED_PRICE))
        );
    }
}

/// The recipient is still the proved owner: a card another identity owns does not show the
/// transfer, at any revision.
#[test]
fn should_refuse_a_document_the_recipient_does_not_own() {
    for protocol_version in protocol_versions() {
        let unlisted = fixture(protocol_version, false);
        for revision in [STORED_REVISION - 1, STORED_REVISION, STORED_REVISION + 1] {
            unlisted.assert_refused(
                &unlisted.transfer_to(unlisted.other.id(), revision),
                "a card its sender still owns",
            );
        }
    }
}
