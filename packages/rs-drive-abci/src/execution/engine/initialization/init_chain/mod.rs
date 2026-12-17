mod initial_platform_version;
mod v0;

use self::initial_platform_version::initial_platform_version;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::Network;
use drive::grovedb::Transaction;
use tenderdash_abci::proto::abci::{RequestInitChain, ResponseInitChain};

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Initialize the chain
    pub fn init_chain(
        &self,
        request: RequestInitChain,
        transaction: &Transaction,
    ) -> Result<ResponseInitChain, Error> {
        self.init_chain_for_network(request, transaction, self.config.network)
    }

    pub(crate) fn init_chain_for_network(
        &self,
        request: RequestInitChain,
        transaction: &Transaction,
        genesis_network: Network,
    ) -> Result<ResponseInitChain, Error> {
        let platform_version = initial_platform_version(genesis_network, &request.app_state_bytes)?;

        match platform_version.drive_abci.methods.engine.init_chain {
            0 => self.init_chain_v0(request, transaction, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "init_chain".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
