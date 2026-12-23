//! Read-only check of the asset lock outpoint read against a live network.
use dash_sdk::platform::asset_lock_outpoint_info::AssetLockOutpointInfoQuery;
use dash_sdk::platform::Fetch;
use dash_sdk::SdkBuilder;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::dashcore::{Network, OutPoint, Txid};
use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
use std::num::NonZeroUsize;
use std::str::FromStr;

/// The asset lock transaction that funded the testnet identity
/// `DmZYmUJkjxtnVpF13Y5MEE7ydudKGH9oYBopuwZSAozV`.
const CONSUMED_TESTNET_TXID: &str =
    "5f5eecbe9b7dbe1b7527741a8d9fe00b9cfdf4c31e14d625d48656345f8c3c54";

#[tokio::test]
#[ignore = "requires live testnet and the trusted HTTPS quorum service"]
async fn should_read_asset_lock_outpoints_from_testnet() {
    let provider =
        TrustedHttpContextProvider::new(Network::Testnet, None, NonZeroUsize::new(100).unwrap())
            .expect("should create the quorum provider");
    let sdk = SdkBuilder::new_testnet()
        .with_context_provider(provider)
        .build()
        .expect("should build the SDK");
    let txid = Txid::from_str(CONSUMED_TESTNET_TXID).expect("should parse the txid");

    let consumed = StoredAssetLockInfo::fetch(
        &sdk,
        AssetLockOutpointInfoQuery::from(OutPoint::new(txid, 0)),
    )
    .await
    .expect("should fetch the consumed outpoint");
    assert_eq!(consumed, Some(StoredAssetLockInfo::FullyConsumed));

    // The transaction has no asset lock at this index.
    let absent = StoredAssetLockInfo::fetch(
        &sdk,
        AssetLockOutpointInfoQuery::from(OutPoint::new(txid, 7)),
    )
    .await
    .expect("should fetch the absent outpoint");
    assert_eq!(absent, Some(StoredAssetLockInfo::NotPresent));
}
