use crate::types::{Elements, KeysInPath};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_path_elements_request, GetPathElementsRequest, GetPathElementsResponse, Proof,
    ResponseMetadata,
};
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::dashcore::{Network, OutPoint};
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::version::PlatformVersion;
use drive::drive::RootTree;
use drive::grovedb::Element;

/// The length of the key an asset lock outpoint is stored under.
const OUTPOINT_KEY_LENGTH: usize = 36;

/// Where Platform stores what it knows about one asset lock outpoint.
///
/// The key is the transaction id in the byte order Core hashes it in, followed by the
/// output index as four little-endian bytes.
pub fn asset_lock_outpoint_keys_in_path(outpoint: &OutPoint) -> KeysInPath {
    let mut key = outpoint.txid.to_byte_array().to_vec();
    key.extend_from_slice(&outpoint.vout.to_le_bytes());
    KeysInPath {
        path: asset_lock_outpoints_path(),
        keys: vec![key],
    }
}

fn asset_lock_outpoints_path() -> Vec<Vec<u8>> {
    vec![vec![RootTree::SpentAssetLockTransactions as u8]]
}

/// The outpoint key of a request for one asset lock outpoint, with proof.
fn requested_outpoint_key(request: &GetPathElementsRequest) -> Result<&[u8], Error> {
    let get_path_elements_request::Version::V0(request) =
        request.version.as_ref().ok_or(Error::EmptyVersion)?;
    if !request.prove {
        return Err(Error::RequestError {
            error: "the state of an asset lock outpoint cannot be read without a proof".to_string(),
        });
    }
    if request.path != asset_lock_outpoints_path() {
        return Err(Error::RequestError {
            error: "the request does not read the asset lock outpoints".to_string(),
        });
    }
    match request.keys.as_slice() {
        [key] if key.len() == OUTPOINT_KEY_LENGTH => Ok(key),
        _ => Err(Error::RequestError {
            error: "the request must name exactly one 36-byte asset lock outpoint".to_string(),
        }),
    }
}

/// What the verified elements say about the outpoint stored under `key`.
///
/// The proof was verified for `key` alone, so a result without it is a proof that nothing
/// is stored there.
fn stored_asset_lock_info(
    key: &[u8],
    elements: Option<Elements>,
) -> Result<StoredAssetLockInfo, Error> {
    let mut elements = elements.unwrap_or_default();
    let element = elements.shift_remove(key).flatten();
    if !elements.is_empty() {
        return Err(Error::ResponseDecodeError {
            error: "the proof holds elements other than the requested asset lock outpoint"
                .to_string(),
        });
    }
    match element {
        None => Ok(StoredAssetLockInfo::NotPresent),
        Some(Element::Item(bytes, _)) if bytes.is_empty() => Ok(StoredAssetLockInfo::FullyConsumed),
        Some(Element::Item(bytes, _)) => {
            AssetLockValue::deserialize_from_bytes_untrusted_exact(&bytes)
                .map(StoredAssetLockInfo::PartiallyConsumed)
                .map_err(|error| Error::ResponseDecodeError {
                    error: format!("the stored asset lock value cannot be read: {error}"),
                })
        }
        Some(_) => Err(Error::ResponseDecodeError {
            error: "the asset lock outpoint is not stored as an item".to_string(),
        }),
    }
}

/// The state of one asset lock outpoint, read from the proof `getPathElements` returns for
/// [`asset_lock_outpoint_keys_in_path`].
///
/// The result is always `Some`: an outpoint Platform has not seen is
/// [`StoredAssetLockInfo::NotPresent`], and that too is proved.
impl FromProof<GetPathElementsRequest> for StoredAssetLockInfo {
    type Request = GetPathElementsRequest;
    type Response = GetPathElementsResponse;

    fn check_request(
        request: &Self::Request,
        _platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        requested_outpoint_key(request).map(|_| ())
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: GetPathElementsRequest = request.into();
        let key = requested_outpoint_key(&request)?.to_vec();
        let (elements, metadata, proof) =
            <Elements as FromProof<GetPathElementsRequest>>::maybe_from_proof_with_metadata(
                request,
                response,
                network,
                platform_version,
                provider,
            )?;
        let info = stored_asset_lock_info(&key, elements)?;
        Ok((Some(info), metadata, proof))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_proof::fixtures::{
        sign_state_proof, signing_key, TestQuorum, QUORUM_HASH, QUORUM_TYPE,
    };
    use dapi_grpc::platform::v0::get_path_elements_request::GetPathElementsRequestV0;
    use dapi_grpc::platform::v0::get_path_elements_response::{
        get_path_elements_response_v0::{Elements as UnprovedElements, Result as ResponseResult},
        GetPathElementsResponseV0, Version,
    };
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
    use dpp::dashcore::Txid;

    // The vectors were made with Drive at protocol 16: after the initial state structure,
    // `AddUsedAssetLock` stored the outpoint [1; 36] with no credits left and [3; 36] with
    // 25 of 100 credits left, and `prove_elements` proved [1; 36], [2; 36] and [3; 36] one
    // at a time. `root.hex` is the root hash of that state, read from GroveDB and not from
    // a verifier.
    const FULLY_CONSUMED: [u8; 36] = [1; 36];
    const NOT_PRESENT: [u8; 36] = [2; 36];
    const PARTIALLY_CONSUMED: [u8; 36] = [3; 36];
    const FULLY_CONSUMED_PROOF: &str =
        include_str!("../../tests/vectors/asset-lock-outpoint/fully_consumed.proof.hex");
    const NOT_PRESENT_PROOF: &str =
        include_str!("../../tests/vectors/asset-lock-outpoint/not_present.proof.hex");
    const PARTIALLY_CONSUMED_PROOF: &str =
        include_str!("../../tests/vectors/asset-lock-outpoint/partially_consumed.proof.hex");
    const ROOT: &str = include_str!("../../tests/vectors/asset-lock-outpoint/root.hex");

    fn request(key: &[u8]) -> GetPathElementsRequest {
        GetPathElementsRequest {
            version: Some(get_path_elements_request::Version::V0(
                GetPathElementsRequestV0 {
                    path: asset_lock_outpoints_path(),
                    keys: vec![key.to_vec()],
                    prove: true,
                },
            )),
        }
    }

    fn metadata() -> ResponseMetadata {
        ResponseMetadata {
            height: 100,
            core_chain_locked_height: 42,
            epoch: 0,
            time_ms: 1_000_000,
            protocol_version: PlatformVersion::latest().protocol_version,
            chain_id: "asset-lock-test".to_string(),
        }
    }

    fn signed_proof(grovedb_proof: &str, metadata: &ResponseMetadata) -> Proof {
        let mut proof = Proof {
            grovedb_proof: hex::decode(grovedb_proof.trim()).expect("should decode the proof"),
            quorum_hash: QUORUM_HASH.to_vec(),
            signature: vec![],
            round: 1,
            block_id_hash: vec![3; 32],
            quorum_type: QUORUM_TYPE,
        };
        let root: [u8; 32] = hex::decode(ROOT.trim())
            .expect("should decode the root hash")
            .try_into()
            .expect("should be a 32-byte root hash");
        sign_state_proof(&signing_key(), metadata, root, &mut proof);
        proof
    }

    fn response(result: ResponseResult) -> GetPathElementsResponse {
        GetPathElementsResponse {
            version: Some(Version::V0(GetPathElementsResponseV0 {
                metadata: Some(metadata()),
                result: Some(result),
            })),
        }
    }

    fn verify(
        request: GetPathElementsRequest,
        response: GetPathElementsResponse,
        provider: &TestQuorum,
    ) -> Result<Option<StoredAssetLockInfo>, Error> {
        StoredAssetLockInfo::maybe_from_proof_with_metadata(
            request,
            response,
            Network::Testnet,
            PlatformVersion::latest(),
            provider,
        )
        .map(|(info, _, _)| info)
    }

    fn verify_proof(key: &[u8], grovedb_proof: &str) -> Result<Option<StoredAssetLockInfo>, Error> {
        verify(
            request(key),
            response(ResponseResult::Proof(signed_proof(
                grovedb_proof,
                &metadata(),
            ))),
            &TestQuorum::new(),
        )
    }

    #[test]
    fn should_store_the_outpoint_under_internal_txid_and_little_endian_index() {
        let txid_bytes = std::array::from_fn(|i| i as u8);
        let outpoint = OutPoint::new(Txid::from_byte_array(txid_bytes), 0x01020304);

        let keys_in_path = asset_lock_outpoint_keys_in_path(&outpoint);

        assert_eq!(
            keys_in_path.path,
            vec![vec![RootTree::SpentAssetLockTransactions as u8]]
        );
        assert_eq!(keys_in_path.keys.len(), 1);
        assert_eq!(&keys_in_path.keys[0][..32], &txid_bytes);
        assert_eq!(&keys_in_path.keys[0][32..], &[4, 3, 2, 1]);
    }

    #[test]
    fn should_read_each_state_of_an_asset_lock_outpoint() {
        assert_eq!(
            verify_proof(&FULLY_CONSUMED, FULLY_CONSUMED_PROOF).expect("should verify"),
            Some(StoredAssetLockInfo::FullyConsumed)
        );
        assert_eq!(
            verify_proof(&NOT_PRESENT, NOT_PRESENT_PROOF).expect("should verify"),
            Some(StoredAssetLockInfo::NotPresent)
        );
        let Some(StoredAssetLockInfo::PartiallyConsumed(value)) =
            verify_proof(&PARTIALLY_CONSUMED, PARTIALLY_CONSUMED_PROOF).expect("should verify")
        else {
            panic!("expected a partially consumed asset lock");
        };
        assert_eq!(value.initial_credit_value(), 100);
        assert_eq!(value.remaining_credit_value(), 25);
    }

    #[test]
    fn should_not_read_an_outpoint_as_not_present_from_a_proof_for_another_outpoint() {
        // This proof covers [1; 36] only: everything stored above it is behind a hash.
        for key in [NOT_PRESENT, PARTIALLY_CONSUMED, [9; 36]] {
            let error = verify_proof(&key, FULLY_CONSUMED_PROOF)
                .expect_err("should refuse a proof that does not cover the outpoint");
            assert!(
                matches!(error, Error::DriveError { .. }),
                "unexpected error: {error:?}"
            );
        }

        // The proof that [2; 36] is not stored shows its neighbours [1; 36] and [3; 36].
        // Asked about a neighbour, it is refused or it shows what is stored there.
        for key in [FULLY_CONSUMED, PARTIALLY_CONSUMED] {
            if let Ok(info) = verify_proof(&key, NOT_PRESENT_PROOF) {
                assert!(
                    !matches!(info, Some(StoredAssetLockInfo::NotPresent) | None),
                    "a stored outpoint was read as not present"
                );
            }
        }
    }

    #[test]
    fn should_not_read_an_outpoint_as_not_present_without_the_quorum_signature() {
        let metadata = metadata();
        let mut proof = signed_proof(NOT_PRESENT_PROOF, &metadata);
        proof.signature[0] ^= 1;
        let provider = TestQuorum::new();

        let error = verify(
            request(&NOT_PRESENT),
            response(ResponseResult::Proof(proof)),
            &provider,
        )
        .expect_err("should refuse an unsigned state");

        assert!(
            matches!(
                error,
                Error::InvalidSignature { .. } | Error::SignatureVerificationError { .. }
            ),
            "unexpected error: {error:?}"
        );
        assert!(provider
            .verified
            .lock()
            .expect("should lock the verified heights")
            .is_empty());
    }

    #[test]
    fn should_refuse_an_answer_without_a_proof() {
        let error = verify(
            request(&NOT_PRESENT),
            response(ResponseResult::Elements(UnprovedElements {
                elements: vec![],
            })),
            &TestQuorum::new(),
        )
        .expect_err("should refuse an answer no quorum signed");

        assert!(matches!(error, Error::NoProofInResult));
    }

    #[test]
    fn should_refuse_a_request_that_does_not_read_one_proved_outpoint() {
        let unproved = {
            let mut request = request(&NOT_PRESENT);
            let Some(get_path_elements_request::Version::V0(v0)) = &mut request.version else {
                panic!("expected a V0 request");
            };
            v0.prove = false;
            request
        };
        let another_tree = {
            let mut request = request(&NOT_PRESENT);
            let Some(get_path_elements_request::Version::V0(v0)) = &mut request.version else {
                panic!("expected a V0 request");
            };
            v0.path = vec![vec![RootTree::Misc as u8]];
            request
        };
        let two_keys = {
            let mut request = request(&NOT_PRESENT);
            let Some(get_path_elements_request::Version::V0(v0)) = &mut request.version else {
                panic!("expected a V0 request");
            };
            v0.keys.push(FULLY_CONSUMED.to_vec());
            request
        };

        for request in [unproved, another_tree, two_keys, request(&[2; 35])] {
            let error = <StoredAssetLockInfo as FromProof<GetPathElementsRequest>>::check_request(
                &request,
                PlatformVersion::latest(),
            )
            .expect_err("should refuse the request before it is sent");
            assert!(matches!(error, Error::RequestError { .. }));

            let error = verify(
                request,
                response(ResponseResult::Proof(signed_proof(
                    NOT_PRESENT_PROOF,
                    &metadata(),
                ))),
                &TestQuorum::new(),
            )
            .expect_err("should refuse to verify an answer to the request");
            assert!(matches!(error, Error::RequestError { .. }));
        }
    }

    #[test]
    fn should_refuse_an_outpoint_that_is_not_stored_as_an_asset_lock_value() {
        let stored = |element| Some(Elements::from_iter([(NOT_PRESENT.to_vec(), Some(element))]));

        for element in [Element::new_item(vec![0xff]), Element::empty_tree()] {
            let error = stored_asset_lock_info(&NOT_PRESENT, stored(element))
                .expect_err("should refuse the element");
            assert!(matches!(error, Error::ResponseDecodeError { .. }));
        }

        let error = stored_asset_lock_info(
            &NOT_PRESENT,
            Some(Elements::from_iter([(
                FULLY_CONSUMED.to_vec(),
                Some(Element::new_item(vec![])),
            )])),
        )
        .expect_err("should refuse an element stored under another key");
        assert!(matches!(error, Error::ResponseDecodeError { .. }));
    }
}
