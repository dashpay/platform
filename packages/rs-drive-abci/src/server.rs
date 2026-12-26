//! This module implements Drive ABCI server.
//!

use crate::abci::app::CheckTxAbciApplication;
use crate::abci::app::ConsensusAbciApplication;
use crate::abci::config::AbciConfig;
use crate::config::PlatformConfig;
use crate::contract_compiler::CompilerProcess;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::query::QueryService;
use crate::rpc::core::DefaultCoreRPC;
use drive_contracts::background::BackgroundCompiler;
use drive_contracts::code::ContractRuntime;
use std::sync::Arc;
use std::thread;
use tenderdash_abci::{RequestDispatcher, ServerBuilder};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

fn consensus_server_builder<A: RequestDispatcher>(app: A, config: &AbciConfig) -> ServerBuilder<A> {
    ServerBuilder::new(app, &config.consensus_bind_address)
        .with_max_message_size(config.consensus_max_message_size)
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
    start_contract_runtime(Arc::clone(&platform), &config, cancel.clone());

    let query_service = Arc::new(QueryService::new(Arc::clone(&platform)));

    let drive_internal = Arc::clone(&query_service);

    let check_tx_core_rpc = DefaultCoreRPC::open(
        &config.core.check_tx_rpc.url(),
        config.core.check_tx_rpc.username,
        config.core.check_tx_rpc.password,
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

    let grpc_server_cancel = cancel.clone();

    runtime.spawn(async move {
        tracing::info!("gRPC server is listening on {}", &config.grpc_bind_address);

        grpc_server
            .serve_with_shutdown(
                config
                    .grpc_bind_address
                    .parse()
                    .expect("invalid grpc address"),
                grpc_server_cancel.cancelled(),
            )
            .await
            .expect("gRPC server failed");

        tracing::info!("gRPC server is stopped");
    });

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

/// Starts the engine of smart contracts, which keeps what it compiles beside the database, and
/// has everything that blocks will run compiled in the background.
///
/// A node whose engine does not start says so and goes on: only a block that runs a contract needs
/// it.
fn start_contract_runtime(
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: &PlatformConfig,
    cancel: CancellationToken,
) {
    let directory = config.db_path.join("compiled_contracts");
    let runtime = match ContractRuntime::keeping_artifacts_in(&directory) {
        Ok(runtime) => runtime.share(),
        Err(error) => {
            tracing::error!(%error, "contracts are only compiled when they are called");
            return;
        }
    };
    let spawned = std::env::current_exe().and_then(|binary| {
        let compiler = CompilerProcess {
            binary,
            directory,
            cancel,
        };
        let background = thread::Builder::new().name("contract-compiler".to_string());
        background.spawn(move || {
            let last_block = || {
                let state = platform.state.load();
                let time_ms = state.last_committed_block_time_ms()?;
                Some((time_ms, state.current_platform_version().ok()?))
            };
            BackgroundCompiler {
                runtime,
                drive: &platform.drive,
                last_block: &last_block,
                compile: &|wasm| compiler.compile(wasm),
                is_stopping: &|| compiler.cancel.is_cancelled(),
            }
            .run()
        })
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "contracts are only compiled when they are called");
    }
}

#[cfg(all(test, unix))]
mod socket_tests;
