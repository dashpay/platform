use std::sync::Arc;

use dashcore_rpc::dashcore::QuorumHash;
use dashcore_rpc::dashcore_rpc_json::QuorumType;
use drive_abci::abci::app::{CheckTxAbciApplication, ConsensusAbciApplication};
use drive_abci::platform_types::platform::Platform;
use drive_abci::rpc::core::CoreRPCLike;
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestInitChain, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseCheckTx, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension,
};
use platform_consensus::KnownQuorum;
use platform_consensus_node::{AppInfo, Application, Checker, QuorumSource};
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
    fn check(&self, transaction: &[u8], is_again: bool) -> Result<ResponseCheckTx, String> {
        let check_type = if is_again {
            CheckTxType::Recheck
        } else {
            CheckTxType::New
        };
        let request = Request::new(RequestCheckTx {
            tx: transaction.to_vec(),
            r#type: check_type.into(),
            ..RequestCheckTx::default()
        });
        let response = Handle::current()
            .block_on(self.0.check_tx(request))
            .map_err(|status| status.message().to_string())?;
        convert(&response.into_inner())
    }
}

/// The quorums that Dash Core knows.
pub struct CoreQuorums<C>(pub Arc<C>);

impl<C: CoreRPCLike + Send + Sync> QuorumSource for CoreQuorums<C> {
    fn quorum(
        &self,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Option<KnownQuorum>, String> {
        let hash = QuorumHash::from_byte_array(*quorum_hash);
        let info = self
            .0
            .get_quorum_info(QuorumType::from(u32::from(quorum_type)), &hash, None)
            .map_err(|error| error.to_string())?;
        let members = info.members.into_iter().filter(|member| member.valid);
        Ok(Some(KnownQuorum {
            quorum_type,
            quorum_hash: *quorum_hash,
            threshold_public_key: info.quorum_public_key,
            members: members
                .map(|member| {
                    let key = member.pub_key_share.filter(|key| !key.is_empty());
                    (member.pro_tx_hash.to_byte_array(), key)
                })
                .collect(),
        }))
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

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        call(&request, |request| self.0.finalize_block(request))
    }
}
