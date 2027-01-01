use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::bls;

use crate::error::{MapGroveDbError, UNDECODABLE_GROVEDB_PROOF_ENVELOPE};
use crate::Error;
use dpp::bls::Signature;
use tenderdash_abci::{
    proto::types::{CanonicalVote, SignedMsgType, StateId},
    signatures::{Hashable, Signable},
};

use crate::{ContextProvider, ContextProviderError};
use dpp::version::PlatformVersion;
use drive::config::DEFAULT_QUERY_LIMIT;
use drive::error::proof::ProofError;
use drive::error::Error as DriveError;
use drive::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;

/// Verifies the proof of a paged query against the page Drive proved, `verify` running Drive's
/// verify function for a limit.
///
/// A request naming a limit is verified against it. Drive answers a request naming none with
/// its default page (`default_query_limit`), so a missing limit is verified as the standard
/// default page, [`DEFAULT_QUERY_LIMIT`], and failing that as no limit:
/// - checked against no limit, the proof of a full standard page reads as missing the rest of
///   the range;
/// - a node whose operator set a larger default proves every result up to it, which checked
///   against the standard page reads as more data than the limit.
///
/// Either way the results are proved: a proof verifying as no limit proves the whole range, and
/// one verifying as the default page proves its first page. When both fail, the error is the
/// default page's, the reading of a node left at the default, unless the proof verifies as no
/// limit and only data contracts the client does not hold keep it from being read.
pub(crate) fn verify_page_drive_proves<T>(
    limit: Option<u16>,
    verify: impl Fn(Option<u16>) -> Result<T, DriveError>,
) -> Result<T, DriveError> {
    match limit {
        Some(limit) => verify(Some(limit)),
        None => verify(Some(DEFAULT_QUERY_LIMIT)).or_else(|default_page_error| {
            verify(None).map_err(|error| match error {
                error @ DriveError::Proof(ProofError::DataContractsNotHeld { .. }) => error,
                _ => default_page_error,
            })
        }),
    }
}

/// Reject GroveDB proof envelopes older than Drive's
/// `MINIMUM_GROVEDB_PROOF_ENVELOPE_VERSION` before the bytes reach Drive.
pub(crate) fn require_supported_grovedb_proof_bytes(grovedb_proof: &[u8]) -> Result<(), Error> {
    require_supported_grovedb_proof_envelope(grovedb_proof, "proof").map_err(|error| match error {
        DriveError::Proof(ProofError::InvalidGroveDBProofEnvelope { reason, .. }) => {
            Error::ResponseDecodeError {
                error: format!("{UNDECODABLE_GROVEDB_PROOF_ENVELOPE}: {reason}"),
            }
        }
        error => error.into(),
    })
}

/// Validate a direct GroveDB proof envelope before handing its bytes to Drive.
pub(crate) fn supported_grovedb_proof_bytes(proof: &Proof) -> Result<&[u8], Error> {
    require_supported_grovedb_proof_bytes(&proof.grovedb_proof)?;
    Ok(&proof.grovedb_proof)
}

/// The GroveDB proof bytes of a document query answer, once its metadata names the protocol
/// version the query is verified with and its envelope is supported.
///
/// Every verifier that rebuilds a document query to check a `GetDocumentsResponse` proof
/// reads the proof bytes only through this function, so no proof is read before the version
/// is checked. The quorum signature covers the version and is checked after the proof.
pub(crate) fn document_query_proof_bytes<'a>(
    proof: &'a Proof,
    mtd: &ResponseMetadata,
    platform_version: &PlatformVersion,
) -> Result<&'a [u8], Error> {
    ensure_proof_signed_at_verifier_version(mtd, platform_version)?;
    supported_grovedb_proof_bytes(proof)
}

/// Refuse a document query answer whose metadata names a protocol version other than
/// `platform_version`'s.
///
/// Document queries are rebuilt here with the verifier's protocol version, and how a query
/// is built can differ between protocol versions. An answer signed at another version was
/// built with other rules, so it is refused.
///
/// An answer signed at a version newer than any this build knows is verified with
/// [`PlatformVersion::latest`], the newest rules there are for it.
fn ensure_proof_signed_at_verifier_version(
    mtd: &ResponseMetadata,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    let signed = mtd.protocol_version;
    let verifier = platform_version.protocol_version;
    let latest = PlatformVersion::latest().protocol_version;
    if signed == verifier || (signed > latest && verifier == latest) {
        return Ok(());
    }
    Err(Error::ProofProtocolVersionMismatch { signed, verifier })
}

/// [`MapGroveDbError::map_drive_error`] for the Drive verifiers of ranked and HAVING entries,
/// which refuse a proved sum past the 64 bits such an entry carries with the root their proof
/// reconstructs (`ProofError::SumPastResultWidth`). The sum and average verifiers return a
/// proved sum at 128 bits and never refuse one. That root's signature is verified first: a sum every
/// honest node proves alike is then a result the request can not use
/// ([`Error::UnusableVerifiedResult`]), not a proof the node got wrong, while a root the
/// signature does not authenticate stays the node's failure.
pub(crate) trait MapProvedSumError<O> {
    /// Maps a Drive sum verifier's result, authenticating a refused sum as above.
    fn map_proved_sum_error(
        self,
        proof: &Proof,
        mtd: &ResponseMetadata,
        provider: &dyn ContextProvider,
    ) -> Result<O, Error>;
}

impl<O> MapProvedSumError<O> for Result<O, DriveError> {
    fn map_proved_sum_error(
        self,
        proof: &Proof,
        mtd: &ResponseMetadata,
        provider: &dyn ContextProvider,
    ) -> Result<O, Error> {
        match self {
            Err(DriveError::Proof(ProofError::SumPastResultWidth { root_hash })) => {
                verify_tenderdash_proof(proof, mtd, &root_hash, provider)?;
                Err(Error::UnusableVerifiedResult {
                    reason: "the proved sum does not fit the 64 bits a sum result carries"
                        .to_string(),
                })
            }
            result => result.map_drive_error(proof, mtd),
        }
    }
}

/// [`MapGroveDbError::map_drive_error`] for Drive document, history, chained, and composite
/// verifiers that refuse a response this client cannot decode with the root their proof
/// reconstructs. That root's Tenderdash signature is verified first. Then, so that healthy
/// responders are not retried or banned:
///
/// * a response that exceeds the client's local decode budget
///   (`ProofError::DecodedValueBudgetExceeded`) becomes [`Error::UnusableVerifiedResult`];
/// * a document with properties the client's contract does not know
///   (`ProofError::DocumentHoldsUnknownProperties`) becomes [`Error::StaleDataContract`];
/// * proved state read with data contracts the client does not hold
///   (`ProofError::DataContractsNotHeld`) becomes [`ContextProviderError::DataContractsNotHeld`].
///
/// A root the signature does not authenticate stays the node's failure.
pub(crate) trait MapClientRefusalError<O> {
    /// Maps a Drive verifier's result, authenticating a refusal of the client's own as above.
    fn map_client_refusal_error(
        self,
        proof: &Proof,
        mtd: &ResponseMetadata,
        provider: &dyn ContextProvider,
    ) -> Result<O, Error>;
}

impl<O> MapClientRefusalError<O> for Result<O, DriveError> {
    fn map_client_refusal_error(
        self,
        proof: &Proof,
        mtd: &ResponseMetadata,
        provider: &dyn ContextProvider,
    ) -> Result<O, Error> {
        match self {
            Err(DriveError::Proof(ProofError::DecodedValueBudgetExceeded {
                root_hash,
                reason,
            })) => {
                verify_tenderdash_proof(proof, mtd, &root_hash, provider)?;
                Err(Error::UnusableVerifiedResult {
                    reason: format!("decoded value budget exceeded: {reason}"),
                })
            }
            Err(DriveError::Proof(ProofError::DocumentHoldsUnknownProperties {
                root_hash,
                contract_id,
            })) => {
                verify_tenderdash_proof(proof, mtd, &root_hash, provider)?;
                Err(Error::StaleDataContract { contract_id })
            }
            Err(DriveError::Proof(ProofError::DataContractsNotHeld {
                root_hash,
                contract_ids,
            })) => {
                verify_tenderdash_proof(proof, mtd, &root_hash, provider)?;
                Err(ContextProviderError::DataContractsNotHeld { contract_ids }.into())
            }
            result => result.map_drive_error(proof, mtd),
        }
    }
}

/// Verify cryptographic proof generated by Tenderdash
///
/// This function verifies the cryptographic proof generated by Tenderdash.
/// It verifies the signature of the proof using the public key of the quorum.
///
/// ## Parameters
///
/// - `proof`: The cryptographic proof generated by Tenderdash
/// - `mtd`: The metadata of the response from Dash Platform
/// - `root_hash`: The root hash of the response from Dash Platform
/// - `provider`: The provider of quorum information
///
/// ## Returns
///
/// Returns:
/// * `Ok(())` when the proof is valid, after reporting the signing quorum
///   and the response's Core height to [ContextProvider::core_height_verified]
/// * `Err(Error)` when the proof is invalid
///
pub(crate) fn verify_tenderdash_proof(
    proof: &Proof,
    mtd: &ResponseMetadata,
    root_hash: &[u8],
    provider: &dyn ContextProvider,
) -> Result<(), Error> {
    require_supported_grovedb_proof_bytes(&proof.grovedb_proof)?;

    verify_tenderdash_signature(proof, mtd, root_hash, provider)
}

/// Verify a Tenderdash signature for an endpoint whose proof payload is not a
/// direct `GroveDBProof` envelope. The endpoint must validate the version of
/// every nested GroveDB proof before calling this function.
///
/// Once the signature verifies, and only then, the response's Core ChainLocked
/// height is reported to [ContextProvider::core_height_verified], with the
/// quorum type and hash its key was looked up by: the quorum signed it, so it
/// is a height Platform committed.
pub(crate) fn verify_tenderdash_signature(
    proof: &Proof,
    mtd: &ResponseMetadata,
    root_hash: &[u8],
    provider: &dyn ContextProvider,
) -> Result<(), Error> {
    let block_id_hash = proof.block_id_hash.to_vec();

    let version = mtd.protocol_version as u64;
    let height = mtd.height;
    let round = proof.round;
    let core_locked_height = mtd.core_chain_locked_height;
    let quorum_hash = TryInto::<[u8; 32]>::try_into(proof.quorum_hash.as_slice()).map_err(|e| {
        Error::ResponseDecodeError {
            error: "invalid quorum hash size: ".to_string() + &e.to_string(),
        }
    })?;

    // Now, lookup quorum details
    let chain_id = mtd.chain_id.clone();
    let quorum_type = proof.quorum_type;
    let pubkey_bytes = quorum_public_key(provider, quorum_type, quorum_hash, core_locked_height)?;

    let state_id = StateId {
        app_version: version,
        core_chain_locked_height: mtd.core_chain_locked_height,
        time: mtd.time_ms,
        app_hash: root_hash.into(),
        height,
    };

    let state_id_hash = state_id
        .calculate_msg_hash(&chain_id, mtd.height as i64, proof.round as i32)
        .map_err(|e| Error::ResponseDecodeError {
            error: format!("failed to calculate state id hash: {}", e),
        })?;

    let commit = CanonicalVote {
        r#type: SignedMsgType::Precommit.into(),
        block_id: block_id_hash,
        chain_id: chain_id.clone(),
        height: mtd.height as i64,
        round: proof.round as i64,
        state_id: state_id_hash,
    };

    // Verify signature
    let sign_digest = commit
        .calculate_sign_hash(
            &chain_id,
            quorum_type
                .try_into()
                .map_err(|_| Error::ResponseDecodeError {
                    error: format!("quorum type out of range: {}", quorum_type),
                })?,
            &quorum_hash,
            height as i64,
            round as i32,
        )
        .map_err(|e| Error::SignDigestFailed {
            error: e.to_string(),
        })?;

    tracing::trace!(?state_id, "verify the signature over a state id");

    verify_quorum_signature(
        provider,
        quorum_type,
        quorum_hash,
        core_locked_height,
        &pubkey_bytes,
        &sign_digest,
        &proof.signature,
    )
}

/// The public key the provider holds for the quorum a response names as its signer.
///
/// The arguments come from a response that is not verified yet: they say which key to look
/// for, not that the quorum exists.
pub(crate) fn quorum_public_key(
    provider: &dyn ContextProvider,
    quorum_type: u32,
    quorum_hash: [u8; 32],
    core_chain_locked_height: u32,
) -> Result<[u8; 48], Error> {
    provider
        .get_quorum_public_key(quorum_type, quorum_hash, core_chain_locked_height)
        .map_err(|error| Error::QuorumKeyUnavailable {
            quorum_type,
            quorum_hash,
            core_chain_locked_height,
            error,
        })
}

/// Verify a quorum's threshold `signature` over `sign_digest` with `public_key`, the key
/// [`quorum_public_key`] returned for the same quorum and height.
///
/// Once the signature verifies, and only then, the Core ChainLocked height is reported to
/// [ContextProvider::core_height_verified], with the quorum type and hash its key was looked
/// up by. The caller passes a height the signed data covers, so it is a height Platform
/// committed.
pub(crate) fn verify_quorum_signature(
    provider: &dyn ContextProvider,
    quorum_type: u32,
    quorum_hash: [u8; 32],
    core_chain_locked_height: u32,
    public_key: &[u8; 48],
    sign_digest: &[u8],
    signature: &[u8],
) -> Result<(), Error> {
    let signature =
        TryInto::<[u8; 96]>::try_into(signature).map_err(|e| Error::InvalidSignatureFormat {
            error: "invalid signature size: ".to_string() + &e.to_string(),
        })?;

    let cache_key = verified_signatures::key(sign_digest, &signature, public_key);
    if cache_key
        .as_ref()
        .is_some_and(verified_signatures::contains)
    {
        tracing::trace!(
            sign_digest = hex::encode(sign_digest),
            "signature already verified"
        );
        provider.core_height_verified(quorum_type, quorum_hash, core_chain_locked_height);
        return Ok(());
    }

    let pubkey =
        bls::PublicKey::try_from(public_key.as_slice()).map_err(|e| Error::InvalidPublicKey {
            error: e.to_string(),
        })?;

    tracing::trace!(
        signature = hex::encode(signature),
        sign_digest = hex::encode(sign_digest),
        ?pubkey,
        "verify signature"
    );

    match verify_signature_digest(sign_digest, &signature, &pubkey)? {
        true => {
            if let Some(key) = cache_key {
                verified_signatures::insert(key);
            }
            // Only now is the Core height one the quorum signed.
            provider.core_height_verified(quorum_type, quorum_hash, core_chain_locked_height);
            Ok(())
        }
        false => Err(Error::InvalidSignature {
            error: format!(
                "signature {} could not be verified with public key {} for sign digest {}",
                hex::encode(signature),
                hex::encode(public_key),
                hex::encode(sign_digest)
            ),
        }),
    }
}

/// Quorum signatures that already verified, keyed by sign digest, signature and quorum public key.
///
/// Every response proved at the same height carries the same block signature, so checking it
/// again repeats a BLS pairing (about a millisecond natively, ~20 ms in a Cloudflare Worker)
/// whose answer cannot change. Only successes are stored and the key covers every input of the
/// check, so a hit means exactly what a fresh verification would. The sign digest commits to the
/// quorum type, quorum hash and Core height, so a hit reports the same verified height too.
mod verified_signatures {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Responses come from the last few heights, so a handful of entries is enough.
    const CAPACITY: usize = 16;

    /// Sign digest, signature and quorum public key side by side, in a fixed array so a lookup
    /// allocates nothing.
    pub(super) type Key = [u8; 32 + 96 + 48];

    static CACHE: Mutex<VecDeque<Key>> = Mutex::new(VecDeque::new());

    /// The cache key for a check, or `None` for a digest that is not 32 bytes, which is never
    /// cached.
    pub(super) fn key(
        sign_digest: &[u8],
        signature: &[u8; 96],
        public_key: &[u8; 48],
    ) -> Option<Key> {
        let sign_digest: &[u8; 32] = sign_digest.try_into().ok()?;
        let mut key = [0; 32 + 96 + 48];
        key[..32].copy_from_slice(sign_digest);
        key[32..128].copy_from_slice(signature);
        key[128..].copy_from_slice(public_key);
        Some(key)
    }

    pub(super) fn contains(key: &Key) -> bool {
        CACHE.lock().is_ok_and(|cache| cache.contains(key))
    }

    pub(super) fn insert(key: Key) {
        if let Ok(mut cache) = CACHE.lock() {
            // Two callers can verify the same signature concurrently; keep one entry.
            if cache.contains(&key) {
                return;
            }
            if cache.len() == CAPACITY {
                cache.pop_front();
            }
            cache.push_back(key);
        }
    }
}

/// Verify signature for [sign_digest](tenderdash_abci::signatures::SignDigest), using provided `public_key`
pub fn verify_signature_digest(
    sign_digest: &[u8],
    signature: &[u8; 96],
    public_key: &bls::PublicKey,
) -> Result<bool, Error> {
    if signature == &[0; 96] {
        return Err(Error::SignatureVerificationError {
            error: "empty signature".to_string(),
        });
    }
    let signature =
        Signature::from_compressed(signature).ok_or(Error::SignatureVerificationError {
            error: "Could not verify signature digest".to_string(),
        })?;

    Ok(signature.verify(public_key, sign_digest).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_proof::fixtures::sign_state_proof;
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_context_provider::ContextProviderError;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
    use dpp::version::PlatformVersion;
    use drive::grovedb::operations::proof::{
        GroveDBProof, GroveDBProofV0, GroveDBProofV1, LayerProof, MerkOnlyLayerProof, ProofBytes,
        ProveOptions,
    };
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    fn grovedb_proof_bytes(version: u32) -> Vec<u8> {
        let proof = match version {
            0 => GroveDBProof::V0(GroveDBProofV0 {
                root_layer: MerkOnlyLayerProof {
                    merk_proof: vec![],
                    lower_layers: BTreeMap::new(),
                },
                prove_options: ProveOptions::default(),
            }),
            1 => GroveDBProof::V1(GroveDBProofV1 {
                root_layer: LayerProof {
                    merk_proof: ProofBytes::Merk(vec![]),
                    lower_layers: BTreeMap::new(),
                },
            }),
            _ => panic!("test helper only encodes known GroveDB envelopes"),
        };

        bincode::encode_to_vec(proof, PLATFORM_BINCODE_CONFIG)
            .expect("test GroveDB proof should encode")
    }

    /// Minimal ContextProvider stub that returns a dummy quorum public key.
    /// This allows the test to reach the vulnerable `.expect()` on line 80
    /// without failing earlier in the verification pipeline.
    struct StubContextProvider;

    impl ContextProvider for StubContextProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            // Return a dummy 48-byte public key; it does not need to be
            // cryptographically valid because the panic occurs before the
            // signature check.
            Ok([0u8; 48])
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// Verify that an out-of-range `quorum_type` from a malicious node
    /// returns an error instead of panicking.
    ///
    /// `verify_tenderdash_proof` receives `quorum_type` as a `u32` from an
    /// untrusted gRPC response and converts it to `u8`. Any value > 255
    /// must produce an `Err`, not a panic.
    #[test]
    fn test_malicious_quorum_type_returns_error() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0u8; 32], // valid 32-byte hash so we pass the earlier check
            signature: vec![0u8; 96],
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: u32::MAX, // out-of-range: cannot fit in u8
        };

        let metadata = ResponseMetadata {
            height: 100,
            core_chain_locked_height: 1,
            epoch: 0,
            time_ms: 1_000_000,
            protocol_version: 1,
            chain_id: "test-chain".to_string(),
        };

        let provider = StubContextProvider;

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected error for out-of-range quorum_type");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("quorum type out of range"),
            "error message should mention quorum type out of range, got: {err_msg}"
        );
    }

    #[test]
    fn test_legacy_grovedb_v0_proof_is_rejected() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(0),
            quorum_hash: vec![0u8; 32],
            signature: vec![0u8; 96],
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        };
        let metadata = ResponseMetadata {
            height: 100,
            core_chain_locked_height: 1,
            epoch: 0,
            time_ms: 1_000_000,
            protocol_version: 1,
            chain_id: "test-chain".to_string(),
        };

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &StubContextProvider);

        assert!(matches!(
            result,
            Err(Error::UnsupportedGroveDBProofVersion {
                version: 0,
                minimum: 1,
                ..
            })
        ));
    }

    #[test]
    fn test_envelopes_at_or_above_the_minimum_pass_the_gate() {
        let config = PLATFORM_BINCODE_CONFIG;

        for version in [1u32, 2u32] {
            let grovedb_proof =
                bincode::encode_to_vec(version, config).expect("test proof version should encode");

            require_supported_grovedb_proof_bytes(&grovedb_proof)
                .unwrap_or_else(|error| panic!("envelope {version} must pass the gate: {error}"));
        }
    }

    /// Helper: create a deterministic BLS key pair for testing.
    fn test_keypair() -> (bls::SecretKey, bls::PublicKey) {
        let scalar =
            hex::decode("659dc45452f29c17f96dda38ae1546e0e9e818423cdb8cc857f3728c518b4cb8")
                .unwrap()
                .try_into()
                .unwrap();
        let sk = bls::SecretKey::from_be_bytes(&scalar).unwrap();
        let pk = sk.public_key();
        (sk, pk)
    }

    /// A ContextProvider that returns a cryptographically valid public key
    /// so that tests can progress past the public-key parsing step and
    /// reach deeper code paths (e.g. signature verification). It records
    /// the quorums and Core heights reported verified.
    struct ValidKeyContextProvider {
        pubkey_bytes: [u8; 48],
        verified: Mutex<Vec<(u32, [u8; 32], u32)>>,
    }

    impl ValidKeyContextProvider {
        fn new() -> Self {
            Self::serving(&test_keypair().0)
        }

        /// Serves the public key of `key`.
        fn serving(key: &bls::SecretKey) -> Self {
            let mut pubkey_bytes = [0u8; 48];
            pubkey_bytes.copy_from_slice(&key.public_key().to_bytes());
            Self {
                pubkey_bytes,
                verified: Mutex::new(Vec::new()),
            }
        }

        fn verified(&self) -> Vec<(u32, [u8; 32], u32)> {
            self.verified.lock().expect("not poisoned").clone()
        }
    }

    impl ContextProvider for ValidKeyContextProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Ok(self.pubkey_bytes)
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }

        fn core_height_verified(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            core_chain_locked_height: u32,
        ) {
            self.verified.lock().expect("not poisoned").push((
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
            ));
        }
    }

    /// Helper to build default test metadata.
    fn test_metadata() -> ResponseMetadata {
        ResponseMetadata {
            height: 100,
            core_chain_locked_height: 1,
            epoch: 0,
            time_ms: 1_000_000,
            protocol_version: 1,
            chain_id: "test-chain".to_string(),
        }
    }

    /// An all-zeros 96-byte signature must be rejected early by
    /// `verify_signature_digest` with a `SignatureVerificationError`
    /// containing "empty signature".
    #[test]
    fn test_verify_signature_digest_all_zeros() {
        let (_, pk) = test_keypair();
        let sign_digest = b"some-digest-data";
        let signature = [0u8; 96];

        let result = verify_signature_digest(sign_digest, &signature, &pk);
        let err = result.expect_err("expected error for all-zero signature");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("empty signature"),
            "error should mention empty signature, got: {err_msg}"
        );
    }

    /// Random non-zero 96 bytes that do not form a valid compressed BLS
    /// signature must cause `verify_signature_digest` to return
    /// `SignatureVerificationError`.
    #[test]
    fn test_verify_signature_digest_invalid_compressed() {
        let (_, pk) = test_keypair();
        let sign_digest = b"some-digest-data";

        // Construct 96 non-zero bytes that are not a valid BLS signature.
        // We use a simple pattern that is extremely unlikely to be a valid
        // compressed G2 point.
        let mut signature = [0xFFu8; 96];
        signature[0] = 0x01; // ensure it is not all-0xFF either

        let result = verify_signature_digest(sign_digest, &signature, &pk);
        let err = result.expect_err("expected error for invalid compressed signature");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("Could not verify signature digest"),
            "error should mention failed verification, got: {err_msg}"
        );
    }

    /// A `Proof` whose `quorum_hash` is not exactly 32 bytes must
    /// produce a `ResponseDecodeError` mentioning "invalid quorum hash
    /// size".
    #[test]
    fn test_verify_tenderdash_proof_invalid_quorum_hash_size() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0u8; 16], // too short — not 32 bytes
            signature: vec![0u8; 96],
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        };

        let metadata = test_metadata();
        let provider = StubContextProvider;

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected error for invalid quorum hash size");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("invalid quorum hash size"),
            "error should mention invalid quorum hash size, got: {err_msg}"
        );
    }

    /// A `Proof` with a valid 32-byte `quorum_hash` but a signature
    /// that is not exactly 96 bytes must produce an
    /// `InvalidSignatureFormat` error mentioning "invalid signature
    /// size".
    #[test]
    fn test_verify_tenderdash_proof_invalid_signature_size() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0u8; 32],
            signature: vec![0u8; 50], // wrong size — not 96 bytes
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        };

        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected error for invalid signature size");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("invalid signature size"),
            "error should mention invalid signature size, got: {err_msg}"
        );
    }

    /// ContextProvider that reports a failure from get_quorum_public_key.
    struct ErroringProvider;

    impl ContextProvider for ErroringProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _pv: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }
        fn get_token_configuration(
            &self,
            _id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }
        fn get_quorum_public_key(
            &self,
            _qt: u32,
            _qh: [u8; 32],
            _h: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::InvalidQuorum(
                "simulated provider failure".to_string(),
            ))
        }
        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    /// When the provider fails to return a quorum public key, the error must
    /// name the quorum the proof asked for, so the SDK can fetch that key and
    /// verify the same response again, and keep the provider's message for
    /// callers that classify errors by their text.
    #[test]
    fn should_report_the_proofs_quorum_when_the_provider_has_no_key() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0xab; 32],
            signature: vec![0u8; 96],
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 6,
        };

        let metadata = ResponseMetadata {
            core_chain_locked_height: 4321,
            ..test_metadata()
        };
        let provider = ErroringProvider;

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected provider error to propagate");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("simulated provider failure"),
            "error should contain provider message, got: {err_msg}"
        );
        match err {
            Error::QuorumKeyUnavailable {
                quorum_type,
                quorum_hash,
                core_chain_locked_height,
                error: ContextProviderError::InvalidQuorum(_),
            } => {
                assert_eq!(quorum_type, 6);
                assert_eq!(quorum_hash, [0xab; 32]);
                assert_eq!(core_chain_locked_height, metadata.core_chain_locked_height);
            }
            other => panic!("expected QuorumKeyUnavailable, got {other:?}"),
        }
    }

    /// A provider that returns 48 zero-bytes as the "public key" causes the
    /// `PublicKey::try_from` step to fail, producing `InvalidPublicKey`.
    #[test]
    fn test_verify_tenderdash_proof_invalid_public_key() {
        // Define a short-lived provider that returns an all-zeros 48-byte key
        // (not a valid BLS point).
        struct BadKeyProvider;
        impl ContextProvider for BadKeyProvider {
            fn get_data_contract(
                &self,
                _id: &Identifier,
                _pv: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
                Ok(None)
            }
            fn get_token_configuration(
                &self,
                _id: &Identifier,
            ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
                Ok(None)
            }
            fn get_quorum_public_key(
                &self,
                _qt: u32,
                _qh: [u8; 32],
                _h: u32,
            ) -> Result<[u8; 48], ContextProviderError> {
                Ok([0u8; 48])
            }
            fn get_platform_activation_height(
                &self,
            ) -> Result<CoreBlockHeight, ContextProviderError> {
                Ok(1)
            }
        }

        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0u8; 32],
            signature: vec![1u8; 96], // non-zero to skip empty check
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        };
        let metadata = test_metadata();
        let provider = BadKeyProvider;

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected InvalidPublicKey");
        // `PublicKey::try_from([0u8; 48])` deterministically fails in the
        // BLS12-381 library (the infinity/identity encoding is a `0xC0` prefix,
        // not all-zeros), so this must map to `Error::InvalidPublicKey` and
        // cannot fall through to signature verification. The signature here is
        // `vec![1u8; 96]` (non-zero), so the "empty signature" branch is also
        // unreachable.
        assert!(
            matches!(&err, Error::InvalidPublicKey { .. }),
            "expected InvalidPublicKey, got: {err}"
        );
    }

    /// A `Proof` with 96 zero-byte signature that reaches
    /// `verify_signature_digest` through `verify_tenderdash_proof` must
    /// trigger the "empty signature" early-return error.
    #[test]
    fn test_verify_tenderdash_proof_empty_signature() {
        let proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![0u8; 32],
            signature: vec![0u8; 96], // all zeros — "empty signature"
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        };

        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();

        let result = verify_tenderdash_proof(&proof, &metadata, &[0u8; 32], &provider);
        let err = result.expect_err("expected error for empty signature");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("empty signature"),
            "error should mention empty signature, got: {err_msg}"
        );
    }

    /// A proof of `root` at `metadata`, signed by `key` as a quorum signs a
    /// precommit.
    fn signed_proof(key: &bls::SecretKey, metadata: &ResponseMetadata, root: [u8; 32]) -> Proof {
        let mut proof = Proof {
            grovedb_proof: grovedb_proof_bytes(1),
            quorum_hash: vec![2; 32],
            signature: vec![],
            round: 1,
            block_id_hash: vec![3; 32],
            quorum_type: 1,
        };
        sign_state_proof(key, metadata, root, &mut proof);
        proof
    }

    /// A Drive sum verifier refuses a proved sum past 64 bits with the root its proof
    /// reconstructs. Under a signature that authenticates that root, the refusal is a result
    /// the request can not use, which every honest node proves alike; under one that does
    /// not, it stays the node's failure.
    #[test]
    fn should_authenticate_a_sum_refused_past_64_bits_before_reporting_it() {
        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();
        let (key, _) = test_keypair();
        let root = [7; 32];
        let proof = signed_proof(&key, &metadata, root);
        let refused = |root_hash| -> Result<i64, DriveError> {
            Err(DriveError::Proof(ProofError::SumPastResultWidth {
                root_hash,
            }))
        };
        assert!(matches!(
            refused(root).map_proved_sum_error(&proof, &metadata, &provider),
            Err(Error::UnusableVerifiedResult { .. })
        ));
        let mut other_root = root;
        other_root[0] ^= 1;
        assert!(matches!(
            refused(other_root).map_proved_sum_error(&proof, &metadata, &provider),
            Err(Error::InvalidSignature { .. })
        ));
        assert_eq!(
            Ok::<i64, DriveError>(5)
                .map_proved_sum_error(&proof, &metadata, &provider)
                .expect("expected the sum"),
            5
        );
    }

    /// A Drive document/history/composite verifier refuses a response exceeding the local
    /// decode budget with the root its proof reconstructs. Under a signature that authenticates
    /// that root, the refusal surfaces as `UnusableVerifiedResult` so healthy nodes are not
    /// banned; under an invalid or mismatched signature, it remains a node fault.
    #[test]
    fn should_authenticate_a_decoded_value_budget_refusal_before_reporting_it() {
        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();
        let (key, _) = test_keypair();
        let root = [9; 32];
        let proof = signed_proof(&key, &metadata, root);
        let refused = |root_hash| -> Result<u64, DriveError> {
            Err(DriveError::Proof(ProofError::DecodedValueBudgetExceeded {
                root_hash,
                reason: "budget of 262144 exceeded".to_string(),
            }))
        };
        assert!(matches!(
            refused(root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::UnusableVerifiedResult { ref reason })
                if reason.contains("decoded value budget exceeded")
        ));
        let mut other_root = root;
        other_root[0] ^= 1;
        assert!(matches!(
            refused(other_root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::InvalidSignature { .. })
        ));
        assert_eq!(
            Ok::<u64, DriveError>(42)
                .map_client_refusal_error(&proof, &metadata, &provider)
                .expect("expected ok value"),
            42
        );
    }

    /// A Drive verifier refuses a document its client's contract does not know in full with
    /// the root its proof reconstructs. Under a signature that authenticates that root, the
    /// document is in state and the client's contract is out of date; under one that does
    /// not, the node may have made the document up, and stays at fault.
    #[test]
    fn should_authenticate_a_document_with_unknown_properties_before_blaming_the_contract() {
        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();
        let (key, _) = test_keypair();
        let root = [9; 32];
        let contract = Identifier::new([5; 32]);
        let proof = signed_proof(&key, &metadata, root);
        let refused = |root_hash| -> Result<u64, DriveError> {
            Err(DriveError::Proof(
                ProofError::DocumentHoldsUnknownProperties {
                    root_hash,
                    contract_id: contract,
                },
            ))
        };
        assert!(matches!(
            refused(root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::StaleDataContract { contract_id }) if contract_id == contract
        ));
        let mut other_root = root;
        other_root[0] ^= 1;
        assert!(matches!(
            refused(other_root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::InvalidSignature { .. })
        ));
    }

    /// Drive reports the contracts an answer names and the client does not hold with the root
    /// its proof reconstructs. Under a signature that authenticates that root they are in
    /// state, and the gap is the client's; under one that does not, the node may have made
    /// them up, and stays at fault.
    #[test]
    fn should_authenticate_the_contracts_an_answer_names_before_blaming_the_client() {
        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();
        let (key, _) = test_keypair();
        let root = [9; 32];
        let contract = Identifier::new([5; 32]);
        let proof = signed_proof(&key, &metadata, root);
        let refused = |root_hash| -> Result<u64, DriveError> {
            Err(DriveError::Proof(ProofError::DataContractsNotHeld {
                root_hash,
                contract_ids: vec![contract],
            }))
        };
        assert!(matches!(
            refused(root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::ContextProviderError(
                ContextProviderError::DataContractsNotHeld { contract_ids }
            )) if contract_ids == [contract]
        ));
        let mut other_root = root;
        other_root[0] ^= 1;
        assert!(matches!(
            refused(other_root).map_client_refusal_error(&proof, &metadata, &provider),
            Err(Error::InvalidSignature { .. })
        ));
    }

    #[test]
    fn should_reject_a_verified_result_root_that_differs_from_the_signed_app_hash() {
        let metadata = test_metadata();
        let provider = ValidKeyContextProvider::new();
        let (key, _) = test_keypair();
        let root = [7; 32];
        let proof = signed_proof(&key, &metadata, root);
        verify_tenderdash_proof(&proof, &metadata, &root, &provider)
            .expect("matching app hash control");
        let mut different_root = root;
        different_root[0] ^= 1;
        assert!(matches!(
            verify_tenderdash_proof(&proof, &metadata, &different_root, &provider),
            Err(Error::InvalidSignature { .. })
        ));
    }

    /// The provider learns a response's Core height only once the quorum's
    /// signature over it verified: a response with an altered height, or
    /// signed by another key, reports nothing, so a forged response cannot
    /// pass for Platform progress.
    #[test]
    fn should_report_the_core_height_verified_only_after_the_signature_verifies() {
        let (key, _) = test_keypair();
        let root = [7; 32];
        let metadata = ResponseMetadata {
            core_chain_locked_height: 4321,
            ..test_metadata()
        };
        let proof = signed_proof(&key, &metadata, root);

        let provider = ValidKeyContextProvider::serving(&key);
        verify_tenderdash_proof(&proof, &metadata, &root, &provider).expect("verifies");
        // With the quorum that signed it, as the key was looked up.
        assert_eq!(provider.verified(), [(1, [2; 32], 4321)]);

        // The same signature, with the Core height one above the signed one.
        let provider = ValidKeyContextProvider::serving(&key);
        let forged = ResponseMetadata {
            core_chain_locked_height: 4322,
            ..metadata.clone()
        };
        assert!(matches!(
            verify_tenderdash_proof(&proof, &forged, &root, &provider),
            Err(Error::InvalidSignature { .. })
        ));
        assert!(provider.verified().is_empty());

        // Signed by a key other than the one the provider serves.
        let other = bls::SecretKey::from_be_bytes(&[0x11; 32]).expect("a secret key");
        let provider = ValidKeyContextProvider::serving(&other);
        assert!(matches!(
            verify_tenderdash_proof(&proof, &metadata, &root, &provider),
            Err(Error::InvalidSignature { .. })
        ));
        assert!(provider.verified().is_empty());
    }

    /// The verified-signature cache must only answer for the exact key that verified: the same
    /// signature presented under another quorum's key is checked, and refused.
    #[test]
    fn should_not_accept_a_cached_signature_for_a_different_quorum_key() {
        let (key, _) = test_keypair();
        let metadata = ResponseMetadata {
            height: 201,
            ..test_metadata()
        };
        let root = [9; 32];
        let proof = signed_proof(&key, &metadata, root);
        let provider = ValidKeyContextProvider::serving(&key);
        verify_tenderdash_proof(&proof, &metadata, &root, &provider).expect("first check");
        verify_tenderdash_proof(&proof, &metadata, &root, &provider).expect("cached check");

        let other = bls::SecretKey::from_be_bytes(&[1; 32]).expect("a secret key");
        let other_provider = ValidKeyContextProvider::serving(&other);
        for _ in 0..2 {
            assert!(matches!(
                verify_tenderdash_proof(&proof, &metadata, &root, &other_provider),
                Err(Error::InvalidSignature { .. })
            ));
        }
        assert!(other_provider.verified().is_empty());
    }

    /// Nor may it answer for a different signature over a digest that already verified.
    #[test]
    fn should_not_accept_a_different_signature_for_a_cached_digest() {
        let (key, _) = test_keypair();
        let metadata = ResponseMetadata {
            height: 202,
            ..test_metadata()
        };
        let root = [11; 32];
        let proof = signed_proof(&key, &metadata, root);
        let provider = ValidKeyContextProvider::serving(&key);
        verify_tenderdash_proof(&proof, &metadata, &root, &provider).expect("first check");

        // A genuine signature by the same quorum, but over another height's digest.
        let other_height = ResponseMetadata {
            height: 203,
            ..metadata.clone()
        };
        let signature = signed_proof(&key, &other_height, root).signature;
        assert_ne!(signature, proof.signature);
        let forged = Proof { signature, ..proof };
        let provider = ValidKeyContextProvider::serving(&key);
        // Twice: a refusal must not be remembered as a success.
        for _ in 0..2 {
            assert!(matches!(
                verify_tenderdash_proof(&forged, &metadata, &root, &provider),
                Err(Error::InvalidSignature { .. })
            ));
        }
        assert!(provider.verified().is_empty());
    }

    /// Only a check that succeeded is remembered, and it is remembered: otherwise every response
    /// of a block pays for its own pairing again.
    #[test]
    fn should_remember_a_signature_only_once_it_verified() {
        let (key, public_key) = test_keypair();
        let public_key: [u8; 48] = public_key.to_bytes();
        let digest = [0x5a; 32];
        let genuine = key.sign(&digest).expect("sign the digest").to_bytes();
        let forged = key
            .sign(&[0x5b; 32])
            .expect("sign another digest")
            .to_bytes();
        let provider = ValidKeyContextProvider::serving(&key);
        let check = |signature: &[u8; 96]| {
            verify_quorum_signature(&provider, 1, [2; 32], 1, &public_key, &digest, signature)
        };
        let remembered = |signature: &[u8; 96]| {
            verified_signatures::contains(
                &verified_signatures::key(&digest, signature, &public_key).expect("32-byte digest"),
            )
        };

        assert!(matches!(
            check(&forged),
            Err(Error::InvalidSignature { .. })
        ));
        assert!(!remembered(&forged));

        assert!(!remembered(&genuine));
        check(&genuine).expect("a genuine signature");
        assert!(remembered(&genuine));
    }

    /// A cached check reports the Core height verified exactly as the first check did.
    #[test]
    fn should_report_the_core_height_verified_on_a_cached_check() {
        let (key, _) = test_keypair();
        let metadata = ResponseMetadata {
            height: 204,
            core_chain_locked_height: 5555,
            ..test_metadata()
        };
        let root = [13; 32];
        let proof = signed_proof(&key, &metadata, root);

        let first = ValidKeyContextProvider::serving(&key);
        verify_tenderdash_proof(&proof, &metadata, &root, &first).expect("first check");
        let cached = ValidKeyContextProvider::serving(&key);
        verify_tenderdash_proof(&proof, &metadata, &root, &cached).expect("cached check");
        assert_eq!(first.verified(), [(1, [2; 32], 5555)]);
        assert_eq!(cached.verified(), first.verified());
    }

    mod verify_page_drive_proves {
        use super::*;
        use std::cell::RefCell;

        fn refused(reason: &str) -> DriveError {
            DriveError::Proof(ProofError::CorruptedProof(reason.to_string()))
        }

        fn is_refused(error: &DriveError, expected: &str) -> bool {
            matches!(error, DriveError::Proof(ProofError::CorruptedProof(reason)) if reason == expected)
        }

        #[test]
        fn should_verify_a_named_limit_only_against_that_limit() {
            for named in [1, DEFAULT_QUERY_LIMIT, DEFAULT_QUERY_LIMIT + 400] {
                let tried = RefCell::new(vec![]);
                let error = verify_page_drive_proves(Some(named), |limit| {
                    tried.borrow_mut().push(limit);
                    Err::<(), _>(refused("named limit"))
                })
                .expect_err("expected the named limit to be refused");
                assert!(is_refused(&error, "named limit"), "got {error:?}");
                assert_eq!(tried.into_inner(), vec![Some(named)]);
            }
        }

        #[test]
        fn should_verify_a_missing_limit_as_the_default_page_first() {
            let tried = RefCell::new(vec![]);
            let verified_as = verify_page_drive_proves(None, |limit| {
                tried.borrow_mut().push(limit);
                Ok(limit)
            })
            .expect("expected the default page to verify");
            assert_eq!(verified_as, Some(DEFAULT_QUERY_LIMIT));
            assert_eq!(tried.into_inner(), vec![Some(DEFAULT_QUERY_LIMIT)]);
        }

        #[test]
        fn should_verify_a_missing_limit_as_no_limit_when_the_default_page_is_refused() {
            let tried = RefCell::new(vec![]);
            let verified_as = verify_page_drive_proves(None, |limit| {
                tried.borrow_mut().push(limit);
                match limit {
                    Some(_) => Err(refused("more data than limit")),
                    None => Ok(limit),
                }
            })
            .expect("expected no limit to verify");
            assert_eq!(verified_as, None);
            assert_eq!(tried.into_inner(), vec![Some(DEFAULT_QUERY_LIMIT), None]);
        }

        #[test]
        fn should_return_the_default_page_error_when_both_are_refused() {
            let error = verify_page_drive_proves(None, |limit| {
                Err::<(), _>(refused(if limit.is_some() {
                    "default page"
                } else {
                    "no limit"
                }))
            })
            .expect_err("expected both readings to be refused");
            assert!(is_refused(&error, "default page"), "got {error:?}");
        }
    }
}
