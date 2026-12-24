use crate::abci::app::PlatformApplication;
use crate::abci::block_seed::set_last_block_seed_required_of_info;
use crate::abci::AbciError;
use crate::error::Error;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::Network;
use dpp::version::DESIRED_PLATFORM_VERSION;
use tenderdash_abci::proto::abci as proto;

pub fn info<A, C>(app: &A, request: proto::RequestInfo) -> Result<proto::ResponseInfo, Error>
where
    A: PlatformApplication<C>,
    C: CoreRPCLike,
{
    if !tenderdash_abci::check_version(&request.abci_version) {
        return Err(AbciError::AbciVersionMismatch {
            tenderdash: request.abci_version,
            drive: tenderdash_abci::proto::ABCI_VERSION.to_string(),
        }
        .into());
    }

    let platform_state = app.platform().state.load();

    let last_block_height = platform_state.last_committed_block_height() as i64;

    // Verify that Platform State corresponds to Drive committed state
    let platform_state_app_hash = platform_state
        .last_committed_block_app_hash()
        .unwrap_or_default();

    let grove_version = &platform_state
        .current_platform_version()?
        .drive
        .grove_version;

    let drive_storage_root_hash = app
        .platform()
        .drive
        .grove
        .root_hash(None, grove_version)
        .unwrap()?;

    // We had a sequence of errors on the mainnet started since block 32326.
    // We got RocksDB's "transaction is busy" error because of a bug (https://github.com/dashpay/platform/pull/2309).
    // Due to another bug in Tenderdash (https://github.com/dashpay/tenderdash/pull/966),
    // validators just proceeded to the next block partially committing the state and updating the cache.
    // Full nodes are stuck and proceeded after re-sync.
    // For the mainnet chain, we enable these fixes at the block when we consider the state is consistent.
    let config = &app.platform().config;

    #[allow(clippy::collapsible_if)]
    if !(config.network == Network::Mainnet
        && config.abci.chain_id == "evo1"
        && last_block_height < 33000)
    {
        // App hash in memory must be equal to app hash on disk
        if drive_storage_root_hash != platform_state_app_hash {
            // We panic because we can't recover from this situation.
            // Better to restart the Drive, so we might self-heal the node
            // reloading state form the disk
            panic!(
                "drive and platform state app hash mismatch (info): drive_storage_root_hash: {:?}, platform_state_app_hash: {:?}",
                drive_storage_root_hash, platform_state_app_hash
            );
        }
    }

    let desired_protocol_version = DESIRED_PLATFORM_VERSION.protocol_version;

    let mut response = proto::ResponseInfo {
        data: "".to_string(),
        app_version: desired_protocol_version as u64,
        last_block_height,
        version: env!("CARGO_PKG_VERSION").to_string(),
        last_block_app_hash: platform_state_app_hash.to_vec(),
    };
    // Before the first block there is no state to read
    let last_block_seed_required = platform_state.last_committed_block_info().is_some()
        && app
            .platform()
            .has_pending_random_requests(None, platform_state.current_platform_version()?)?;
    set_last_block_seed_required_of_info(&mut response, last_block_seed_required);

    tracing::debug!(
        desired_protocol_version,
        software_version = env!("CARGO_PKG_VERSION"),
        block_version = request.block_version,
        p2p_version = request.p2p_version,
        app_hash = hex::encode(platform_state_app_hash),
        last_block_height,
        last_block_seed_required,
        "Handshake with consensus engine",
    );

    if tracing::enabled!(tracing::Level::TRACE) {
        tracing::trace!(
            platform_state_fingerprint = hex::encode(platform_state.fingerprint()?),
            "platform runtime state",
        );
    }

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abci::app::FullAbciApplication;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;

    #[test]
    fn info_abci_version_mismatch_returns_error() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();

        let app = FullAbciApplication::new(&platform.platform);

        // Use a valid semver but with a much higher minor version to guarantee mismatch.
        // The check_version function panics on non-semver strings, so we must
        // provide a valid semver that does not satisfy the compatibility requirement.
        let request = proto::RequestInfo {
            version: "test".to_string(),
            block_version: 0,
            p2p_version: 0,
            abci_version: "999.999.999".to_string(),
        };

        let result = info::<_, MockCoreRPCLike>(&app, request);

        assert!(result.is_err());
        let err = result.unwrap_err();
        let err_string = err.to_string();
        assert!(
            err_string.contains("ABCI version mismatch"),
            "Expected ABCI version mismatch error, got: {}",
            err_string
        );
    }

    #[test]
    fn info_successful_handshake_returns_response() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();

        let app = FullAbciApplication::new(&platform.platform);

        let request = proto::RequestInfo {
            version: "test".to_string(),
            block_version: 0,
            p2p_version: 0,
            abci_version: tenderdash_abci::proto::ABCI_VERSION.to_string(),
        };

        let response = info::<_, MockCoreRPCLike>(&app, request).expect("info should succeed");

        assert_eq!(response.last_block_height, 0);
        assert_eq!(response.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            response.app_version,
            DESIRED_PLATFORM_VERSION.protocol_version as u64
        );
    }
}
