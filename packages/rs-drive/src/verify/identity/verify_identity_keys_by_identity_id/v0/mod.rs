use crate::drive::balances::balance_path;
use crate::drive::identity::{identity_key_tree_path, identity_path_vec, IdentityRootStructure};
use crate::drive::Drive;

use crate::error::proof::ProofError;
use crate::error::Error;

use crate::drive::identity::key::fetch::{IdentityKeysRequest, KeyRequestType};
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, PartialIdentity};

use dpp::prelude::Revision;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::version::PlatformVersion;
use grovedb::{GroveDb, PathQuery};
use integer_encoding::VarInt;
use std::collections::BTreeMap;

impl Drive {
    /// Verifies the identity keys of a user by their identity ID.
    ///
    /// # Parameters
    ///
    /// - `proof`: A byte slice representing the proof of authentication from the user.
    /// - `is_proof_subset`: A boolean indicating whether the proof is a subset.
    /// - `identity_id`: A 32-byte array representing the identity ID of the user.
    ///
    /// # Returns
    ///
    /// If the verification is successful, it returns a `Result` with a tuple of `RootHash` and
    /// an `Option` of `PartialIdentity`. The `RootHash` represents the root hash of GroveDB,
    /// and the `Option<PartialIdentity>` represents the partial identity of the user if it exists.
    ///
    /// # Errors
    ///
    /// Returns an `Error` if:
    ///
    /// - The proof of authentication is not valid.
    /// - The identity ID does not correspond to a valid partial identity.
    /// - The keys information is missing or incorrect.
    ///
    #[inline(always)]
    pub(super) fn verify_identity_keys_by_identity_id_v0(
        proof: &[u8],
        key_request: IdentityKeysRequest,
        with_revision: bool,
        with_balance: bool,
        is_proof_subset: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<PartialIdentity>), Error> {
        let identity_id = key_request.identity_id;
        // A search reads the keys through the key index, so it finds them at the places of the
        // kinds it names. No other request names a kind, so for every request that existed
        // before protocol version 16 this is empty and the verification is what it was.
        let kind_paths: Vec<_> = match &key_request.request_type {
            KeyRequestType::KeysOfKinds(kinds) => kinds
                .keys()
                .map(|kind| (kind.index_path(&identity_id), *kind))
                .collect(),
            _ => vec![],
        };
        let keys_path_query = key_request.into_path_query();
        let mut path_queries = vec![&keys_path_query];

        let revision_path_query = Drive::identity_revision_query(&identity_id);
        let balance_path_query = Drive::balance_for_identity_id_query(identity_id);

        if with_balance {
            path_queries.push(&balance_path_query);
        }
        if with_revision {
            path_queries.push(&revision_path_query);
        }

        let path_query = PathQuery::merge(path_queries, &platform_version.drive.grove_version)?;
        let (root_hash, proved_values) = if is_proof_subset {
            GroveDb::verify_subset_query(proof, &path_query, &platform_version.drive.grove_version)?
        } else {
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?
        };

        let mut loaded_public_keys = BTreeMap::<KeyID, IdentityPublicKey>::new();
        let mut balance = None;
        let mut revision = None;

        let identity_keys_path = identity_key_tree_path(identity_id.as_slice());
        let identity_balance_path = balance_path();
        let identity_path = identity_path_vec(&identity_id);

        for proved_key_value in proved_values {
            let (path, key, maybe_element) = proved_key_value;
            if path == identity_keys_path {
                if let Some(element) = maybe_element {
                    let item_bytes = element.into_item_bytes().map_err(Error::from)?;
                    let key = IdentityPublicKey::deserialize_from_bytes_untrusted(&item_bytes)?;
                    loaded_public_keys.insert(key.id(), key);
                } else {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "we received an absence proof for a key but didn't request one".to_string(),
                    )));
                }
            } else if let Some((_, kind)) =
                kind_paths.iter().find(|(kind_path, _)| *kind_path == path)
            {
                let element = maybe_element.ok_or(Error::Proof(ProofError::CorruptedProof(
                    "a search for keys was answered with an absent key".to_string(),
                )))?;
                let item_bytes = element.into_item_bytes().map_err(Error::from)?;
                let public_key = IdentityPublicKey::deserialize_from_bytes_untrusted(&item_bytes)?;
                if !kind.holds(&public_key) || public_key.id().encode_var_vec() != key {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "the key index of an identity names a key of another kind".to_string(),
                    )));
                }
                loaded_public_keys.insert(public_key.id(), public_key);
            } else if path == identity_balance_path && key == identity_id {
                if let Some(grovedb::Element::SumItem(identity_balance, _)) = maybe_element {
                    balance = Some(identity_balance as u64);
                } else {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "balance proof must be an existing sum item".to_string(),
                    )));
                }
            } else if path == identity_path
                && key == [IdentityRootStructure::IdentityTreeRevision as u8]
            {
                if let Some(element) = maybe_element {
                    let item_bytes = element.into_item_bytes().map_err(Error::from)?;
                    revision = Some(Revision::from_be_bytes(
                        item_bytes.as_slice().try_into().map_err(|_| {
                            Error::Proof(ProofError::IncorrectValueSize(
                                "expecting 8 bytes of data for revision",
                            ))
                        })?,
                    ));
                } else {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "we received an absence proof for a revision but didn't request one"
                            .to_string(),
                    )));
                }
            } else {
                return Err(Error::Proof(ProofError::TooManyElements(
                    "we got back items that we did not request",
                )));
            }
        }

        let maybe_identity = Some(PartialIdentity {
            id: Identifier::from(identity_id),
            balance,
            revision,
            loaded_public_keys,
            not_found_public_keys: Default::default(),
        });

        Ok((root_hash, maybe_identity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::identity::key::fetch::KeyRequestType;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::Identity;

    #[test]
    fn should_prove_and_verify_identity_keys() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();

        let identity = Identity::random_identity(5, Some(14), platform_version)
            .expect("expected a random identity");

        let identity_id = identity.id().to_buffer();

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add an identity");

        let key_request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::AllKeys,
            limit: None,
            offset: None,
        };

        let proof = drive
            .prove_identity_keys(key_request.clone(), None, platform_version)
            .expect("should not error when proving identity keys");

        let (_root_hash, proved_partial_identity) = Drive::verify_identity_keys_by_identity_id(
            proof.as_slice(),
            key_request,
            false, // with_revision
            false, // with_balance
            false, // is_proof_subset
            platform_version,
        )
        .expect("expected to verify identity keys");

        let partial_identity = proved_partial_identity.expect("expected a partial identity");

        assert_eq!(partial_identity.id, identity.id());
        assert_eq!(partial_identity.loaded_public_keys, *identity.public_keys());
        assert_eq!(partial_identity.balance, None);
        assert_eq!(partial_identity.revision, None);
    }

    use crate::drive::identity::key::fetch::KeyIDVec;
    use crate::drive::identity::key::fetch::KeyKindRequestType::{
        self, AllKeysOfKindRequest as All, CurrentKeyOfKindRequest as Current,
    };
    use dpp::identity::{IdentityV0, KeyType, Purpose, SecurityLevel};
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    const ID: [u8; 32] = [7; 32];

    fn store(drive: &Drive, keys: impl IntoIterator<Item = (KeyID, Purpose, SecurityLevel)>) {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(1);
        let public_keys = keys
            .into_iter()
            .map(|(id, purpose, security_level)| {
                let (key, _) = IdentityPublicKey::random_key_with_known_attributes(
                    id,
                    &mut rng,
                    purpose,
                    security_level,
                    KeyType::ECDSA_SECP256K1,
                    None,
                    platform_version,
                )
                .expect("expected a key");
                (id, key)
            })
            .collect();
        let identity: Identity = IdentityV0 {
            id: Identifier::new(ID),
            public_keys,
            balance: 1,
            revision: 0,
        }
        .into();
        drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add an identity");
    }

    fn search(
        kinds: &[(Purpose, SecurityLevel, KeyKindRequestType)],
        limit: Option<u32>,
    ) -> IdentityKeysRequest {
        IdentityKeysRequest::keys_of_kinds_from_request_entries(
            ID,
            kinds
                .iter()
                .map(|(purpose, level, kind)| (*purpose as u32, *level as u32, *kind as i32)),
            limit,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected a search")
    }

    /// The ids a search finds, proved and verified, after checking that the read without a
    /// proof finds the same.
    fn found(drive: &Drive, request: IdentityKeysRequest) -> Vec<KeyID> {
        let platform_version = PlatformVersion::latest();
        let proof = drive
            .prove_identity_keys(request.clone(), None, platform_version)
            .expect("expected a proof");
        let (root_hash, identity) = Drive::verify_identity_keys_by_identity_id(
            &proof,
            request.clone(),
            false,
            false,
            false,
            platform_version,
        )
        .expect("expected the proof to verify");
        let stored_root = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("expected a root hash");
        assert_eq!(root_hash, stored_root);
        let proved: Vec<KeyID> = identity
            .expect("expected an identity")
            .loaded_public_keys
            .into_keys()
            .collect();
        let mut fetched: KeyIDVec = drive
            .fetch_identity_keys(request, None, platform_version)
            .expect("expected to fetch");
        fetched.sort();
        assert_eq!(proved, fetched, "a proof and a read must agree");
        proved
    }

    const MASTER: SecurityLevel = SecurityLevel::MASTER;
    const CRITICAL: SecurityLevel = SecurityLevel::CRITICAL;
    const HIGH: SecurityLevel = SecurityLevel::HIGH;
    const MEDIUM: SecurityLevel = SecurityLevel::MEDIUM;
    const AUTH: Purpose = Purpose::AUTHENTICATION;

    #[test]
    fn should_find_the_keys_of_the_kinds_a_search_names() {
        let drive = setup_drive_with_initial_state_structure(None);
        store(
            &drive,
            [
                (0, AUTH, MASTER),
                (1, AUTH, HIGH),
                (2, AUTH, CRITICAL),
                (3, Purpose::TRANSFER, CRITICAL),
                (4, AUTH, HIGH),
                (5, Purpose::TRANSFER, CRITICAL),
                (6, Purpose::ENCRYPTION, MEDIUM),
                (7, Purpose::VOTING, HIGH),
                (8, Purpose::VOTING, HIGH),
            ],
        );
        let transfer = Purpose::TRANSFER;
        let voting = Purpose::VOTING;
        for (kinds, expected) in [
            (vec![(AUTH, MASTER, Current)], vec![0]),
            (vec![(AUTH, HIGH, Current)], vec![4]),
            (vec![(AUTH, HIGH, All)], vec![1, 4]),
            (vec![(transfer, CRITICAL, Current)], vec![5]),
            (vec![(transfer, CRITICAL, All)], vec![3, 5]),
            (vec![(voting, HIGH, Current)], vec![8]),
            (vec![(voting, HIGH, All)], vec![7, 8]),
            // A level with an empty tree.
            (vec![(AUTH, MEDIUM, All)], vec![]),
            (
                vec![
                    (AUTH, MASTER, All),
                    (AUTH, CRITICAL, Current),
                    (AUTH, HIGH, Current),
                    (AUTH, MEDIUM, All),
                    (transfer, CRITICAL, All),
                    (voting, HIGH, All),
                ],
                vec![0, 2, 3, 4, 5, 7, 8],
            ),
        ] {
            assert_eq!(found(&drive, search(&kinds, None)), expected);
        }
    }

    #[test]
    fn should_find_nothing_for_an_identity_that_does_not_exist() {
        let drive = setup_drive_with_initial_state_structure(None);
        let every = [(AUTH, MASTER, Current), (Purpose::TRANSFER, CRITICAL, All)];
        assert!(found(&drive, search(&every, None)).is_empty());
    }

    /// A kind answered with fewer keys than the limit is answered with every key of it, also
    /// next to kinds without a key: a client relies on it.
    #[test]
    fn should_limit_each_kind_on_its_own() {
        let kinds = [
            (AUTH, CRITICAL, All),
            (AUTH, HIGH, All),
            (AUTH, MEDIUM, All),
            (Purpose::TRANSFER, CRITICAL, All),
            (Purpose::VOTING, HIGH, All),
        ];
        for (high, transfer) in [(97, 2), (99, 2), (100, 1), (120, 0), (0, 101), (101, 101)] {
            let drive = setup_drive_with_initial_state_structure(None);
            // The TRANSFER keys come first, so that every id is below 128 where it matters.
            store(
                &drive,
                (0..transfer)
                    .map(|id| (id, Purpose::TRANSFER, CRITICAL))
                    .chain((transfer..transfer + high).map(|id| (id, AUTH, HIGH))),
            );
            let counts = |limit| {
                let ids = found(&drive, search(&kinds, limit));
                let transfer = ids.iter().filter(|id| **id < transfer).count();
                (ids.len() - transfer, transfer)
            };
            let (high, transfer) = (high as usize, transfer as usize);
            assert_eq!(counts(None), (high.min(100), transfer.min(100)));
            assert_eq!(counts(Some(3)), (high.min(3), transfer.min(3)));
        }
    }

    #[test]
    fn should_find_the_last_key_in_storage_order() {
        let drive = setup_drive_with_initial_state_structure(None);
        // 129 is encoded after 256.
        store(&drive, [0, 127, 129, 256].map(|id| (id, AUTH, HIGH)));
        assert_eq!(found(&drive, search(&[(AUTH, HIGH, Current)], None)), [129]);
    }

    #[test]
    fn should_refuse_a_proof_that_leaves_out_a_key_of_the_kind() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        store(
            &drive,
            [(0, AUTH, MASTER), (1, AUTH, HIGH), (2, AUTH, HIGH)],
        );
        let verifies = |proved: IdentityKeysRequest, asked: IdentityKeysRequest| {
            let proof = drive
                .prove_identity_keys(proved, None, platform_version)
                .expect("expected a proof");
            Drive::verify_identity_keys_by_identity_id(
                &proof,
                asked,
                false,
                false,
                false,
                platform_version,
            )
            .is_ok()
        };
        let all_high = || search(&[(AUTH, HIGH, All)], None);
        assert!(verifies(all_high(), all_high()));
        for shorter in [
            search(&[(AUTH, HIGH, All)], Some(1)),
            search(&[(AUTH, HIGH, Current)], None),
            search(&[(AUTH, MASTER, All)], None),
            // What a node proves for a search of request V0.
            IdentityKeysRequest {
                identity_id: ID,
                request_type: KeyRequestType::SearchKey(BTreeMap::from([(
                    AUTH as u8,
                    BTreeMap::from([(HIGH as u8, All)]),
                )])),
                limit: Some(100),
                offset: None,
            },
        ] {
            assert!(!verifies(shorter, all_high()));
        }
    }

    #[test]
    fn should_refuse_a_search_the_index_cannot_answer() {
        let refusal = |entries: Vec<(u32, u32, i32)>, limit, offset| {
            IdentityKeysRequest::keys_of_kinds_from_request_entries(
                ID,
                entries,
                limit,
                offset,
                PlatformVersion::latest(),
            )
            .err()
            .expect("expected a refusal")
            .to_string()
        };
        let master = vec![(0, 0, 0)];
        for (entries, limit, offset, expected) in [
            (vec![], None, None, "must name a purpose"),
            (vec![(7, 0, 0)], None, None, "purpose 7 not recognized"),
            (vec![(256, 0, 0)], None, None, "purpose 256 not recognized"),
            (
                vec![(0, 4, 0)],
                None,
                None,
                "security level 4 not recognized",
            ),
            (
                vec![(0, 0, 2)],
                None,
                None,
                "unknown key kind request type 2",
            ),
            (vec![(1, 3, 0)], None, None, "not in the key index"),
            (vec![(3, 2, 0)], None, None, "have the security level"),
            (vec![(5, 1, 0)], None, None, "have the security level"),
            (master.clone(), Some(0), None, "limit 0 out of bounds"),
            (master.clone(), Some(101), None, "limit 101 out of bounds"),
            (master, None, Some(1), "does not support offsets"),
        ] {
            let refused = refusal(entries, limit, offset);
            assert!(refused.contains(expected), "{refused}");
        }
    }
}
