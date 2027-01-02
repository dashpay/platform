//! This module implements Drive ABCI server.
//!

use crate::abci::app::CheckTxAbciApplication;
use crate::abci::app::ConsensusAbciApplication;
use crate::abci::config::AbciConfig;
use crate::config::PlatformConfig;
use crate::platform_types::platform::Platform;
use crate::query::QueryService;
use crate::rpc::core::DefaultCoreRPC;
use std::sync::Arc;
use tenderdash_abci::{RequestDispatcher, ServerBuilder};
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;

fn consensus_server_builder<A: RequestDispatcher>(app: A, config: &AbciConfig) -> ServerBuilder<A> {
    ServerBuilder::new(app, &config.consensus_bind_address)
        .with_max_message_size(config.consensus_max_message_size)
}

/// Starts the gRPC server for Query and CheckTx on the runtime. It ends when `cancel` is cancelled.
pub fn start_grpc(
    runtime: &Handle,
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: &PlatformConfig,
    cancel: CancellationToken,
) {
    let query_service = Arc::new(QueryService::new(Arc::clone(&platform)));

    let drive_internal = Arc::clone(&query_service);

    let check_tx_core_rpc = DefaultCoreRPC::open(
        &config.core.check_tx_rpc.url(),
        config.core.check_tx_rpc.username.clone(),
        config.core.check_tx_rpc.password.clone(),
    )
    .expect("failed to open check tx core rpc");

    let check_tx_service =
        CheckTxAbciApplication::new(Arc::clone(&platform), Arc::new(check_tx_core_rpc));

    let grpc_server = dapi_grpc::tonic::transport::Server::builder()
        .add_service(
            dapi_grpc::drive::v0::drive_internal_server::DriveInternalServer::from_arc(
                drive_internal,
            ),
        )
        .add_service(
            dapi_grpc::platform::v0::platform_server::PlatformServer::from_arc(query_service),
        )
        .add_service(
            tenderdash_abci::proto::abci::abci_application_server::AbciApplicationServer::new(
                check_tx_service,
            ),
        );

    let grpc_bind_address = config.grpc_bind_address.clone();

    runtime.spawn(async move {
        tracing::info!("gRPC server is listening on {}", &grpc_bind_address);

        grpc_server
            .serve_with_shutdown(
                grpc_bind_address.parse().expect("invalid grpc address"),
                cancel.cancelled(),
            )
            .await
            .expect("gRPC server failed");

        tracing::info!("gRPC server is stopped");
    });
}

/// Starts gRPC and ABCI servers to serve Query, CheckTx and Consensus applications
///
/// Should only return when server is stopped
pub fn start(
    runtime: &Runtime,
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: PlatformConfig,
    cancel: CancellationToken,
) {
    start_grpc(
        runtime.handle(),
        Arc::clone(&platform),
        &config,
        cancel.clone(),
    );

    // Start blocking ABCI socket-server that process consensus requests sequentially

    let app = ConsensusAbciApplication::new(platform.as_ref());

    let server = consensus_server_builder(app, &config.abci)
        .with_cancel_token(cancel.clone())
        .with_runtime(runtime.handle().clone())
        .build()
        .expect("failed to build ABCI server");

    while !cancel.is_cancelled() {
        tracing::info!(
            "ABCI app is waiting for new connection on {}",
            config.abci.consensus_bind_address
        );
        match server.next_client() {
            Err(e) => tracing::error!("ABCI connection terminated: {:?}", e),
            Ok(_) => tracing::info!("ABCI connection closed"),
        }
    }
}

#[cfg(all(test, unix))]
mod socket_tests;
