//! Proofs of writes to a document type with permissions (protocol version 16): its documents
//! may be replaced or repriced by an identity other than their owner, in the owner's name, and
//! a replace may keep the document's listing. The verifier takes the owner and the price from
//! the proved document there, and reports such a proof as the affected state.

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
use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::DocumentPurchaseTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::DocumentUpdatePriceTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::{
    DocumentDeleteTransition, DocumentPurchaseTransition, DocumentTransferTransition,
    DocumentUpdatePriceTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_replace_transition::{
    DocumentReplaceTransition, DocumentReplaceTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use serde_json::json;
use std::sync::Arc;

const DOCUMENT: [u8; 32] = [0x61; 32];
const LISTED_PRICE: Credits = 500;

struct Fixture {
    drive: Drive,
    contract: DataContract,
    owner: Identity,
    grantee: Identity,
}

/// A note anyone edits and whose owner reprices and transfers it, stored owned by `owner`, at
/// revision 2, with `text` and listed at [`LISTED_PRICE`]: the state a grantee's replace leaves
/// behind once it kept the listing.
fn fixture() -> Fixture {
    fixture_listed(true)
}

/// [`fixture`], listed at [`LISTED_PRICE`] or unlisted.
fn fixture_listed(listed: bool) -> Fixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let contract = json!({
        "$formatVersion": "1",
        "id": Identifier::from([0x62; 32]).to_string(Encoding::Base58),
        "ownerId": Identifier::from([0x63; 32]).to_string(Encoding::Base58),
        "version": 1,
        "config": { "$formatVersion": "1" },
        "documentSchemas": {
            "note": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "transferable": 1,
                "tradeMode": 1,
                "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
                "required": ["text"],
                "additionalProperties": false,
                "permissions": {
                    "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                    "anyoneEdits": { "roles": "$authenticated", "actions": ["replace"], "fields": ["text"] },
                    "ownerPrices": { "roles": "$owner", "actions": ["update_price"] },
                    "ownerTransfers": { "roles": "$owner", "actions": ["transfer"] },
                    "anyoneBuys": { "roles": "$authenticated", "actions": ["purchase"] }
                }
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
    let (owner, grantee) = (identity(71), identity(72));
    let document = Document::V0(DocumentV0 {
        id: Identifier::from(DOCUMENT),
        owner_id: owner.id(),
        properties: BTreeMap::from_iter(
            [("text".to_string(), Value::Text("edited".to_string()))]
                .into_iter()
                .chain(listed.then(|| (PRICE.to_string(), Value::U64(LISTED_PRICE)))),
        ),
        revision: Some(2),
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
                    .document_type_for_name("note")
                    .expect("the note type"),
            },
            false,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the note");
    Fixture {
        drive,
        contract,
        owner,
        grantee,
    }
}

impl Fixture {
    fn batch(&self, signer: Identifier, transition: DocumentTransition) -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: signer,
            transitions: vec![transition],
            ..Default::default()
        }))
    }

    fn base(&self) -> DocumentBaseTransition {
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from(DOCUMENT),
            identity_contract_nonce: 1,
            document_type_name: "note".to_string(),
            data_contract_id: self.contract.id(),
        })
    }

    fn replace_by(&self, signer: Identifier) -> StateTransition {
        self.replace_with_text_by(signer, "edited")
    }

    fn replace_with_text_by(&self, signer: Identifier, text: &str) -> StateTransition {
        self.batch(
            signer,
            DocumentTransition::Replace(DocumentReplaceTransition::V0(
                DocumentReplaceTransitionV0 {
                    base: self.base(),
                    revision: 2,
                    data: BTreeMap::from([("text".to_string(), Value::Text(text.to_string()))]),
                },
            )),
        )
    }

    /// The prover's proof of `transition`, verified at `platform_version`.
    fn verify(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        self.verify_made_at(transition, platform_version, platform_version)
    }

    /// The prover's proof of `transition`, taken as made at `producer` and verified at `caller`.
    fn verify_made_at(
        &self,
        transition: &StateTransition,
        producer: &PlatformVersion,
        caller: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        let proof = self
            .drive
            .prove_state_transition(transition, None, PlatformVersion::latest())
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
            producer,
            caller,
        )
    }

    fn reprice_by(
        &self,
        signer: Identifier,
        price: Credits,
        revision: Revision,
    ) -> StateTransition {
        self.batch(
            signer,
            DocumentTransition::UpdatePrice(DocumentUpdatePriceTransition::V0(
                DocumentUpdatePriceTransitionV0 {
                    base: self.base(),
                    revision,
                    price,
                },
            )),
        )
    }

    fn transfer_by(
        &self,
        signer: Identifier,
        recipient: Identifier,
        revision: Revision,
    ) -> StateTransition {
        self.batch(
            signer,
            DocumentTransition::Transfer(DocumentTransferTransition::V0(
                DocumentTransferTransitionV0 {
                    base: self.base(),
                    revision,
                    recipient_owner_id: recipient,
                },
            )),
        )
    }

    fn purchase_by(&self, buyer: Identifier, revision: Revision) -> StateTransition {
        self.batch(
            buyer,
            DocumentTransition::Purchase(DocumentPurchaseTransition::V0(
                DocumentPurchaseTransitionV0 {
                    base: self.base(),
                    revision,
                    price: LISTED_PRICE,
                },
            )),
        )
    }
}

/// A grantee's replace of a document it does not own, which kept the listing, verifies: the
/// owner and the price are the proved document's. The proof cannot tell this signer's replace
/// from another's leaving the same document, so it proves the affected state only.
#[test]
fn should_verify_a_grantees_replace_by_the_proved_owner_and_price() {
    let fixture = fixture();
    let replace = fixture.replace_by(fixture.grantee.id());
    let (_, outcome) = fixture
        .verify(&replace, PlatformVersion::latest())
        .expect("the replace verifies");
    assert!(
        !outcome.is_execution_proved(),
        "a replace on a type with permissions proves the affected state: {outcome:?}"
    );
    match outcome.into_result() {
        StateTransitionProofResult::VerifiedDocuments(documents) => {
            let document = documents[&Identifier::from(DOCUMENT)]
                .clone()
                .expect("the document is proved");
            assert_eq!(document.owner_id(), fixture.owner.id());
            assert_eq!(
                document.properties().get(PRICE),
                Some(&Value::U64(LISTED_PRICE))
            );
        }
        other => panic!("expected the documents, got {other:?}"),
    }
    // The owner's replace verifies the same way
    assert!(fixture
        .verify(
            &fixture.replace_by(fixture.owner.id()),
            PlatformVersion::latest()
        )
        .is_ok());
}

/// The owner and the price are all a replace on a type with permissions takes from the proof:
/// a replace whose data the proved document does not hold is refused.
#[test]
fn should_refuse_a_grantees_replace_whose_data_the_proof_does_not_hold() {
    let fixture = fixture();
    let rewritten = fixture.replace_with_text_by(fixture.grantee.id(), "rewritten");
    let verified = fixture.verify(&rewritten, PlatformVersion::latest());
    assert!(
        matches!(verified, Err(Error::Proof(_))),
        "expected the proof to be refused, got {verified:?}"
    );
}

/// What a transfer, a price update and a purchase must have done is still checked on a type
/// with permissions: the proved owner is the recipient, the proved price the one requested, and
/// the proved owner the buyer.
#[test]
fn should_keep_checking_transfers_price_updates_and_purchases() {
    let fixture = fixture();
    let transfer = fixture.batch(
        fixture.owner.id(),
        DocumentTransition::Transfer(DocumentTransferTransition::V0(
            DocumentTransferTransitionV0 {
                base: fixture.base(),
                revision: 2,
                recipient_owner_id: fixture.grantee.id(),
            },
        )),
    );
    let reprice = fixture.batch(
        fixture.owner.id(),
        DocumentTransition::UpdatePrice(DocumentUpdatePriceTransition::V0(
            DocumentUpdatePriceTransitionV0 {
                base: fixture.base(),
                revision: 2,
                price: LISTED_PRICE + 1,
            },
        )),
    );
    let purchase = fixture.batch(
        fixture.grantee.id(),
        DocumentTransition::Purchase(DocumentPurchaseTransition::V0(
            DocumentPurchaseTransitionV0 {
                base: fixture.base(),
                revision: 2,
                price: LISTED_PRICE,
            },
        )),
    );
    for (name, transition) in [
        ("transfer", transfer),
        ("price update", reprice),
        ("purchase", purchase),
    ] {
        assert!(
            matches!(
                fixture.verify(&transition, PlatformVersion::latest()),
                Err(Error::Proof(ProofError::IncorrectProof(_)))
            ),
            "{name}: a proof of what it did not do is refused"
        );
    }
    // The price update the proof does hold verifies, as the affected state
    let reprice = fixture.batch(
        fixture.owner.id(),
        DocumentTransition::UpdatePrice(DocumentUpdatePriceTransition::V0(
            DocumentUpdatePriceTransitionV0 {
                base: fixture.base(),
                revision: 2,
                price: LISTED_PRICE,
            },
        )),
    );
    let (_, outcome) = fixture
        .verify(&reprice, PlatformVersion::latest())
        .expect("the price update verifies");
    assert!(!outcome.is_execution_proved());
}

/// A proof is read by the write rules of the protocol version that made it, which the caller's
/// own verifier generation cannot strengthen: a caller at protocol version 15 learns from a
/// proof made at 16 only the state a replace or a price update leaves on a type with
/// permissions, as the generation of 16 reports it. Where neither version writes in the
/// owner's name, the signer is still expected to own what it replaces.
#[test]
fn should_verify_a_proof_by_the_write_rules_of_the_version_that_made_it() {
    let fixture = fixture();
    let caller = PlatformVersion::get(15).expect("expected protocol version 15");
    let replace = fixture.replace_by(fixture.grantee.id());
    for (name, transition) in [
        ("replace", replace.clone()),
        (
            "price update",
            fixture.reprice_by(fixture.owner.id(), LISTED_PRICE, 2),
        ),
    ] {
        let (_, outcome) = fixture
            .verify_made_at(&transition, PlatformVersion::latest(), caller)
            .unwrap_or_else(|error| panic!("{name}: expected the proof to verify, got {error:?}"));
        assert!(
            !outcome.is_execution_proved(),
            "{name}: a proof made at protocol version 16 proves the affected state: {outcome:?}"
        );
    }
    assert!(fixture.verify_made_at(&replace, caller, caller).is_err());
}

/// On a type with permissions another identity may transfer or delete a document, and its
/// transfer to an identity leaves what that identity's purchase does: the proved document, or
/// its absence, does not tell which write left it, so a transfer, a delete and a purchase
/// verify as the affected state only.
#[test]
fn should_prove_a_transfer_a_delete_and_a_purchase_on_a_type_with_permissions_as_the_affected_state(
) {
    let fixture = fixture_listed(false);
    let delete = fixture.batch(
        fixture.grantee.id(),
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: Identifier::from([0x64; 32]),
                identity_contract_nonce: 1,
                document_type_name: "note".to_string(),
                data_contract_id: fixture.contract.id(),
            }),
        })),
    );
    for (name, transition) in [
        (
            "transfer",
            fixture.transfer_by(fixture.grantee.id(), fixture.owner.id(), 2),
        ),
        ("delete", delete),
        ("purchase", fixture.purchase_by(fixture.owner.id(), 2)),
    ] {
        let (_, outcome) = fixture
            .verify(&transition, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("{name}: expected the proof to verify, got {error:?}"));
        assert!(
            !outcome.is_execution_proved(),
            "{name}: a write on a type with permissions proves the affected state: {outcome:?}"
        );
    }
}

/// A transfer, a price update and a purchase on a type with permissions leave the document at
/// the revision they give it, unlisted after a transfer or a purchase: a proved document older
/// than that revision, or still listed at it, is not what the write left. A later revision is a
/// later write's, whose state is proved.
#[test]
fn should_refuse_a_document_older_than_the_write_or_listed_at_its_revision() {
    let listed = fixture();
    let (owner, grantee) = (listed.owner.id(), listed.grantee.id());
    for (name, transition) in [
        ("older transfer", listed.transfer_by(grantee, owner, 3)),
        (
            "older price update",
            listed.reprice_by(owner, LISTED_PRICE, 3),
        ),
        ("older purchase", listed.purchase_by(owner, 3)),
        ("listed transfer", listed.transfer_by(grantee, owner, 2)),
        ("listed purchase", listed.purchase_by(owner, 2)),
    ] {
        let verified = listed.verify(&transition, PlatformVersion::latest());
        assert!(
            matches!(verified, Err(Error::Proof(ProofError::IncorrectProof(_)))),
            "{name}: expected the proof to be refused, got {verified:?}"
        );
    }
    for (name, transition) in [
        ("later transfer", listed.transfer_by(grantee, owner, 1)),
        ("later purchase", listed.purchase_by(owner, 1)),
        (
            "price update at its revision",
            listed.reprice_by(owner, LISTED_PRICE, 2),
        ),
    ] {
        assert!(
            listed
                .verify(&transition, PlatformVersion::latest())
                .is_ok(),
            "{name}: expected the proof to verify"
        );
    }
    let unlisted = fixture_listed(false);
    for (name, transition) in [
        (
            "transfer",
            unlisted.transfer_by(grantee, unlisted.owner.id(), 2),
        ),
        ("purchase", unlisted.purchase_by(unlisted.owner.id(), 2)),
    ] {
        assert!(
            unlisted
                .verify(&transition, PlatformVersion::latest())
                .is_ok(),
            "{name}: expected the proof of an unlisted document at its revision to verify"
        );
    }
}
