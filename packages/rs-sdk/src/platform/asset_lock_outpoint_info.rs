//! The proved state of one asset lock outpoint.
//!
//! Platform records an asset lock outpoint once a state transition has spent from it. This
//! reads that record with `getPathElements`, so it works with every node that serves that
//! query, and decodes it into [`StoredAssetLockInfo`](dpp::asset_lock::StoredAssetLockInfo):
//!
//! ```ignore
//! let info = StoredAssetLockInfo::fetch(&sdk, AssetLockOutpointInfoQuery { outpoint }).await?;
//! ```
//!
//! The answer is always `Some`. `NotPresent` means the proof shows that Platform has no
//! record of the outpoint at the block the proof is for; it says nothing about whether the
//! transaction exists on Core.

use crate::platform::{Query, QuerySettings};
use crate::Error;
use dapi_grpc::platform::v0::GetPathElementsRequest;
use dpp::dashcore::OutPoint;
use drive_proof_verifier::asset_lock_outpoint_keys_in_path;

/// Query for the state of one asset lock outpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetLockOutpointInfoQuery {
    /// The Core outpoint to read.
    pub outpoint: OutPoint,
}

impl From<OutPoint> for AssetLockOutpointInfoQuery {
    fn from(outpoint: OutPoint) -> Self {
        Self { outpoint }
    }
}

impl Query<GetPathElementsRequest> for AssetLockOutpointInfoQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetPathElementsRequest, Error> {
        asset_lock_outpoint_keys_in_path(&self.outpoint).query(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_path_elements_request;
    use dpp::dashcore::Txid;
    use dpp::version::PlatformVersion;
    use rs_dapi_client::RequestSettings;

    fn settings(request_settings: &RequestSettings, prove: bool) -> QuerySettings<'_> {
        QuerySettings {
            request_settings,
            protocol_version: PlatformVersion::latest(),
            verified_protocol_version: 0,
            prove,
        }
    }

    #[test]
    fn should_key_the_outpoint_by_internal_txid_and_little_endian_index() {
        let request_settings = RequestSettings::default();
        let txid_bytes = std::array::from_fn(|i| i as u8);
        let query = AssetLockOutpointInfoQuery::from(OutPoint::new(
            Txid::from_byte_array(txid_bytes),
            0x01020304,
        ));

        let request = query
            .query(&settings(&request_settings, true))
            .expect("should build a proved request");

        let Some(get_path_elements_request::Version::V0(v0)) = request.version else {
            panic!("expected a V0 request");
        };
        // RootTree::SpentAssetLockTransactions
        assert_eq!(v0.path, vec![vec![72]]);
        assert_eq!(v0.keys.len(), 1);
        assert_eq!(&v0.keys[0][..32], &txid_bytes);
        assert_eq!(&v0.keys[0][32..], &[4, 3, 2, 1]);
        assert!(v0.prove);
    }

    #[test]
    fn should_refuse_to_read_an_outpoint_without_a_proof() {
        let request_settings = RequestSettings::default();
        let query = AssetLockOutpointInfoQuery::from(OutPoint::null());

        assert!(matches!(
            query.query(&settings(&request_settings, false)),
            Err(Error::Config(_))
        ));
    }
}
