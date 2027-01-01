//! What the host agrees to pay in action fees reaches the bytes each document write signs.

use super::*;
use crate::platform_wallet_ffi_result_free;
use crate::runtime::runtime;
use crate::test_fixtures::{mock_manager_over, noop_persister};
use dash_sdk::platform::DocumentQuery;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dash_sdk::{RequestSettings, SdkBuilder};
use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::factory::DataContractFactory;
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{platform_value, BinaryData, Value};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::sync::{Arc, Mutex};

const OWNER: [u8; 32] = [3; 32];
const OTHER: [u8; 32] = [4; 32];
const DOCUMENT: [u8; 32] = [2; 32];

/// Keeps the bytes it is asked to sign.
#[derive(Debug, Default)]
struct SignedBytes(Mutex<Vec<Vec<u8>>>);

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for SignedBytes {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.lock().unwrap().push(data.to_vec());
        Ok(vec![7; 65].into())
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "a document transition has no witness".to_string(),
        ))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A `note` type every write but a delete by values acts on, and the `mark` type that one needs.
fn contract() -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                },
                "mark": {
                    "type": "object",
                    "indexOnly": true,
                    "documentsMutable": false,
                    "canBeDeleted": true,
                    "indices": [
                        {"name": "byTag", "properties": [{"tag": "asc"}], "terminal": "$ownerId"}
                    ],
                    "properties": {
                        "tag": {"type": "string", "minLength": 1, "maxLength": 63, "position": 0}
                    },
                    "required": ["tag"],
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

/// What the signer was asked to sign for `write`, called with a wallet that holds `OWNER` and
/// reads `contract`, with the note `DOCUMENT` belonging to `note_owner`. The mock SDK answers no
/// broadcast, so every write fails once it has signed.
fn bytes_signed_by(
    contract: &DataContract,
    note_owner: [u8; 32],
    write: impl FnOnce(Handle, *mut SignerHandle) -> PlatformWalletFFIResult,
) -> Vec<Vec<u8>> {
    let owner = Identifier::from(OWNER);
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .unwrap();
    let note = DocumentV0 {
        id: Identifier::from(DOCUMENT),
        owner_id: Identifier::from(note_owner),
        properties: BTreeMap::from([("message".to_string(), Value::Text("hi".to_string()))]),
        revision: Some(1),
        ..Default::default()
    };
    runtime().block_on(async {
        let mut mock = sdk.mock();
        mock.expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        mock.expect_fetch(
            DocumentQuery::new(Arc::new(contract.clone()), "note")
                .unwrap()
                .with_document_id(&Identifier::from(DOCUMENT)),
            Some(Document::V0(note)),
        )
        .await
        .unwrap();
        mock.expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    });
    let manager = mock_manager_over(sdk, noop_persister());
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[7; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        ))
        .unwrap();
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_SECP256K1,
        data: vec![7; 33].into(),
        ..Default::default()
    }
    .into();
    runtime().block_on(async {
        wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(
                IdentityV0 {
                    id: owner,
                    public_keys: [(1, key)].into(),
                    balance: 100_000_000,
                    revision: 0,
                }
                .into(),
                0,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
    });
    let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
    let signed = Arc::new(SignedBytes::default());
    let signer = Box::new(VTableSigner::from_native(signed.clone()));

    let mut result = write(
        handle,
        Box::as_ref(&signer) as *const VTableSigner as *mut SignerHandle,
    );
    assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    PLATFORM_WALLET_STORAGE.remove(handle);

    let signed = signed.0.lock().unwrap().clone();
    signed
}

/// Every write a document type may charge for, in both its forms, signs the agreement behind the
/// pointer it is given, and nothing for a null one.
#[test]
fn should_sign_each_document_write_with_the_action_fee_agreement_it_is_given() {
    let agreement = DashSDKDocumentActionFeeAgreement {
        owner: 0x1122_3344_5566,
        moderators: 0x2233_4455_6677,
        has_fee_multiplier: true,
        known_fee_multiplier_permille: 1_234,
        fee_multiplier_increase_tolerance_percent: 20,
    };
    let agreed = dpp::bincode::encode_to_vec(
        unsafe { convert_action_fee_agreement(&agreement) }.expect("an agreement"),
        dpp::bincode::config::standard().with_big_endian(),
    )
    .unwrap();
    let states = |signed: &[u8]| signed.windows(agreed.len()).any(|bytes| bytes == agreed);

    let contract = contract();
    let contract_id = contract.id().to_buffer();
    let contract_id = contract_id.as_ptr();
    let (owner, other, document) = (OWNER.as_ptr(), OTHER.as_ptr(), DOCUMENT.as_ptr());
    let note = CString::new("note").unwrap();
    let note = note.as_ptr();
    let mark = CString::new("mark").unwrap();
    let mark = mark.as_ptr();
    let message = CString::new(r#"{"message":"hello"}"#).unwrap();
    let message = message.as_ptr();
    let tag = CString::new(r#"{"tag":"dash"}"#).unwrap();
    let tag = tag.as_ptr();
    let mut out_id = [0u8; 32];
    let out_id = out_id.as_mut_ptr();
    let mut out_json: *mut c_char = ptr::null_mut();
    let out_json: *mut *mut c_char = &mut out_json;
    let mut waited: *mut c_char = ptr::null_mut();
    let waited: *mut *mut c_char = &mut waited;

    macro_rules! assert_signs_the_agreement {
        ($plain:ident, $with_wait_result:ident, $note_owner:expr,
         ($($input:expr),*), ($($output:expr),*)) => {{
            for given in [&agreement as *const _, ptr::null()] {
                let plain = bytes_signed_by(&contract, $note_owner, |wallet, signer| unsafe {
                    $plain(wallet, $($input,)* given, signer, $($output),*)
                });
                let waiting = bytes_signed_by(&contract, $note_owner, |wallet, signer| unsafe {
                    $with_wait_result(wallet, $($input,)* given, signer, $($output,)* waited)
                });
                for signed in [plain, waiting] {
                    assert!(!signed.is_empty(), "{}: nothing was signed", stringify!($plain));
                    assert_eq!(
                        signed.iter().all(|bytes| states(bytes)),
                        !given.is_null(),
                        "{}",
                        stringify!($plain)
                    );
                }
            }
        }};
    }

    assert_signs_the_agreement!(
        platform_wallet_create_document_with_signer,
        platform_wallet_create_document_with_signer_with_wait_result,
        OWNER,
        (owner, contract_id, note, message, 0),
        (out_id, out_json)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_replace,
        platform_wallet_document_replace_with_wait_result,
        OWNER,
        (owner, contract_id, note, document, message),
        (out_id, out_json)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_delete,
        platform_wallet_document_delete_with_wait_result,
        OWNER,
        (owner, contract_id, note, document),
        (out_id)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_delete_by_values,
        platform_wallet_document_delete_by_values_with_wait_result,
        OWNER,
        (owner, contract_id, mark, document, tag),
        (out_id)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_transfer,
        platform_wallet_document_transfer_with_wait_result,
        OWNER,
        (owner, contract_id, note, document, other),
        (out_id, out_json)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_set_price,
        platform_wallet_document_set_price_with_wait_result,
        OWNER,
        (owner, contract_id, note, document, 1_000),
        (out_id, out_json)
    );
    assert_signs_the_agreement!(
        platform_wallet_document_purchase,
        platform_wallet_document_purchase_with_wait_result,
        OTHER,
        (owner, contract_id, note, document, 1_000),
        (out_id, out_json)
    );
}
