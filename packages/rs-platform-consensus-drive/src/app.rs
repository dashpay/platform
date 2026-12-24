use std::sync::Arc;

use dpp::dashcore::{BlockHash, ChainLock};
use drive_abci::abci::app::{
    CheckTxAbciApplication, ConsensusAbciApplication, PlatformApplication,
};
use drive_abci::platform_types::platform::Platform;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::platform_types::validator_set::ValidatorSetExt;
use drive_abci::rpc::core::CoreRPCLike;
use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestInitChain, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseCheckTx, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, ValidatorSetUpdate,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus_node::{AppInfo, Application, ChainLocks, Checker};
use prost::Message;
use tenderdash_abci::proto::abci::abci_application_server::AbciApplication;
use tenderdash_abci::proto::abci::{CheckTxType, RequestCheckTx, RequestInfo, ResponseException};
use tenderdash_abci::proto::tonic::Request;
use tenderdash_abci::proto::ABCI_VERSION;
use tenderdash_abci::Application as _;
use tokio::runtime::Handle;

/// Drive as the consensus engine's application.
///
/// It is the same application that Tenderdash talks to over a socket. Both sides have types of
/// their own for the same messages, so a message is encoded and decoded once on its way.
pub struct DriveApplication<C: 'static>(ConsensusAbciApplication<'static, C>);

impl<C> DriveApplication<C> {
    /// The application of a platform, which stays open until the process ends.
    pub fn new(platform: &'static Platform<C>) -> Self {
        Self(ConsensusAbciApplication::new(platform))
    }
}

/// Drive's check of transactions, as Tenderdash calls it for its mempool. The calls come from
/// threads that may block, within a Tokio runtime.
pub struct DriveChecker<C: CoreRPCLike + Send + Sync + 'static>(CheckTxAbciApplication<C>);

impl<C: CoreRPCLike + Send + Sync + 'static> DriveChecker<C> {
    /// The check with a connection to Dash Core of its own.
    pub fn new(platform: Arc<Platform<C>>, core: Arc<C>) -> Self {
        Self(CheckTxAbciApplication::new(platform, core))
    }
}

impl<C: CoreRPCLike + Send + Sync + 'static> Checker for DriveChecker<C> {
    fn check(&self, offered: &Witnessed, is_again: bool) -> Result<ResponseCheckTx, String> {
        let check_type = if is_again {
            CheckTxType::Recheck
        } else {
            CheckTxType::New
        };
        let request = Request::new(RequestCheckTx {
            tx: offered.transaction.clone(),
            r#type: check_type.into(),
            witness: offered.witness.clone(),
        });
        let response = Handle::current()
            .block_on(self.0.check_tx(request))
            .map_err(|status| status.message().to_string())?;
        convert(&response.into_inner())
    }
}

fn convert<To: Message + Default>(message: &impl Message) -> Result<To, String> {
    To::decode(message.encode_to_vec().as_slice()).map_err(|error| error.to_string())
}

fn call<Request, Response, DriveRequest, DriveResponse>(
    request: &Request,
    handle: impl FnOnce(DriveRequest) -> Result<DriveResponse, ResponseException>,
) -> Result<Response, String>
where
    Request: Message,
    Response: Message + Default,
    DriveRequest: Message + Default,
    DriveResponse: Message,
{
    let response = handle(convert(request)?).map_err(|exception| exception.error)?;
    convert(&response)
}

/// Dash Core's chain locks.
pub(crate) struct CoreChainLocks<C>(pub(crate) C);

impl<C: CoreRPCLike + Send> ChainLocks for CoreChainLocks<C> {
    fn newest(&mut self) -> Option<CoreChainLock> {
        let lock = self.0.get_best_chain_lock().ok()?;
        Some(CoreChainLock {
            core_block_height: lock.block_height,
            core_block_hash: lock.block_hash.to_byte_array().to_vec(),
            signature: lock.signature.to_bytes().to_vec(),
        })
    }

    fn has(&mut self, lock: &CoreChainLock) -> bool {
        let Ok(lock) = chain_lock(lock.clone()) else {
            return false;
        };
        let height = lock.block_height;
        let has_block = |core: &C| {
            let newest = core.submit_chain_lock(&lock);
            newest.is_ok_and(|newest| newest >= height)
        };
        has_block(&self.0) && self.0.verify_chain_lock(&lock).unwrap_or(false)
    }
}

fn chain_lock(lock: CoreChainLock) -> Result<ChainLock, String> {
    let block_hash: [u8; 32] = lock
        .core_block_hash
        .try_into()
        .map_err(|_| "a chain lock for no block")?;
    let signature: [u8; 96] = lock
        .signature
        .try_into()
        .map_err(|_| "a chain lock without a signature")?;
    Ok(ChainLock {
        block_height: lock.core_block_height,
        block_hash: BlockHash::from_byte_array(block_hash),
        signature: signature.into(),
    })
}

impl<C: CoreRPCLike + Send + Sync> Application for DriveApplication<C> {
    fn info(&mut self) -> Result<AppInfo, String> {
        let request = RequestInfo {
            abci_version: ABCI_VERSION.to_string(),
            ..Default::default()
        };
        let info = self.0.info(request).map_err(|exception| exception.error)?;
        Ok(AppInfo {
            height: info.last_block_height,
            app_hash: info.last_block_app_hash,
            app_version: info.app_version,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        call(&request, |request| self.0.init_chain(request))
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        call(&request, |request| self.0.prepare_proposal(request))
    }

    fn complete_order(
        &mut self,
        request: RequestPrepareProposal,
        core_chain_lock: Option<CoreChainLock>,
    ) -> Result<ResponsePrepareProposal, String> {
        let core_chain_lock = core_chain_lock.map(chain_lock).transpose()?;
        call(&request, |request| {
            self.0.complete_order(request, core_chain_lock)
        })
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        call(&request, |request| self.0.process_proposal(request))
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        call(&request, |request| self.0.extend_vote(request))
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        call(&request, |request| self.0.verify_vote_extension(request))
    }

    fn validators(&mut self) -> Result<Option<ValidatorSetUpdate>, String> {
        let state = self.0.platform().state.load();
        let validators = state
            .current_validator_set()
            .map_err(|error| error.to_string())?;
        convert(&validators.to_update()).map(Some)
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        call(&request, |request| self.0.finalize_block(request))
    }
}
