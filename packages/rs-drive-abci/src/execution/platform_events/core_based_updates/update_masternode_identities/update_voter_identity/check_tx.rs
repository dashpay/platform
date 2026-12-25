use super::tests::{move_voting_address, register_masternode, voter_key_is_disabled, PRO_TX_HASH};
use crate::abci::check_tx;
use crate::execution::validation::state_transition::tests::{
    create_dpns_identity_name_contest, serialized_dpns_name_vote,
};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::test::helpers::setup::TestPlatformBuilder;
use dpp::identifier::MasternodeIdentifiers;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::split_form::{slot_message, split_signed_part, RawStateTransition};
use dpp::state_transition::StateTransition;
use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use tenderdash_abci::proto::abci::RequestCheckTx;

#[tokio::test]
async fn should_evict_a_vote_when_the_masternode_list_disables_its_key_without_a_revision_change() {
    let version = &TEST_PLATFORM_V8;
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let mut state = platform.state.load().as_ref().clone();
    state.set_current_protocol_version_in_consensus(version.protocol_version);
    platform.state.store(state.into());
    let state = platform.state.load();
    let (contender, _, contract) =
        create_dpns_identity_name_contest(&mut platform, &state, 7, "quantum", version).await;
    let (key, secret) =
        IdentityPublicKey::random_voting_key_with_rng(0, &mut StdRng::seed_from_u64(61), version)
            .unwrap();
    let mut signer = SimpleSigner::default();
    signer.add_identity_public_key(key.clone(), secret);
    let address = key.public_key_hash().unwrap();
    register_masternode(&platform, address, version);
    let voter = Identifier::create_voter_identifier(&PRO_TX_HASH, &address);
    let revision = || {
        platform
            .drive
            .fetch_identity_revision(voter.to_buffer(), true, None, version)
            .unwrap()
            .unwrap()
    };
    let before = revision();
    let mut vote = StateTransition::deserialize_from_bytes_untrusted(
        &serialized_dpns_name_vote(
            &contract,
            ResourceVoteChoice::TowardsIdentity(contender.id()),
            "quantum",
            &signer,
            PRO_TX_HASH.into(),
            &key,
            1,
            version,
        )
        .await,
    )
    .unwrap();
    vote.set_signature(
        signer
            .sign(
                &key,
                &slot_message(&split_signed_part(&vote, version).unwrap(), 0).unwrap(),
            )
            .await
            .unwrap(),
    );
    let raw = RawStateTransition::split(&vote, None, version).unwrap();
    let check = |r#type| {
        check_tx(
            &platform.platform,
            &platform.core_rpc,
            RequestCheckTx {
                tx: raw.transaction.clone(),
                witness: raw.witness.clone().unwrap(),
                r#type,
            },
        )
        .unwrap()
    };
    assert_eq!(check(0).code, 0);
    assert_eq!(check(1).code, 0);
    move_voting_address(&platform, [0x68; 20], version);
    assert!(voter_key_is_disabled(&platform, address, version));
    assert_eq!(revision(), before);
    let refused = check(1);
    assert_eq!(refused.code, 20006);
    assert_eq!(refused.gas_wanted, 0);
}
