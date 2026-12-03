use crate::error::{execution::ExecutionError, Error};
use crate::query::tests::setup_platform;
use dapi_grpc::platform::v0::get_masternode_payout_policy_request::{
    GetMasternodePayoutPolicyRequestV0, Version as RequestVersion,
};
use dapi_grpc::platform::v0::get_masternode_payout_policy_response::{
    get_masternode_payout_policy_response_v0::Result as ResponseResult, Version as ResponseVersion,
};
use dapi_grpc::platform::v0::GetMasternodePayoutPolicyRequest;
use dpp::dashcore::{Network, ScriptBuf, ScriptHash};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::{PayoutPolicy, PayoutPolicyEntry};
use drive::drive::Drive;

#[test]
fn should_report_the_payout_policy_query_as_inactive_at_protocol_version_15() {
    let (platform, state, _) = setup_platform(None, Network::Testnet, None);
    let request = GetMasternodePayoutPolicyRequest {
        version: Some(RequestVersion::V0(GetMasternodePayoutPolicyRequestV0 {
            owner_id: vec![9; 32],
            prove: true,
        })),
    };
    assert!(matches!(
        platform.query_masternode_payout_policy(request, &state, PlatformVersion::get(15).unwrap()),
        Err(Error::Execution(ExecutionError::VersionNotActive { .. }))
    ));
}

#[test]
fn should_return_authenticated_masternode_payout_policy_or_non_enrollment() {
    let (platform, state, version) = setup_platform(None, Network::Testnet, None);
    let owner = Identifier::new([9; 32]);
    let request = |prove| GetMasternodePayoutPolicyRequest {
        version: Some(RequestVersion::V0(GetMasternodePayoutPolicyRequestV0 {
            owner_id: owner.to_vec(),
            prove,
        })),
    };
    let query = |prove| {
        let response = platform
            .query_masternode_payout_policy(request(prove), &state, version)
            .unwrap()
            .into_data()
            .unwrap();
        let ResponseVersion::V0(v0) = response.version.unwrap();
        v0.result.unwrap()
    };
    let verify = |expected| {
        let ResponseResult::Proof(proof) = query(true) else {
            panic!("expected authenticated payout policy");
        };
        let (root, verified) =
            Drive::verify_masternode_payout_policy(&owner, &proof.grovedb_proof, version).unwrap();
        assert_eq!(
            root,
            platform
                .drive
                .grove
                .root_hash(None, &version.drive.grove_version)
                .unwrap()
                .unwrap()
        );
        assert_eq!(verified, expected);
        let truncated = &proof.grovedb_proof[..proof.grovedb_proof.len() / 2];
        assert!(Drive::verify_masternode_payout_policy(&owner, truncated, version).is_err());
    };
    verify(None);
    let ResponseResult::Enrollment(enrollment) = query(false) else {
        panic!("expected enrollment");
    };
    assert!(enrollment.entries.is_empty());

    let script = ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([4; 20]));
    let policy = PayoutPolicy::new(vec![PayoutPolicyEntry {
        script: script.clone(),
        share_bps: 10_000,
    }])
    .unwrap();
    let transaction = platform.drive.grove.start_transaction();
    platform
        .drive
        .store_masternode_payout_policy(&owner, &policy, &transaction, version)
        .unwrap();
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();
    let ResponseResult::Enrollment(enrollment) = query(false) else {
        panic!("expected enrollment");
    };
    assert_eq!(enrollment.entries.len(), 1);
    assert_eq!(enrollment.entries[0].share_bps, 10_000);
    assert_eq!(enrollment.entries[0].script, script.to_bytes());
    verify(Some(policy));
}
