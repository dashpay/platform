//! Split transactions and their Tenderdash requests shared by strategy and log replay tests.
use dpp::dashcore::{Network, PrivateKey};
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
use dpp::native_bls::NativeBlsModule;
use dpp::prelude::AssetLockProof;
use dpp::state_transition::identity_create_transition::{
    methods::IdentityCreateTransitionMethodsV0, IdentityCreateTransition,
};
use dpp::state_transition::identity_topup_transition::{
    methods::IdentityTopUpTransitionMethodsV0, IdentityTopUpTransition,
};
use dpp::state_transition::split_form::{sign::SplitSigning, RawStateTransition};
use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
use dpp::version::{mocks::v8_test::TEST_PLATFORM_V8, PlatformVersion};
use prost::Message;
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;
use tenderdash_abci::merkle::merkle_hash;
use tenderdash_abci::proto::abci::{CommitInfo, RequestFinalizeBlock, RequestProcessProposal};
use tenderdash_abci::proto::google::protobuf::Timestamp;
use tenderdash_abci::proto::types::{
    Block, BlockId, BlockSeed, Data, EvidenceList, Header, PartSetHeader, WitnessData,
};
use tenderdash_abci::proto::version::Consensus;
use tenderdash_abci::proto::FromMillis;

pub const VERSION: &PlatformVersion = &TEST_PLATFORM_V8;

pub fn asset_lock(seed: u8) -> (AssetLockProof, [u8; 32]) {
    let secret = [seed; 32];
    let key = PrivateKey::from_byte_array(&secret, Network::Testnet).unwrap();
    (
        instant_asset_lock_proof_fixture(Some(key), Some(500_000_000)),
        secret,
    )
}

pub async fn create(seed: u8) -> (Identity, SimpleSigner, RawStateTransition) {
    create_for_version(seed, VERSION).await
}

pub async fn create_for_version(
    seed: u8,
    platform_version: &PlatformVersion,
) -> (Identity, SimpleSigner, RawStateTransition) {
    let (proof, secret) = asset_lock(seed);
    let mut rng = StdRng::seed_from_u64(seed.into());
    let mut signer = SimpleSigner::default();
    let mut public_keys = BTreeMap::new();
    use KeyType::{ML_DSA_65, ML_DSA_65_ECDSA_P384};
    for (id, purpose, level, key_type) in [
        (
            0,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            ML_DSA_65_ECDSA_P384,
        ),
        (
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            ML_DSA_65,
        ),
        (2, Purpose::TRANSFER, SecurityLevel::CRITICAL, ML_DSA_65),
    ] {
        let (key, private) = IdentityPublicKey::random_key_with_private_key_bytes(
            id,
            &mut rng,
            purpose,
            level,
            key_type,
            None,
            platform_version,
        )
        .unwrap();
        signer.add_identity_public_key(key.clone(), private);
        public_keys.insert(id, key);
    }
    let identity: Identity = IdentityV0 {
        id: proof.create_identifier().unwrap(),
        public_keys,
        balance: 0,
        revision: 0,
    }
    .into();
    let create = IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
        &identity,
        proof,
        &secret,
        &signer,
        &NativeBlsModule,
        0,
        platform_version,
    )
    .await
    .unwrap();
    let mut signing = SplitSigning::new(create, platform_version).unwrap();
    signing.sign_asset_lock(&secret).unwrap();
    for i in 0..3 {
        signing
            .sign_proof_of_possession_external(i, &signer)
            .await
            .unwrap();
    }
    (
        identity,
        signer,
        signing.into_raw(platform_version).unwrap(),
    )
}

pub fn top_up(identity: &Identity, seed: u8) -> RawStateTransition {
    let (proof, secret) = asset_lock(seed);
    let mut st = IdentityTopUpTransition::try_from_identity_with_private_key(
        identity, proof, &secret, 0, VERSION, None,
    )
    .unwrap();
    st.sign_asset_lock_split(&secret, VERSION).unwrap();
    RawStateTransition::split(&st, None, VERSION).unwrap()
}

pub fn proposal(
    height: i64,
    time_ms: u64,
    pairs: Vec<RawStateTransition>,
) -> RequestProcessProposal {
    proposal_for_version(height, time_ms, pairs, VERSION)
}

pub fn proposal_for_version(
    height: i64,
    time_ms: u64,
    pairs: Vec<RawStateTransition>,
    platform_version: &PlatformVersion,
) -> RequestProcessProposal {
    let (txs, witnesses) = pairs
        .into_iter()
        .map(|pair| (pair.transaction, pair.witness.unwrap_or_default()))
        .unzip();
    let sidecar = WitnessData { witnesses };
    assert!(sidecar.witnesses.iter().any(|w| !w.is_empty()));
    let encoded = sidecar.encode_to_vec();
    let parts = encoded.chunks(65_536).collect::<Vec<_>>();
    RequestProcessProposal {
        txs,
        witnesses: sidecar.witnesses,
        witness_part_set_header: Some(PartSetHeader {
            total: parts.len().try_into().unwrap(),
            hash: merkle_hash(&parts).to_vec(),
        }),
        height,
        time: Some(Timestamp::from_millis(time_ms).unwrap()),
        hash: vec![height as u8; 32],
        core_chain_locked_height: 1,
        proposer_pro_tx_hash: vec![0; 32],
        quorum_hash: vec![0; 32],
        proposed_app_version: platform_version.protocol_version.into(),
        version: Some(Consensus {
            block: 0,
            app: platform_version.protocol_version.into(),
        }),
        ..Default::default()
    }
}

pub fn finalize(
    chain_id: &str,
    r: &RequestProcessProposal,
    app_hash: Vec<u8>,
) -> RequestFinalizeBlock {
    RequestFinalizeBlock {
        height: r.height,
        round: r.round,
        hash: r.hash.clone(),
        commit: Some(CommitInfo {
            round: r.round,
            quorum_hash: r.quorum_hash.clone(),
            block_signature: vec![0; 96],
            ..Default::default()
        }),
        block: Some(Block {
            witness_part_set_header: r.witness_part_set_header.clone(),
            last_block_seed: (!r.last_block_seed.is_empty()).then(|| BlockSeed {
                height: r.height - 1,
                signature: r.last_block_seed.clone(),
            }),
            header: Some(Header {
                version: r.version,
                height: r.height,
                time: r.time,
                chain_id: chain_id.into(),
                last_commit_hash: vec![0; 32],
                data_hash: vec![0; 32],
                validators_hash: vec![0; 32],
                next_validators_hash: vec![0; 32],
                consensus_hash: vec![0; 32],
                next_consensus_hash: vec![0; 32],
                results_hash: vec![0; 32],
                app_hash,
                proposed_app_version: r.proposed_app_version,
                proposer_pro_tx_hash: r.proposer_pro_tx_hash.clone(),
                core_chain_locked_height: r.core_chain_locked_height,
                ..Default::default()
            }),
            data: Some(Data { txs: r.txs.clone() }),
            evidence: Some(EvidenceList::default()),
            ..Default::default()
        }),
        block_id: Some(BlockId {
            hash: r.hash.clone(),
            part_set_header: Some(PartSetHeader {
                total: 1,
                hash: vec![0; 32],
            }),
            state_id: vec![0; 32],
        }),
        ..Default::default()
    }
}
