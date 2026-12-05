//! Native Rust API for proof verification
//!
//! This module provides Rust-native functions for proof verification,
//! allowing other Rust/WASM projects to use wasm-drive-verify as a library.

use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::identifier::Identifier;
use dpp::identity::Identity;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::query::DriveDocumentQuery;
use drive::verify::contract::ProvedContractBytes;
use drive::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use std::collections::BTreeMap;

fn supported_grovedb_proof(proof: &[u8]) -> Result<&[u8], drive::error::Error> {
    require_supported_grovedb_proof_envelope(proof, "proof")?;
    Ok(proof)
}

/// Verify a full identity by identity ID
pub fn verify_full_identity_by_identity_id(
    proof: &[u8],
    is_proof_subset: bool,
    identity_id: [u8; 32],
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Option<Identity>), drive::error::Error> {
    Drive::verify_full_identity_by_identity_id(
        supported_grovedb_proof(proof)?,
        is_proof_subset,
        identity_id,
        platform_version,
    )
}

/// Verify a data contract by contract ID
pub fn verify_contract(
    proof: &[u8],
    contract_known_keeps_history: Option<bool>,
    is_proof_subset: bool,
    in_multiple_contract_proof_form: bool,
    contract_id: [u8; 32],
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Option<DataContract>), drive::error::Error> {
    Drive::verify_contract(
        supported_grovedb_proof(proof)?,
        contract_known_keeps_history,
        is_proof_subset,
        in_multiple_contract_proof_form,
        contract_id,
        platform_version,
    )
}

/// The bytes of a proved contract, not read, with the root the proof computes to.
///
/// [`verify_contract`] builds the contract before it returns, so before its caller can check
/// the root against a signed one. A caller that checks the root itself calls this, checks the
/// root, and builds the contract after ([`data_contract_from_proved_bytes`]): nothing is built
/// from a proof the network did not sign.
pub fn verify_contract_bytes(
    proof: &[u8],
    contract_known_keeps_history: Option<bool>,
    is_proof_subset: bool,
    in_multiple_contract_proof_form: bool,
    contract_id: [u8; 32],
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Option<Vec<u8>>), drive::error::Error> {
    let (root_hash, contract_bytes) = Drive::verify_contract_bytes(
        supported_grovedb_proof(proof)?,
        contract_known_keeps_history,
        is_proof_subset,
        in_multiple_contract_proof_form,
        contract_id,
        platform_version,
    )?;
    Ok((
        root_hash,
        contract_bytes.map(ProvedContractBytes::into_bytes),
    ))
}

/// The bytes of each proved revision of a contract by the date it is stored under, not read,
/// with the root the proof computes to: [`verify_contract_bytes`] for a contract's history.
pub fn verify_contract_history_bytes(
    proof: &[u8],
    contract_id: [u8; 32],
    start_at_date: u64,
    limit: Option<u16>,
    offset: Option<u16>,
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Option<BTreeMap<u64, Vec<u8>>>), drive::error::Error> {
    let (root_hash, history) = Drive::verify_contract_history_bytes(
        supported_grovedb_proof(proof)?,
        contract_id,
        start_at_date,
        limit,
        offset,
        platform_version,
    )?;
    Ok((
        root_hash,
        history.map(|revisions| {
            revisions
                .into_iter()
                .map(|(date, bytes)| (date, bytes.into_bytes()))
                .collect()
        }),
    ))
}

/// One page of the contract enumeration as `(contract id, contract bytes)` rows, the bytes
/// not read and absent on an ids-only page, with the root the proof computes to:
/// [`verify_contract_bytes`] for a page of contracts.
///
/// Build each row's contract with [`data_contract_from_proved_bytes`] and the row's contract
/// id, which holds the contract to the id it was proved under.
// TODO: Use type alias or struct
#[allow(clippy::type_complexity)]
pub fn verify_contracts_by_range_bytes(
    proof: &[u8],
    start_at: Option<([u8; 32], bool)>,
    limit: u16,
    ids_only: bool,
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Vec<([u8; 32], Option<Vec<u8>>)>), drive::error::Error> {
    let (root_hash, page) = Drive::verify_contracts_by_range_bytes(
        supported_grovedb_proof(proof)?,
        start_at,
        limit,
        ids_only,
        platform_version,
    )?;
    Ok((
        root_hash,
        page.into_iter()
            .map(|(contract_id, bytes)| {
                (
                    contract_id.to_buffer(),
                    bytes.map(ProvedContractBytes::into_bytes),
                )
            })
            .collect(),
    ))
}

/// The contract a verifier's bytes hold ([`verify_contract_bytes`] and the others named
/// `_bytes`), built as a proof's contract is always built: within the bounds of a contract a
/// node stores. For after the root those bytes were given under has been checked against a
/// signed one.
///
/// `proved_under` is the contract id the bytes were proved under, where the verifier gave
/// one beside them (a row of [`verify_contracts_by_range_bytes`]): a contract carrying
/// another id is refused.
pub fn data_contract_from_proved_bytes(
    contract_bytes: &[u8],
    proved_under: Option<[u8; 32]>,
    platform_version: &PlatformVersion,
) -> Result<DataContract, drive::error::Error> {
    let proved = ProvedContractBytes::from_bytes_a_verifier_gave(contract_bytes.to_vec());
    match proved_under {
        Some(contract_id) => {
            proved.into_contract_proved_under(Identifier::from(contract_id), platform_version)
        }
        None => proved.into_contract(platform_version),
    }
}

/// The root the proof of a contract create or update computes to, with no contract built,
/// and `None` for a transition of any other kind.
///
/// Verifying such a proof builds the contract it carries before the caller can check the
/// root. A caller that checks the root itself calls this first, checks the root it gives, and
/// verifies the proof after.
pub fn verify_state_transition_proof_root_before_contract_build(
    state_transition: &StateTransition,
    proof: &[u8],
    platform_version: &PlatformVersion,
) -> Result<Option<[u8; 32]>, drive::error::Error> {
    // A transition that carries no contract has no proof to read first, whatever is passed
    if !matches!(
        state_transition,
        StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_)
    ) {
        return Ok(None);
    }
    Drive::verify_state_transition_proof_root_before_contract_build(
        state_transition,
        supported_grovedb_proof(proof)?,
        platform_version,
        platform_version,
    )
}

/// Verify documents using a query
pub fn verify_documents_with_query(
    proof: &[u8],
    query: &DriveDocumentQuery,
    platform_version: &PlatformVersion,
) -> Result<([u8; 32], Vec<Document>), drive::error::Error> {
    query.verify_proof(supported_grovedb_proof(proof)?, platform_version)
}

#[cfg(test)]
mod tests {
    use super::{
        data_contract_from_proved_bytes, verify_contract, verify_contract_bytes,
        verify_contract_history_bytes, verify_contracts_by_range_bytes,
        verify_documents_with_query, verify_full_identity_by_identity_id,
        verify_state_transition_proof_root_before_contract_build,
    };
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::data_contracts::SystemDataContract;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV0,
    };
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use drive::error::proof::ProofError;
    use drive::error::Error;
    use drive::query::DriveDocumentQuery;

    /// A bincode-encoded GroveDB proof envelope discriminant with no payload.
    fn envelope_only_proof(version: u32) -> Vec<u8> {
        bincode::encode_to_vec(version, PLATFORM_BINCODE_CONFIG).expect("encode envelope version")
    }

    fn assert_rejected_envelope(result: Result<(), Error>) {
        let error = result.expect_err("V0 envelope must be rejected");
        assert!(
            matches!(
                error,
                Error::Proof(ProofError::UnsupportedGroveDBProofEnvelopeVersion {
                    proof: "proof",
                    version: 0,
                    minimum: 1,
                    ..
                })
            ),
            "expected envelope rejection, got {error:?}"
        );
    }

    fn assert_not_an_envelope_rejection(result: Result<(), Error>) {
        let error = result.expect_err("payload without a proof body cannot verify");
        assert!(
            !matches!(
                error,
                Error::Proof(
                    ProofError::UnsupportedGroveDBProofEnvelopeVersion { .. }
                        | ProofError::InvalidGroveDBProofEnvelope { .. }
                )
            ),
            "must not be rejected by the envelope policy: {error}"
        );
    }

    fn dpns_domain_query<'a>(
        contract: &'a DataContract,
        platform_version: &PlatformVersion,
    ) -> DriveDocumentQuery<'a> {
        DriveDocumentQuery::from_sql_expr(
            "select * from domain limit 1",
            contract,
            None,
            platform_version,
        )
        .expect("DPNS domain query")
    }

    /// The protocol version the proofs below were made at: its nodes store a contract as its
    /// typed definitions.
    const PROVED_AT: u32 = 16;

    /// The id of the wallet utils contract.
    const PROVED_CONTRACT_ID: &str =
        "5c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c";

    /// The root of the state the proofs below are of.
    const PROVED_ROOT: &str = "625bbdfec78582d71003541518aab2448816773ed7feb6cd7b51aef51e450983";

    /// The proof of the wallet utils contract, in a state holding the initial structure and
    /// that contract (`Drive::prove_contract`).
    const CONTRACT_PROOF: &str = "01008d016f30978482fae9ce3d8f3f3fe9cc32ca658fd973ca2d6e5b2fdfaac985bff76504014000240201205c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c003787042701545df7cd56b86dd831f6b286d31818678fcc699c50062e2558d76f10014739fd1f424077d28394df85e773aa55bc02434c574fef20b37b517a2972aece11010140004904205c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c0005020101010095a1f0a1ff7191fab94495da99332689e13ab2950b19293f4f4c7b30065ba26001205c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c00fb022703010001de00fb01d9035c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c020000000001010000000001000000000000000000000000000000000000000000000000000000000000000000010a74784d657461646174610003086b6579496e646578fc000420030001000000375468652064657269766174696f6e20696e646578207573656420746f206372656174652074686520656e6372797074696f6e206b65792e12656e6372797074696f6e4b6579496e646578fc00042003000101000068546865207365636f6e6461727920696e646578207573656420746f206465726976652074686520656e6372797074696f6e206b65792074686174206973207573656420746f20656e637279707420616e64206465637279707420656e63727970746564446174612e11656e637279707465644d65746164617461fc0004007300040220fb100024656e63727970746564206d65746164617461207573696e67204145532d4342432d3235360f04086b6579496e64657812656e6372797074696f6e4b6579496e64657811656e637279707465644d657461646174610a24757064617465644174010775706461746564010208246f776e65724964000a24757064617465644174000100010000000000000000000000025e1cd0a05f12cc8a34cb817e3d5df58f91b2c3effbabc438c0f4b5dee844e0b81001120fd9b394a79fafaaebf0b425908760f99a73c6acf9b7d7b5c29fe5d95b9a231100";

    /// The proof that the same state holds no contract of id `ab…ab`.
    const ABSENCE_PROOF: &str = "01008d016f30978482fae9ce3d8f3f3fe9cc32ca658fd973ca2d6e5b2fdfaac985bff76504014000240201205c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c003787042701545df7cd56b86dd831f6b286d31818678fcc699c50062e2558d76f10014739fd1f424077d28394df85e773aa55bc02434c574fef20b37b517a2972aece11010140004205205c140e655c0265bbc2a808716de1847985135918ad51cdfd0b76664ba95ba37c95a1f0a1ff7191fab94495da99332689e13ab2950b19293f4f4c7b30065ba26000";

    fn bytes_of<const N: usize>(text: &str) -> [u8; N] {
        hex::decode(text)
            .expect("expected hexadecimal")
            .try_into()
            .expect("expected the length")
    }

    /// The verifier that builds nothing gives the root the building verifier gives, and the
    /// bytes the contract is stored in. Built once the root is known, they are the contract
    /// the building verifier gives.
    #[test]
    fn should_give_the_bytes_of_a_proved_contract_to_build_after_the_root_is_checked() {
        let platform_version = PlatformVersion::get(PROVED_AT).expect("expected the version");
        let proof = hex::decode(CONTRACT_PROOF).expect("expected hexadecimal");
        let contract_id: [u8; 32] = bytes_of(PROVED_CONTRACT_ID);

        let (root_hash, built) =
            verify_contract(&proof, None, false, false, contract_id, platform_version)
                .expect("expected the proof to verify");
        let built = built.expect("expected the contract");
        assert_eq!(root_hash, bytes_of::<32>(PROVED_ROOT));
        assert_eq!(
            built,
            load_system_data_contract(SystemDataContract::WalletUtils, platform_version)
                .expect("expected the wallet utils contract")
        );

        let (bytes_root_hash, contract_bytes) =
            verify_contract_bytes(&proof, None, false, false, contract_id, platform_version)
                .expect("expected the proof to verify");
        assert_eq!(bytes_root_hash, root_hash);
        let contract_bytes = contract_bytes.expect("expected the bytes of the contract");
        // Typed definitions, as a node stores a contract from protocol version 16
        assert_eq!(contract_bytes.first(), Some(&3));

        // Here a caller checks the root against a signed one, and builds after
        assert_eq!(
            data_contract_from_proved_bytes(&contract_bytes, None, platform_version)
                .expect("expected the bytes to build the contract"),
            built
        );
        assert_eq!(
            data_contract_from_proved_bytes(&contract_bytes, Some(contract_id), platform_version)
                .expect("expected the bytes to build the contract proved under its id"),
            built
        );
        // Bytes proved under another id are another contract's
        let error =
            data_contract_from_proved_bytes(&contract_bytes, Some([0xab; 32]), platform_version)
                .expect_err("expected the contract to be held to the id it was proved under");
        assert!(matches!(error, Error::Proof(_)), "{error:?}");
        // And bytes that are no contract build none
        data_contract_from_proved_bytes(&[0xff; 40], None, platform_version)
            .expect_err("expected bytes that are no contract to build none");
    }

    /// A contract the proof shows absent has no bytes, under the same root.
    #[test]
    fn should_give_no_bytes_for_a_contract_proved_absent() {
        let platform_version = PlatformVersion::get(PROVED_AT).expect("expected the version");
        let proof = hex::decode(ABSENCE_PROOF).expect("expected hexadecimal");
        let (root_hash, contract_bytes) =
            verify_contract_bytes(&proof, None, false, false, [0xab; 32], platform_version)
                .expect("expected the proof to verify");
        assert_eq!(root_hash, bytes_of::<32>(PROVED_ROOT));
        assert_eq!(contract_bytes, None);
    }

    /// The verifiers that build nothing hold a proof to the envelope the others hold it to.
    #[test]
    fn bytes_entry_points_reject_legacy_envelope() {
        let platform_version = PlatformVersion::latest();
        let legacy = envelope_only_proof(0);
        assert_rejected_envelope(
            verify_contract_bytes(&legacy, None, false, false, [0u8; 32], platform_version)
                .map(|_| ()),
        );
        assert_rejected_envelope(
            verify_contract_history_bytes(&legacy, [0u8; 32], 0, None, None, platform_version)
                .map(|_| ()),
        );
        assert_rejected_envelope(
            verify_contracts_by_range_bytes(&legacy, None, 10, false, platform_version).map(|_| ()),
        );

        let current = envelope_only_proof(1);
        assert_not_an_envelope_rejection(
            verify_contract_bytes(&current, None, false, false, [0u8; 32], platform_version)
                .map(|_| ()),
        );
        assert_not_an_envelope_rejection(
            verify_contract_history_bytes(&current, [0u8; 32], 0, None, None, platform_version)
                .map(|_| ()),
        );
        assert_not_an_envelope_rejection(
            verify_contracts_by_range_bytes(&current, None, 10, false, platform_version)
                .map(|_| ()),
        );
    }

    /// A transition that carries no contract has no root to read first: its proof is not
    /// read at all. One that carries a contract has its proof held to the envelope.
    #[test]
    fn should_read_a_root_first_only_for_a_transition_that_carries_a_contract() {
        let platform_version = PlatformVersion::latest();
        let transfer = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default()),
        );
        assert_eq!(
            verify_state_transition_proof_root_before_contract_build(
                &transfer,
                &envelope_only_proof(0),
                platform_version,
            )
            .expect("expected no proof to be read"),
            None
        );

        let contract = load_system_data_contract(SystemDataContract::WalletUtils, platform_version)
            .expect("expected the wallet utils contract");
        let create = StateTransition::DataContractCreate(DataContractCreateTransition::V0(
            DataContractCreateTransitionV0 {
                data_contract:
                    DataContractInSerializationFormat::try_from_data_contract_for_transition(
                        &contract,
                        platform_version,
                    )
                    .expect("expected the contract in the format a transition carries"),
                identity_nonce: 0,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
        ));
        assert_rejected_envelope(
            verify_state_transition_proof_root_before_contract_build(
                &create,
                &envelope_only_proof(0),
                platform_version,
            )
            .map(|_| ()),
        );
    }

    #[test]
    fn identity_entry_point_rejects_legacy_envelope() {
        let result = verify_full_identity_by_identity_id(
            &envelope_only_proof(0),
            false,
            [0u8; 32],
            PlatformVersion::latest(),
        )
        .map(|_| ());
        assert_rejected_envelope(result);
    }

    #[test]
    fn contract_entry_point_rejects_legacy_envelope() {
        let result = verify_contract(
            &envelope_only_proof(0),
            None,
            false,
            false,
            [0u8; 32],
            PlatformVersion::latest(),
        )
        .map(|_| ());
        assert_rejected_envelope(result);
    }

    #[test]
    fn documents_entry_point_rejects_legacy_envelope() {
        let platform_version = PlatformVersion::latest();
        let contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS contract");
        let query = dpns_domain_query(&contract, platform_version);

        let result = verify_documents_with_query(&envelope_only_proof(0), &query, platform_version)
            .map(|_| ());
        assert_rejected_envelope(result);
    }

    /// The floor does not depend on the protocol version a caller verifies
    /// with: the last shipped one refuses V0 too.
    #[test]
    fn entry_points_reject_legacy_envelope_at_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        let contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS contract");
        let query = dpns_domain_query(&contract, platform_version);
        let truncated_v0 = envelope_only_proof(0);

        assert_rejected_envelope(
            verify_full_identity_by_identity_id(&truncated_v0, false, [0u8; 32], platform_version)
                .map(|_| ()),
        );
        assert_rejected_envelope(
            verify_contract(
                &truncated_v0,
                None,
                false,
                false,
                [0u8; 32],
                platform_version,
            )
            .map(|_| ()),
        );
        assert_rejected_envelope(
            verify_documents_with_query(&truncated_v0, &query, platform_version).map(|_| ()),
        );
    }

    #[test]
    fn entry_points_pass_v1_envelopes_through_to_drive() {
        let platform_version = PlatformVersion::latest();
        let contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS contract");
        let query = dpns_domain_query(&contract, platform_version);
        let truncated_v1 = envelope_only_proof(1);

        // A V1 discriminant with no payload clears the envelope gate and is
        // then rejected by Drive's own decoder, never by the envelope policy.
        assert_not_an_envelope_rejection(
            verify_full_identity_by_identity_id(&truncated_v1, false, [0u8; 32], platform_version)
                .map(|_| ()),
        );
        assert_not_an_envelope_rejection(
            verify_contract(
                &truncated_v1,
                None,
                false,
                false,
                [0u8; 32],
                platform_version,
            )
            .map(|_| ()),
        );
        assert_not_an_envelope_rejection(
            verify_documents_with_query(&truncated_v1, &query, platform_version).map(|_| ()),
        );
    }
}
