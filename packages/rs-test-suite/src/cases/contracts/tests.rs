use super::*;
use crate::identity::{key_set, signer};
use dpp::{
    dash_to_credits,
    data_contract::{
        config::v0::DataContractConfigSettersV0,
        serialized_version::DataContractInSerializationFormat,
    },
    identity::{convert_duffs_to_credits, IdentityV0},
    serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
        PlatformSerializableWithPlatformVersion,
    },
    state_transition::{
        data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0,
        StateTransition,
    },
};
use rand::{rngs::StdRng, SeedableRng};

// CheckTx requires the entire registration cost again for each update, even
// if block execution will refuse it. Only a successful write spends that fee.
fn assert_registration_budget(
    name: &str,
    original: &DataContract,
    updates: &[&DataContract],
    pv: &PlatformVersion,
) {
    let case = cases()
        .into_iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no contract case is named {name}"));
    let &[Funding::AssetLock(duffs)] = case.funding else {
        panic!("Expected one asset lock for {}", case.name);
    };
    let credits = convert_duffs_to_credits(duffs).unwrap();
    let minimum = &pv.fee_version.state_transition_min_fees;
    let publication = original.registration_cost(pv).unwrap();
    assert!(
        credits >= publication + minimum.contract_create,
        "{} cannot cover contract creation with {duffs} duffs",
        case.name
    );
    // Every update before the last one is refused, so publication is
    // the only registration already paid when each update is submitted.
    for update in updates {
        let required =
            publication + update.registration_cost(pv).unwrap() + minimum.contract_update;
        assert!(
            credits >= required,
            "{} needs at least {required} credits, declared {duffs} duffs",
            case.name
        );
    }
}

#[test]
fn should_cover_registration_before_rejecting_invalid_positions() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let mut contract = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
        invalid_positions(&mut contract, pv).unwrap();
        assert_registration_budget(
            "contracts::should_refuse_a_contract_with_non_contiguous_property_positions",
            &contract,
            &[],
            pv,
        );
    }
}

#[test]
fn should_cover_publication_and_registration_of_each_update() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let original = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
        assert_registration_budget(
            "contracts::should_publish_and_fetch_a_data_contract",
            &original,
            &[],
            pv,
        );
        let mut skipped = original.clone();
        skipped.set_version(original.version() + 2);
        let mut incompatible = original.clone();
        remove_identifier_field(&mut incompatible, pv).unwrap();
        incompatible.increment_version();
        let mut updated = original.clone();
        updated.increment_version();
        add_document_type(&mut updated, pv).unwrap();
        assert_registration_budget(
            "contracts::should_update_a_data_contract_and_keep_its_history",
            &original,
            &[&skipped, &incompatible, &updated],
            pv,
        );
    }
}

#[test]
fn should_cover_publication_and_registration_of_each_padded_update() {
    let pv = PlatformVersion::latest();
    let original = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
    let small = padded_update(original.clone(), 1_000, pv).unwrap();
    let large = padded_update(original.clone(), 90_000, pv).unwrap();
    assert_registration_budget(
        "contracts::should_charge_archive_fees_for_a_refused_contract_update",
        &original,
        &[&small, &large],
        pv,
    );
}

// From protocol version 18 on somebody has to have twice the metered fee of a large update, besides
// its registration, although a block refuses the update and only charges for keeping its bytes.
#[test]
fn should_cover_what_a_large_update_has_to_be_able_to_pay() {
    let pv = PlatformVersion::latest();
    let original = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
    let small = padded_update(original.clone(), 1_000, pv).unwrap();
    let large = padded_update(original.clone(), 90_000, pv).unwrap();
    let bytes = |contract: &DataContract| {
        let bytes = contract.serialize_to_bytes_with_platform_version(pv);
        bytes.unwrap().len() as u64
    };
    let fees = &pv.fee_version;
    let archived = fees.archive.transaction_credit_per_byte;
    let stored = fees.storage.storage_disk_usage_credit_per_byte
        + fees.storage.storage_processing_credit_per_byte
        + archived;
    let paid = original.registration_cost(pv).unwrap()
        + bytes(&original) * stored
        + bytes(&small) * archived;
    let needed = large.registration_cost(pv).unwrap() + 2 * bytes(&large) * stored;
    // The identity, the trees of the document types, seeks, hashes and the reserve took 0.0129 DASH
    // on a local network.
    let required = paid + needed + dash_to_credits!(0.013);
    let credits = convert_duffs_to_credits(ARCHIVE_DUFFS).unwrap();
    assert!(credits >= required, "needs {required} of {credits}");
}

#[test]
fn should_reject_a_published_contract_with_changed_configuration() {
    let expected =
        nice_documents(Identifier::from([42; 32]), 1, PlatformVersion::latest()).unwrap();
    check_published(&expected, &expected, &expected, PlatformVersion::latest()).unwrap();
    let mut changed = expected.clone();
    changed.config_mut().set_keeps_history(false);
    changed.config_mut().set_can_be_deleted(true);
    changed.config_mut().set_readonly(true);
    assert!(check_published(&expected, &changed, &changed, PlatformVersion::latest()).is_err());
}

#[test]
fn should_bound_both_archive_charges_and_the_hash_fee_delta() {
    let small = Charge {
        bytes: 6000,
        credits: 6000 * 6750 + 1,
    };
    let delta = 89_000;
    let large = Charge {
        bytes: 95000,
        credits: small.credits + delta * 6750 + (delta / 64) * 5000,
    };
    let max = Charge {
        credits: small.credits + delta * 6750 + delta.div_ceil(64) * 5000 + delta * 20,
        ..large
    };
    check_archive_fees(small, large, PlatformVersion::latest()).unwrap();
    check_archive_fees(small, max, PlatformVersion::latest()).unwrap();
    assert!(check_archive_fees(
        small,
        Charge {
            credits: large.credits - 1,
            ..large
        },
        PlatformVersion::latest()
    )
    .is_err());
    assert!(check_archive_fees(
        small,
        Charge {
            credits: max.credits + 1,
            ..max
        },
        PlatformVersion::latest()
    )
    .is_err());
    assert!(check_archive_fees(
        Charge {
            credits: small.credits - 1,
            ..small
        },
        large,
        PlatformVersion::latest()
    )
    .is_err());
    assert!(check_archive_fees(
        small,
        Charge {
            bytes: 100000,
            ..large
        },
        PlatformVersion::latest()
    )
    .is_err());
    assert!(check_archive_fees(
        small,
        Charge {
            credits: 0,
            ..large
        },
        PlatformVersion::latest()
    )
    .is_err());
}

#[test]
fn should_price_the_archive_bounds_from_the_fee_table_of_the_version() {
    let mut repriced = PlatformVersion::latest().clone();
    repriced.fee_version.archive.transaction_credit_per_byte = 100;
    repriced.fee_version.hashing.sha256_per_block = 10;
    repriced.fee_version.storage.storage_load_credit_per_byte = 1;
    let small = Charge {
        bytes: 6000,
        credits: 6000 * 100 + 1,
    };
    let delta = 89_000;
    let large = Charge {
        bytes: 95_000,
        credits: small.credits + delta * 100 + (delta / 64) * 10,
    };
    check_archive_fees(small, large, &repriced).unwrap();
    assert!(check_archive_fees(small, large, PlatformVersion::latest()).is_err());
}

#[test]
fn should_ignore_only_platform_stamps_when_comparing_history() {
    let original =
        nice_documents(Identifier::from([42; 32]), 1, PlatformVersion::latest()).unwrap();
    let mut changed = original.clone();
    changed.set_created_at(Some(55));
    changed.set_updated_at(Some(60));
    changed.set_created_at_block_height(Some(6));
    changed.set_updated_at_block_height(Some(7));
    changed.set_created_at_epoch(Some(1));
    changed.set_updated_at_epoch(Some(2));
    let pv = PlatformVersion::latest();
    let expected = without_stamps(&original, pv).unwrap();
    assert_eq!(without_stamps(&changed, pv).unwrap(), expected);
    changed.increment_version();
    assert_ne!(without_stamps(&changed, pv).unwrap(), expected);
}

#[tokio::test]
async fn should_keep_the_invalid_position_and_archive_padding_on_the_wire() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let keys = key_set(&mut StdRng::seed_from_u64(33), pv).unwrap();
        let id = Identifier::from([77; 32]);
        let identity: Identity = IdentityV0 {
            id,
            public_keys: keys
                .iter()
                .enumerate()
                .map(|(i, (k, _))| (i as u32, k.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        }
        .into();
        let partial = identity.into_partial_identity_info();
        let signer = signer(&keys);
        let original = nice_documents(id, 1, pv).unwrap();
        let mut invalid = original.clone();
        invalid_positions(&mut invalid, pv).unwrap();
        let create = DataContractCreateTransition::new_from_data_contract(
            invalid, 1, &partial, 1, &signer, pv, None,
        )
        .await
        .unwrap();
        let StateTransition::DataContractCreate(create) = create else {
            panic!("expected create")
        };
        let carried = create.data_contract();
        let schema = if let Some(definitions) = carried.document_definitions() {
            definitions["niceDocument"].to_schema(pv).unwrap()
        } else {
            carried.document_schemas()["niceDocument"].clone()
        };
        assert_eq!(
            schema
                .get_value_at_path("properties.name.position")
                .unwrap()
                .as_integer::<u64>(),
            Some(5)
        );
        let mut updated = original.clone();
        add_document_type(&mut updated, pv).unwrap();
        assert!(updated.has_document_type_for_name("myAwesomeDocument"));
        if pv.protocol_version >= 16 {
            let large = padded_update(original, 90_000, pv).unwrap();
            let transition = DataContractUpdateTransition::new_from_data_contract(
                large, &partial, 1, 1, 0, &signer, pv, None,
            )
            .await
            .unwrap();
            let bytes = transition.serialize_to_bytes().unwrap().len();
            assert!((90_000..=99_999).contains(&bytes), "{bytes}");
        }
    }
}

#[test]
fn should_compare_the_submitted_schemas_with_their_wire_representation() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let mut original = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
        for update in [false, true] {
            if update {
                original.increment_version();
                add_document_type(&mut original, pv).unwrap();
            }
            let wire = DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &original, pv,
            )
            .unwrap();
            let decoded =
                DataContract::try_from_platform_versioned(wire, true, &mut vec![], pv).unwrap();
            assert!(
                without_stamps(&decoded, pv).unwrap() == without_stamps(&original, pv).unwrap(),
                "Contract equality at protocol {} after update {update}",
                pv.protocol_version
            );
            check_published(&original, &decoded, &decoded, pv).unwrap();
        }
    }
}

#[test]
fn should_compare_published_schemas_across_the_storage_round_trip() -> Result<()> {
    let version = PlatformVersion::latest();
    let expected = nice_documents(Identifier::from([42; 32]), 1, version)?;
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &expected, version,
    )?;
    let published = DataContract::try_from_platform_versioned(carried, true, &mut vec![], version)?;
    let bytes = published.serialize_to_storage_bytes(version)?;
    let fetched = DataContract::versioned_deserialize_trusted(&bytes, false, version)?;
    assert_eq!(fetched, published);
    assert!(expected.document_types()["niceDocument"]
        .definition()
        .is_none());
    assert!(fetched.document_types()["niceDocument"]
        .definition()
        .is_some());
    check_published(&expected, &published, &fetched, version)?;

    let mut changed = fetched.clone();
    changed.document_types_mut().remove("niceDocument").unwrap();
    assert!(check_published(&expected, &changed, &changed, version).is_err());
    assert!(check_published(&expected, &changed, &fetched, version).is_err());
    changed.document_types_mut().insert(
        "niceDocument".into(),
        fetched.document_types()["indexedDocument"].clone(),
    );
    assert!(check_published(&expected, &changed, &changed, version).is_err());
    Ok(())
}
