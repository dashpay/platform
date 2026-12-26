use super::{contracts::check_published, documents::put, identities::update};
use crate::{
    case,
    context::{CaseContext, WriteKind},
    fixtures::contracts::contacts,
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
};
use anyhow::{ensure, Context, Result};
use dash_sdk::platform::{
    documents::transitions::{
        DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentReplaceResult,
        DocumentReplaceTransitionBuilder,
    },
    identities_contract_keys_query::IdentitiesContractKeysQuery,
    DocumentQuery, Fetch,
};
use dpp::{
    data_contract::accessors::v0::DataContractV0Getters,
    document::{
        document_methods::DocumentMethodsV0, Document, DocumentV0Getters, DocumentV0Setters,
    },
    identity::{
        accessors::IdentityGettersV0, contract_bounds::ContractBounds,
        identities_contract_keys::IdentitiesContractKeys,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, IdentityPublicKey, KeyType,
        Purpose, SecurityLevel,
    },
    platform_value::Value,
    prelude::{DataContract, Identifier},
    version::PlatformVersion,
};
use rand::{rngs::StdRng, SeedableRng};
use std::{collections::BTreeMap, sync::Arc};

const BOB_KEYS: &str =
    "Bob adds contract-bound keys; `getIdentitiesContractKeys` returns one of each purpose";

pub fn cases() -> Vec<Case> {
    vec![Case {
        requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
        core_blocks: 2,
        funding: &[
            Funding::AssetLock(20_000_000),
            Funding::AssetLock(2_000_000),
        ],
        steps: &[
            "Bob's identity",
            "publish the contacts contract",
            "Bob's profile",
            BOB_KEYS,
            "Alice's identity",
            "Alice's profile",
            "Alice replaces her profile, revision 2",
            "Bob's contact request",
            "Alice's approval",
            "Alice deletes her approval",
        ],
        ..case!(
            "dashpay::should_exchange_contact_requests_between_two_identities",
            Full,
            [
                "contacts#1",
                "contacts#2",
                "contacts#3",
                "contacts#4",
                "contacts#5",
                "contacts#6",
                "contacts#7",
                "contacts#8",
                "contacts#9",
                "contacts#10"
            ],
            exchange
        )
    }]
}

fn contact_key(
    rng: &mut StdRng,
    contract: Identifier,
    id: u32,
    purpose: Purpose,
    platform_version: &PlatformVersion,
) -> Result<(IdentityPublicKey, [u8; 32])> {
    Ok(IdentityPublicKey::random_key_with_known_attributes(
        id,
        rng,
        purpose,
        SecurityLevel::MEDIUM,
        KeyType::ECDSA_SECP256K1,
        Some(ContractBounds::SingleContractDocumentType {
            id: contract,
            document_type_name: "contact".into(),
        }),
        platform_version,
    )?)
}

async fn add_contact_keys(
    ctx: &CaseContext,
    bob: &mut TestIdentity,
    contract: Identifier,
) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let id = bob.identity.id();
    let mut rng = StdRng::from_entropy();
    let mut keys = BTreeMap::new();
    let purposes = [Purpose::ENCRYPTION, Purpose::DECRYPTION];
    let count = bob.identity.public_keys().len() as u32;
    for (offset, purpose) in purposes.into_iter().enumerate() {
        let (key, private) = contact_key(
            &mut rng,
            contract,
            count + offset as u32 + 1,
            purpose,
            sdk.version(),
        )?;
        bob.signer.add_identity_public_key(key.clone(), private);
        keys.insert(purpose, key);
    }
    let (stored, _) = update(ctx, bob, keys.values().cloned().collect(), vec![]).await?;
    bob.identity = stored;
    let query = IdentitiesContractKeysQuery::new(
        vec![id],
        contract,
        Some("contact".into()),
        purposes.to_vec(),
    )?;
    let found = ctx
        .eventually("Bob's bound contact keys", || async {
            let result = IdentitiesContractKeys::fetch(sdk, query.clone()).await?;
            Ok(result.filter(|map| {
                map.get(&id).is_some_and(|entries| {
                    purposes
                        .iter()
                        .all(|p| entries.get(p).is_some_and(Option::is_some))
                })
            }))
        })
        .await?;
    // The query returns one optional current key per requested purpose.
    let expected = keys.into_iter().map(|(p, key)| (p, Some(key))).collect();
    ensure!(
        found == BTreeMap::from([(id, expected)]),
        "Unexpected contact keys for Bob"
    );
    Ok(())
}

async fn create_and_fetch(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    name: &str,
    owner: &TestIdentity,
    properties: BTreeMap<String, Value>,
) -> Result<Document> {
    let written = put(ctx, contract, name, owner, properties).await?;
    let query = DocumentQuery::new(contract.clone(), name)?.with_document_id(written.id_ref());
    let stored = ctx
        .eventually(name, || async {
            Ok(Document::fetch(&ctx.e2e().sdk, query.clone()).await?)
        })
        .await?;
    ensure!(
        stored == written && stored.revision() == Some(1),
        "Fetched {name} differs from the created document"
    );
    Ok(stored)
}

fn profile(avatar: &str, about: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("avatarUrl".into(), Value::Text(avatar.into())),
        ("about".into(), Value::Text(about.into())),
    ])
}

fn contact(sender: &TestIdentity, recipient: &TestIdentity) -> Result<BTreeMap<String, Value>> {
    let master = sender
        .identity
        .get_public_key_by_id(0)
        .context("Missing master key")?;
    Ok(BTreeMap::from([
        (
            "toUserId".into(),
            Value::Identifier(recipient.identity.id().to_buffer()),
        ),
        ("publicKey".into(), Value::Bytes(master.data().to_vec())),
    ]))
}

async fn exchange(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    ctx.step("Bob's identity")?;
    let mut bob = ctx.new_identity(20_000_000).await?;

    ctx.step("publish the contacts contract")?;
    let expected = contacts(bob.identity.id(), sdk.version())?;
    let contract = Arc::new(ctx.publish_contract(&expected, &bob).await?);
    let fetched = ctx
        .eventually("contacts contract", || async {
            Ok(DataContract::fetch(sdk, contract.id()).await?)
        })
        .await?;
    check_published(&expected, &contract, &fetched, sdk.version())?;

    ctx.step("Bob's profile")?;
    create_and_fetch(
        &ctx,
        &contract,
        "profile",
        &bob,
        profile("http://test.com/bob.jpg", "This is story about me"),
    )
    .await?;

    ctx.step(BOB_KEYS)?;
    add_contact_keys(&ctx, &mut bob, contract.id()).await?;

    ctx.step("Alice's identity")?;
    let alice = ctx.new_identity(2_000_000).await?;
    ctx.step("Alice's profile")?;
    let mut revised = create_and_fetch(
        &ctx,
        &contract,
        "profile",
        &alice,
        profile("http://test.com/alice.jpg", "I am Alice"),
    )
    .await?;

    ctx.step("Alice replaces her profile, revision 2")?;
    revised.set(
        "avatarUrl",
        Value::Text("http://test.com/alice2.jpg".into()),
    );
    revised.increment_revision()?;
    let replace =
        DocumentReplaceTransitionBuilder::new(contract.clone(), "profile".into(), revised.clone());
    ctx.permit_broadcast()?;
    let result = sdk
        .document_replace_with_wait_result(replace, &alice.keys[1].0, &alice.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentReplace)?;
    let DocumentReplaceResult::Document(updated) = result.value;
    ensure!(
        updated == revised && updated.revision() == Some(2),
        "Unexpected profile after replacement"
    );
    let query = DocumentQuery::new(contract.clone(), "profile")?.with_document_id(revised.id_ref());
    let stored = ctx
        .eventually("Alice's revised profile", || async {
            Ok(Document::fetch(sdk, query.clone())
                .await?
                .filter(|doc| doc.revision() == Some(2)))
        })
        .await?;
    ensure!(
        stored == updated,
        "Fetched profile differs from replacement"
    );

    ctx.step("Bob's contact request")?;
    create_and_fetch(&ctx, &contract, "contact", &bob, contact(&bob, &alice)?).await?;
    ctx.step("Alice's approval")?;
    let approval =
        create_and_fetch(&ctx, &contract, "contact", &alice, contact(&alice, &bob)?).await?;

    ctx.step("Alice deletes her approval")?;
    let query =
        DocumentQuery::new(contract.clone(), "contact")?.with_document_id(approval.id_ref());
    let delete =
        DocumentDeleteTransitionBuilder::from_document(contract, "contact".into(), &approval);
    ctx.permit_broadcast()?;
    let result = sdk
        .document_delete_with_wait_result(delete, &alice.keys[1].0, &alice.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentDelete)?;
    let DocumentDeleteResult::Deleted(id) = result.value;
    ensure!(id == approval.id(), "Deleted the wrong contact");
    ctx.eventually("absence of Alice's approval", || async {
        let (document, metadata) = Document::fetch_with_metadata(sdk, query.clone(), None).await?;
        Ok((metadata.height >= result.metadata.height && document.is_none()).then_some(()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;

    #[test]
    fn should_allow_the_two_bound_secp256k1_keys_on_both_protocols() {
        let mut rng = StdRng::seed_from_u64(3);
        let contract = Identifier::from([42; 32]);
        for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let mut keys = vec![];
            for (id, purpose) in [(5, Purpose::ENCRYPTION), (6, Purpose::DECRYPTION)] {
                let (key, _) = contact_key(&mut rng, contract, id, purpose, pv).unwrap();
                assert_eq!(key.key_type(), KeyType::ECDSA_SECP256K1);
                assert_eq!(key.security_level(), SecurityLevel::MEDIUM);
                assert_eq!(key.purpose(), purpose);
                assert_eq!(
                    key.contract_bounds(),
                    Some(&ContractBounds::SingleContractDocumentType {
                        id: contract,
                        document_type_name: "contact".into(),
                    })
                );
                keys.push(IdentityPublicKeyInCreation::from(&key));
            }
            let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &keys, false, pv,
            )
            .unwrap();
            assert!(result.is_valid(), "{result:?}");
        }
    }
}
