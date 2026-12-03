//! Proof-verified lookup of a single-owner masternode's registered payout policy
//! (`getMasternodePayoutPolicy`).
//!
//! Each enrolled owner identity stores an ordered list of Core payout scripts and basis-point
//! shares under its canonical owner ID (`pro_tx_hash.to_byte_array()`). Fetching
//! [`MasternodePayoutPolicy`] proves either the current enrolled policy (`Some(policy)`) or
//! verified non-enrollment (`None`) at a single Drive root.

use crate::platform::{Fetch, Identifier, Query, QuerySettings};
use crate::Error;
use dapi_grpc::platform::v0::get_masternode_payout_policy_request::{
    GetMasternodePayoutPolicyRequestV0, Version as RequestVersion,
};
use dapi_grpc::platform::v0::GetMasternodePayoutPolicyRequest;
use dpp::dashcore::ProTxHash;
pub use dpp::withdrawal::payout_policy::{
    PayoutError, PayoutPolicy, PayoutPolicyEntry, PayoutWithdrawal,
};
pub use drive_proof_verifier::types::masternode_payout_policy::MasternodePayoutPolicy;

/// Query for a masternode owner identity's registered payout policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasternodePayoutPolicyQuery {
    /// Canonical owner identity ID (`pro_tx_hash.to_byte_array()`).
    pub owner_id: Identifier,
}

impl MasternodePayoutPolicyQuery {
    /// Query by canonical owner identity ID.
    pub fn new(owner_id: Identifier) -> Self {
        Self { owner_id }
    }

    /// Query by a masternode's [`ProTxHash`], using its canonical byte array as the owner ID.
    pub fn for_pro_tx_hash(pro_tx_hash: ProTxHash) -> Self {
        Self {
            owner_id: Identifier::new(pro_tx_hash.to_byte_array()),
        }
    }
}

impl From<Identifier> for MasternodePayoutPolicyQuery {
    fn from(owner_id: Identifier) -> Self {
        Self::new(owner_id)
    }
}

impl From<ProTxHash> for MasternodePayoutPolicyQuery {
    fn from(pro_tx_hash: ProTxHash) -> Self {
        Self::for_pro_tx_hash(pro_tx_hash)
    }
}

impl Query<GetMasternodePayoutPolicyRequest> for MasternodePayoutPolicyQuery {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetMasternodePayoutPolicyRequest, Error> {
        if !settings.prove {
            return Err(Error::Config(
                "unproved queries are not supported for this query; enable proofs".to_string(),
            ));
        }
        Ok(GetMasternodePayoutPolicyRequest {
            version: Some(RequestVersion::V0(GetMasternodePayoutPolicyRequestV0 {
                owner_id: self.owner_id.to_vec(),
                prove: settings.prove,
            })),
        })
    }
}

impl Query<GetMasternodePayoutPolicyRequest> for Identifier {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetMasternodePayoutPolicyRequest, Error> {
        MasternodePayoutPolicyQuery::new(*self).query(settings)
    }
}

impl Query<GetMasternodePayoutPolicyRequest> for ProTxHash {
    fn query(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<GetMasternodePayoutPolicyRequest, Error> {
        MasternodePayoutPolicyQuery::for_pro_tx_hash(*self).query(settings)
    }
}

impl Fetch for MasternodePayoutPolicy {
    type Query = GetMasternodePayoutPolicyRequest;
    type Request = GetMasternodePayoutPolicyRequest;
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::sdk::AddressList;
    use crate::{Sdk, SdkBuilder};
    use dash_context_provider::MockContextProvider;
    use dpp::dashcore::{PubkeyHash, ScriptBuf, ScriptHash};
    use dpp::version::PlatformVersion;

    fn mock_sdk() -> Sdk {
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk")
    }

    fn sample_policy() -> PayoutPolicy {
        PayoutPolicy::new(vec![
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x11; 20])),
                share_bps: 6_000,
            },
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0x11; 20])),
                share_bps: 4_000,
            },
        ])
        .expect("valid payout policy")
    }

    #[test]
    fn should_encode_owner_id_consistently_across_query_forms() {
        let sdk = mock_sdk();
        let settings = sdk.query_settings();
        let raw_owner: [u8; 32] = std::array::from_fn(|i| i as u8);
        let owner_id = Identifier::new(raw_owner);
        let pro_tx_hash = ProTxHash::from_byte_array(raw_owner);

        let from_query: GetMasternodePayoutPolicyRequest =
            MasternodePayoutPolicyQuery::new(owner_id)
                .query(&settings)
                .expect("request from query");
        let from_id: GetMasternodePayoutPolicyRequest =
            owner_id.query(&settings).expect("request from identifier");
        let from_pro_tx: GetMasternodePayoutPolicyRequest = pro_tx_hash
            .query(&settings)
            .expect("request from pro_tx_hash");

        assert_eq!(from_query, from_id);
        assert_eq!(from_query, from_pro_tx);

        let Some(RequestVersion::V0(v0)) = from_query.version else {
            panic!("expected V0 request");
        };
        assert_eq!(v0.owner_id, raw_owner.to_vec());
        assert!(v0.prove);
    }

    #[test]
    fn should_reject_unproved_payout_policy_query() {
        let sdk = mock_sdk();
        let mut settings = sdk.query_settings();
        settings.prove = false;

        let error = MasternodePayoutPolicyQuery::new(Identifier::new([0x22; 32]))
            .query(&settings)
            .expect_err("unproved queries must be refused");
        assert!(matches!(error, Error::Config(_)), "{error:?}");
    }

    #[test]
    fn should_require_protocol_version_16() {
        let sdk = mock_sdk();
        let settings = sdk.query_settings();
        let requirement = MasternodePayoutPolicyQuery::new(Identifier::new([0x33; 32]))
            .protocol_requirement(&settings)
            .expect("protocol requirement")
            .expect("version gate");
        assert_eq!(requirement.protocol_version, 16);
    }

    #[tokio::test]
    async fn should_fetch_enrolled_policy_and_verified_non_enrollment_via_mock() {
        let mut sdk = mock_sdk();
        let enrolled_owner = Identifier::new(std::array::from_fn(|i| i as u8));
        let unenrolled_owner = Identifier::new([0xee; 32]);
        let policy = sample_policy();

        sdk.mock()
            .expect_fetch(
                enrolled_owner,
                Some(MasternodePayoutPolicy(Some(policy.clone()))),
            )
            .await
            .expect("register enrolled policy")
            .expect_fetch(unenrolled_owner, Some(MasternodePayoutPolicy(None)))
            .await
            .expect("register non-enrollment");

        let fetched_enrolled = MasternodePayoutPolicy::fetch(&sdk, enrolled_owner)
            .await
            .expect("fetch enrolled policy");
        assert_eq!(fetched_enrolled, Some(MasternodePayoutPolicy(Some(policy))));

        let fetched_unenrolled = MasternodePayoutPolicy::fetch(&sdk, unenrolled_owner)
            .await
            .expect("fetch non-enrollment");
        assert_eq!(fetched_unenrolled, Some(MasternodePayoutPolicy(None)));
    }

    #[tokio::test]
    async fn should_refuse_payout_policy_fetch_when_pinned_below_protocol_version_16() {
        let sdk = SdkBuilder::new(AddressList::new())
            .with_version(PlatformVersion::get(15).expect("PV15"))
            .with_context_provider(MockContextProvider::new())
            .build()
            .expect("network sdk at PV15");

        let error = MasternodePayoutPolicy::fetch(&sdk, Identifier::new([0x44; 32]))
            .await
            .expect_err("PV15 cannot serve getMasternodePayoutPolicy");
        assert!(
            matches!(error, Error::ProtocolVersionNotActive { required: 16, .. }),
            "{error:?}"
        );
    }
}
