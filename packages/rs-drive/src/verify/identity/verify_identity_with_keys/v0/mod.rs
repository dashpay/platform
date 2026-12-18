use crate::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::version::PlatformVersion;
use grovedb::{Element, GroveDb};

impl Drive {
    /// Verifies one read-only proof without changing state or consensus execution.
    pub(super) fn verify_identity_with_keys_v0(
        proof: &[u8],
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
        with_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<IdentityWithKeys>), Error> {
        require_supported_grovedb_proof_envelope(proof, "identity with keys proof")?;
        let grove_version = &platform_version.drive.grove_version;

        // A lookup by key hash names its identity in the proof. The candidate read here only
        // builds the query: the strict verification below is what the answer rests on.
        let index_query = Self::identity_lookup_index_query(lookup, selection);
        let (identity_id, bootstrap_root) = match (lookup, &index_query) {
            (IdentityLookup::Id(identity_id), _) => (Some(*identity_id), None),
            (_, Some(index_query)) => {
                let mut first_entry_query = index_query.clone();
                first_entry_query.query.limit = Some(1);
                let (root, rows) =
                    GroveDb::verify_subset_query(proof, &first_entry_query, grove_version)?;
                let identity_id: Option<[u8; 32]> = match (lookup, rows.as_slice()) {
                    (_, []) => None,
                    (
                        IdentityLookup::UniquePublicKeyHash(_),
                        [(_, _, Some(Element::Item(value, _)))],
                    ) => Some(value.as_slice().try_into().map_err(|_| {
                        Error::Proof(ProofError::IncorrectValueSize(
                            "unique index ID must be 32 bytes",
                        ))
                    })?),
                    (
                        IdentityLookup::NonUniquePublicKeyHash { .. },
                        [(_, key, Some(Element::Item(value, _)))],
                    ) if value.is_empty() => Some(key.as_slice().try_into().map_err(|_| {
                        Error::Proof(ProofError::IncorrectValueSize(
                            "non-unique index ID must be 32 bytes",
                        ))
                    })?),
                    _ => {
                        return Err(Error::Proof(ProofError::CorruptedProof(
                            "a key hash index proof must hold no entry or one entry".to_string(),
                        )))
                    }
                };
                (identity_id, Some(root))
            }
            (_, None) => {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "a lookup by key hash always has an index query",
                )))
            }
        };

        let query = match (lookup, identity_id, index_query) {
            (IdentityLookup::Id(identity_id), _, _) => Self::identity_with_keys_query(
                identity_id,
                selection,
                with_balance,
                platform_version,
            )?,
            (_, Some(identity_id), _) => Self::identity_with_keys_by_public_key_hash_query(
                lookup,
                &identity_id,
                selection,
                with_balance,
                platform_version,
            )?,
            (_, None, Some(index_query)) => index_query,
            (_, None, None) => {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "a lookup by key hash always has an index query",
                )))
            }
        };
        let (root_hash, rows) = GroveDb::verify_query(proof, &query, grove_version)?;
        if bootstrap_root.is_some_and(|bootstrap_root| bootstrap_root != root_hash) {
            return Err(Error::Proof(ProofError::CorruptedProof(
                "identity lookup verification roots differ".to_string(),
            )));
        }
        let Some(identity_id) = identity_id else {
            // The strict verification of the index query found nothing either.
            return if rows.iter().all(|(_, _, element)| element.is_none()) {
                Ok((root_hash, None))
            } else {
                Err(Error::Proof(ProofError::CorruptedProof(
                    "an identity lookup that found no identity proved an index entry".to_string(),
                )))
            };
        };
        let identity = if matches!(lookup, IdentityLookup::Id(_)) {
            Self::identity_with_keys_from_rows(
                &identity_id,
                selection,
                with_balance,
                rows,
                platform_version,
            )?
        } else {
            let rows = Self::take_public_key_hash_index_rows(lookup, &identity_id, rows)?;
            Some(
                Self::identity_with_keys_from_rows(
                    &identity_id,
                    selection,
                    with_balance,
                    rows,
                    platform_version,
                )?
                .ok_or(Error::Proof(ProofError::IncompleteProof(
                    "a key hash index names an identity the proof does not hold",
                )))?,
            )
        };
        Ok((root_hash, identity))
    }
}

#[cfg(all(test, feature = "server"))]
mod tests;
