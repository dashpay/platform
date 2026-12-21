use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use dash_sdk::{
    dapi_client::{mock::MockResult, transport::TransportRequest, DumpData, ExecutionResponse},
    dapi_grpc::platform::v0::{
        wait_for_state_transition_result_response::{
            wait_for_state_transition_result_response_v0::Result as WaitResult,
            Version as WaitVersion, WaitForStateTransitionResultResponseV0,
        },
        BroadcastStateTransitionResponse, Proof, ResponseMetadata,
        WaitForStateTransitionResultResponse,
    },
    error::ContextProviderError,
    platform::{
        transition::{
            broadcast_request::BroadcastRequestForStateTransition,
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        },
        ContextProvider,
    },
    query_types::IdentityNonceFetcher,
    RequestSettings, SdkBuilder,
};
use dashcore::{Address as DashAddress, Network, PubkeyHash, ScriptBuf};
use dpp::address_funds::AddressWitness;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::BinaryData;
use dpp::prelude::{CoreBlockHeight, Identifier};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;

use crate::test_support::{test_platform_wallet_manager_on, NoopTestPersister};
use crate::{BlockTime, WithdrawalOutcome};

const AMOUNT: u64 = 1_000_000_000;

/// The recorded identity-balance proof that rs-sdk's own withdrawal-wait test
/// verifies: a balance snapshot of one identity, signed by one quorum.
struct BalanceVector {
    identity_id: Identifier,
    metadata: ResponseMetadata,
    proof: Proof,
    quorum_type: u32,
    quorum_hash: [u8; 32],
    quorum_key: [u8; 48],
    balance: u64,
}

impl BalanceVector {
    fn load() -> Self {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rs-drive-proof-verifier/tests/vectors/identity-balance");
        let read = |file: &str| std::fs::read_to_string(directory.join(file)).unwrap();
        let hex_file = |file: &str| hex::decode(read(file).trim()).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&read("manifest.json")).unwrap();
        let number = |value: &serde_json::Value| value.as_u64().unwrap();
        let block = &manifest["block"];
        let proof_meta = &manifest["proof_meta"];
        let quorum_hash = hex::decode(proof_meta["quorum_hash_hex"].as_str().unwrap()).unwrap();
        Self {
            identity_id: Identifier::from_bytes(
                &hex::decode(manifest["request"]["identity_id"].as_str().unwrap()).unwrap(),
            )
            .unwrap(),
            metadata: ResponseMetadata {
                height: number(&block["height"]),
                core_chain_locked_height: number(&block["core_chain_locked_height"]) as u32,
                epoch: number(&block["epoch"]) as u32,
                time_ms: number(&block["time_ms"]),
                protocol_version: number(&block["protocol_version"]) as u32,
                chain_id: block["chain_id"].as_str().unwrap().to_string(),
            },
            proof: Proof {
                grovedb_proof: hex_file("proof.hex"),
                signature: hex_file("signature.hex"),
                quorum_hash: quorum_hash.clone(),
                block_id_hash: hex::decode(proof_meta["block_id_hash_hex"].as_str().unwrap())
                    .unwrap(),
                round: number(&proof_meta["round"]) as u32,
                quorum_type: number(&proof_meta["quorum_type"]) as u32,
            },
            quorum_type: number(&proof_meta["quorum_type"]) as u32,
            quorum_hash: quorum_hash.try_into().unwrap(),
            quorum_key: hex_file("quorum_pubkey.hex").try_into().unwrap(),
            balance: number(&manifest["expected"]["balance"]),
        }
    }
}

/// Knows only the vector's quorum.
struct VectorQuorum {
    quorum_type: u32,
    quorum_hash: [u8; 32],
    key: [u8; 48],
}

impl ContextProvider for VectorQuorum {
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
        quorum_type: u32,
        quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        if (quorum_type, quorum_hash) == (self.quorum_type, self.quorum_hash) {
            Ok(self.key)
        } else {
            Err(ContextProviderError::InvalidQuorum(
                "not the recorded quorum".to_string(),
            ))
        }
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

/// Signs every key with the same bytes, so the transition the test records
/// and the one the wallet broadcasts are identical.
#[derive(Debug)]
struct FixedSignature;

#[async_trait]
impl Signer<IdentityPublicKey> for FixedSignature {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(BinaryData::new(vec![7; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("a credit withdrawal has no address inputs")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

fn save<R: TransportRequest>(directory: &tempfile::TempDir, request: &R, response: &MockResult<R>) {
    let dump = DumpData::new(request, response);
    dump.save(&directory.path().join(dump.filename().unwrap()))
        .unwrap();
}

fn answered<R>(inner: R) -> ExecutionResponse<R> {
    ExecutionResponse {
        inner,
        retries: 0,
        address: "http://127.0.0.1".parse().unwrap(),
    }
}

fn destination() -> DashAddress {
    DashAddress::from_script(
        &ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([3; 20])),
        Network::Testnet,
    )
    .unwrap()
}

/// A withdrawal returns the balance its result proof carries, dated by that
/// proof's block, not by the nonce read before the broadcast.
#[tokio::test]
async fn should_return_the_balance_and_block_of_the_withdrawal_s_result_proof() {
    let vector = BalanceVector::load();
    let version = PlatformVersion::get(vector.metadata.protocol_version).unwrap();
    let key = IdentityPublicKey::random_masternode_transfer_key(0, Some(7), version)
        .unwrap()
        .0;
    let mut identity = Identity::create_basic_identity(vector.identity_id, version).unwrap();
    identity.add_public_key(key.clone());
    identity.set_balance(10 * AMOUNT);

    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .unwrap();
    sdk.set_context_provider(VectorQuorum {
        quorum_type: vector.quorum_type,
        quorum_hash: vector.quorum_hash,
        key: vector.quorum_key,
    })
    .unwrap();
    sdk.mock()
        .expect_fetch(identity.id(), Some(IdentityNonceFetcher(0)))
        .await
        .unwrap();
    // The nonce read's own block is the mock's default metadata, unlike the proof's.
    let transition = IdentityCreditWithdrawalTransition::try_from_identity(
        &identity,
        Some(CoreScript::new(destination().script_pubkey())),
        AMOUNT,
        Pooling::Never,
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        0,
        FixedSignature,
        Some(&key),
        PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
        1,
        version,
        None,
    )
    .await
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    save(
        &directory,
        &transition.broadcast_request_for_state_transition().unwrap(),
        &Ok(answered(BroadcastStateTransitionResponse {})),
    );
    save(
        &directory,
        &transition
            .wait_for_state_transition_result_request()
            .unwrap(),
        &Ok(answered(WaitForStateTransitionResultResponse {
            version: Some(WaitVersion::V0(WaitForStateTransitionResultResponseV0 {
                result: Some(WaitResult::Proof(vector.proof.clone())),
                metadata: Some(vector.metadata.clone()),
                state_before_block: None,
            })),
        })),
    );
    sdk.mock().load_expectations_sync(directory.path()).unwrap();
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    let outcome = wallet
        .identity()
        .withdraw_credits_with_signer(
            &identity,
            Some(destination()),
            AMOUNT,
            Some(&key),
            FixedSignature,
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        outcome,
        WithdrawalOutcome {
            remaining_credits: vector.balance,
            proved_at: BlockTime::new(
                vector.metadata.height,
                vector.metadata.core_chain_locked_height,
                vector.metadata.time_ms,
            ),
        }
    );
}
