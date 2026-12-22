use drive_abci::abci::app::ConsensusAbciApplication;
use drive_abci::platform_types::platform::Platform;
use drive_abci::rpc::core::CoreRPCLike;
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestInitChain, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote, ResponseFinalizeBlock,
    ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension,
};
use platform_consensus_node::{AppInfo, Application};
use prost::Message;
use tenderdash_abci::proto::abci::{RequestInfo, ResponseException};
use tenderdash_abci::proto::ABCI_VERSION;
use tenderdash_abci::Application as _;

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
