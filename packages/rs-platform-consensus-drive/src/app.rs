use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use dpp::dashcore::{BlockHash, ChainLock};
use drive_abci::abci::app::{
    BlockExecutionApplication, CheckTxAbciApplication, ConsensusAbciApplication,
    PlatformApplication, TransactionalApplication,
};
use drive_abci::error::execution::ExecutionError;
use drive_abci::error::Error;
use drive_abci::execution::engine::order_rules::{
    BlockOrder, EarlierOrders, OrderChoice, OrderDraft, OrderSpace, RanOrder, WaitingTransaction,
};
use drive_abci::execution::engine::rules_change::{OrderingParams, RulesChange};
use drive_abci::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use drive_abci::platform_types::block_proposal::{NextTransaction, OrderedRun, OrderedRunEnd};
use drive_abci::platform_types::platform::Platform;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::CoreRPCLike;
use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::{
    Announcement, RequestExtendVote, RequestFinalizeBlock, RequestInitChain,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseCheckTx,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension, ValidatorSetUpdate,
};
use platform_consensus::proto::types::{ConsensusParams, CoreChainLock};
use platform_consensus::proto::version::Consensus;
use platform_consensus::Time;
use platform_consensus_node::{
    AppInfo, Application, Built, Candidate, Checker, Choice, Control, Earlier, OrderRules, Party,
    Picked, RunOrder, Space,
};
use prost::Message;
use prost_types::{Duration as ProtoDuration, Timestamp as ProtoTimestamp};
use tenderdash_abci::proto::abci as proto;
use tenderdash_abci::proto::abci::abci_application_server::AbciApplication;
use tenderdash_abci::proto::abci::{CheckTxType, RequestCheckTx, RequestInfo, ResponseException};
use tenderdash_abci::proto::google::protobuf::Timestamp;
use tenderdash_abci::proto::tonic::Request;
use tenderdash_abci::proto::ABCI_VERSION;
use tenderdash_abci::Application as _;
use tokio::runtime::Handle;
use tracing::warn;

/// Drive as the consensus engine's application.
///
/// It is the same application that Tenderdash talks to over a socket. Both sides have types of
/// their own for the same messages, so a message is encoded and decoded once on its way.
pub struct DriveApplication<C: 'static>(ConsensusAbciApplication<'static, C>);

impl<C: CoreRPCLike> DriveApplication<C> {
    /// The application of a platform, which stays open until the process ends.
    pub fn new(platform: &'static Platform<C>) -> Self {
        Self(ConsensusAbciApplication::new(platform))
    }

    /// The answer to a block of others, with what it announces.
    fn answer(
        &self,
        mut response: ResponseProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        if response.status() == ProposalStatus::Accept {
            response.announcement = self.announce(
                &mut response.consensus_param_updates,
                &mut response.validator_set_update,
            )?;
        }
        Ok(response)
    }

    /// What the block that just ran changes three heights later. Completes what it changes for the
    /// next block with what Tenderdash's messages have no place for.
    fn announce(
        &self,
        params: &mut Option<ConsensusParams>,
        validators: &mut Option<ValidatorSetUpdate>,
    ) -> Result<Option<Announcement>, String> {
        let context = self.0.block_execution_context().read();
        let context = context.map_err(|error| error.to_string())?;
        let transaction = self.0.transaction().read();
        let transaction = transaction.map_err(|error| error.to_string())?;
        let (Some(context), Some(transaction)) = (context.as_ref(), transaction.as_ref()) else {
            return Err("the block left no state".to_string());
        };
        let state = context.block_platform_state();
        let version = state.current_platform_version();
        let version = version.map_err(|error| error.to_string())?;
        let rules = self.0.platform().engine_rules(state, transaction, version);
        let Some(rules) = rules.map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        if let Some(params) = params {
            add_ordering(params, rules.ordering)?;
        }
        if let Some(validators) = validators {
            mark_voters(validators, &rules.only_voters);
        }

        let announced = rules.announced;
        if announced == RulesChange::default() {
            return Ok(None);
        }
        let params = announced.params.map(|(params, ordering)| {
            let mut params = convert(&params)?;
            add_ordering(&mut params, ordering)?;
            Ok::<_, String>(params)
        });
        let validators = announced.validators.map(|(update, only_voters)| {
            let mut update = convert(&update)?;
            mark_voters(&mut update, &only_voters);
            Ok::<_, String>(update)
        });
        Ok(Some(Announcement {
            consensus_param_updates: params.transpose()?,
            validator_set_update: validators.transpose()?,
            app_version: announced.protocol_version.unwrap_or_default().into(),
        }))
    }
}

fn add_ordering(params: &mut ConsensusParams, ordering: OrderingParams) -> Result<(), String> {
    let (Some(block), Some(timeout)) = (&mut params.block, &mut params.timeout) else {
        return Err("an update names only some of the consensus parameters".to_string());
    };
    block.ordered_from = ordering.ordered_from as i64;
    let interval = Duration::from_millis(ordering.block_interval_ms.into());
    timeout.block_interval = Some(ProtoDuration {
        seconds: interval.as_secs() as i64,
        nanos: interval.subsec_nanos() as i32,
    });
    Ok(())
}

fn mark_voters(validators: &mut ValidatorSetUpdate, only_voters: &BTreeSet<[u8; 32]>) {
    for validator in &mut validators.validator_updates {
        let pro_tx_hash = <[u8; 32]>::try_from(validator.pro_tx_hash.as_slice());
        validator.cannot_propose = pro_tx_hash.is_ok_and(|hash| only_voters.contains(&hash));
    }
}

/// The room in a new order for the transactions that wait.
struct Room<'a> {
    waiting: &'a [Candidate],
    space: &'a mut Space,
}

impl OrderSpace for Room<'_> {
    fn take(&mut self, index: usize) -> bool {
        self.space.take(&self.waiting[index])
    }

    fn is_over(&self) -> bool {
        self.space.is_over()
    }

    fn count_left(&self) -> usize {
        self.space.count_left()
    }

    fn is_quarter_over(&self) -> bool {
        self.space.is_quarter_over()
    }

    fn is_late(&self) -> bool {
        self.space.is_late()
    }
}

/// What Drive says of orders. The calls come from the thread that orders blocks, while another one
/// runs an earlier block.
pub struct DriveOrderRules<C> {
    platform: Arc<Platform<C>>,
    core: C,
}

impl<C: CoreRPCLike> DriveOrderRules<C> {
    /// The rules with a connection to Dash Core of their own.
    pub fn new(platform: Arc<Platform<C>>, core: C) -> Self {
        Self { platform, core }
    }
}

impl<C: CoreRPCLike + Send + Sync> OrderRules for DriveOrderRules<C> {
    fn pick(
        &self,
        draft: &RequestPrepareProposal,
        waiting: &[Candidate],
        earlier: &Earlier,
        space: &mut Space,
    ) -> Result<Picked, String> {
        let offered = waiting.iter().map(|one| WaitingTransaction {
            transaction: &one.offered.transaction,
            witness: &one.offered.witness,
            may_have_place: one.may_have_place,
            is_long: one.is_for_few,
        });
        let offered: Vec<_> = offered.collect();
        let open = earlier.open.iter().map(Vec::as_slice);
        let open: Vec<_> = open.collect();
        let draft = OrderDraft {
            protocol_version: protocol_version(draft.version.as_ref())?,
            height: draft.height.try_into().map_err(|_| "a negative height")?,
            time_ms: milliseconds(draft.time.as_ref())?,
            core_height: draft.core_chain_locked_height,
            waiting: &offered,
            earlier: EarlierOrders {
                open: &open,
                left_out: &earlier.left_out,
            },
        };
        let mut room = Room { waiting, space };
        let picked = self
            .platform
            .pick_for_order(&self.core, draft, &mut room)
            .map_err(|error| error.to_string())?;
        let choices = picked.choices.into_iter().map(|choice| match choice {
            OrderChoice::Taken => Choice::Taken,
            OrderChoice::Refused => Choice::Refused,
            OrderChoice::Later => Choice::Later,
        });
        Ok(Picked {
            choices: choices.collect(),
            core_chain_lock: picked.chain_lock.map(|lock| CoreChainLock {
                core_block_height: lock.block_height,
                core_block_hash: lock.block_hash.to_byte_array().to_vec(),
                signature: lock.signature.to_bytes().to_vec(),
            }),
        })
    }

    fn check(&self, order: &RequestProcessProposal) -> Result<bool, String> {
        let Ok(lock) = order
            .core_chain_lock_update
            .clone()
            .map(chain_lock)
            .transpose()
        else {
            return Ok(false);
        };
        let order = BlockOrder {
            protocol_version: protocol_version(order.version.as_ref())?,
            // Whether the lock is newer than the last one is for the engine to see.
            core_height: 0,
            transactions: &order.txs,
            witnesses: &order.witnesses,
        };
        let is_good = self.platform.check_order(&self.core, order, lock.as_ref());
        is_good.map_err(|error| error.to_string())
    }

    fn crowded_out(
        &self,
        ran: &platform_consensus_node::RanOrder<'_>,
    ) -> Result<Vec<usize>, String> {
        let text = |error: std::num::TryFromIntError| error.to_string();
        let order = BlockOrder {
            protocol_version: u32::try_from(ran.app_version).map_err(text)?,
            core_height: 0,
            transactions: ran.transactions,
            witnesses: ran.witnesses,
        };
        let crowded_out = self.platform.crowded_out(RanOrder {
            order,
            height: u64::try_from(ran.height).map_err(text)?,
            time_ms: u64::try_from(ran.time.millis()).map_err(text)?,
            kept: ran.kept,
        });
        crowded_out.map_err(|error| error.to_string())
    }
}

fn milliseconds(time: Option<&ProtoTimestamp>) -> Result<u64, String> {
    let time = time.ok_or("an order without a time")?;
    u64::try_from(Time::from(*time).millis()).map_err(|error| error.to_string())
}

fn protocol_version(version: Option<&Consensus>) -> Result<u32, String> {
    let version = version.ok_or("an order without a version")?;
    u32::try_from(version.app).map_err(|error| error.to_string())
}

/// Drive's check of transactions, as Tenderdash calls it for its mempool. The calls come from
/// threads that may block, within a Tokio runtime.
pub struct DriveChecker<C: CoreRPCLike + Send + Sync + 'static> {
    platform: Arc<Platform<C>>,
    app: CheckTxAbciApplication<C>,
}

impl<C: CoreRPCLike + Send + Sync + 'static> DriveChecker<C> {
    /// The check with a connection to Dash Core of its own.
    pub fn new(platform: Arc<Platform<C>>, core: Arc<C>) -> Self {
        Self {
            app: CheckTxAbciApplication::new(platform.clone(), core),
            platform,
        }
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
            .block_on(self.app.check_tx(request))
            .map_err(|status| status.message().to_string())?;
        convert(&response.into_inner())
    }

    fn party(&self, offered: &Witnessed) -> Result<Party, String> {
        let party = self.platform.party(&offered.transaction, &offered.witness);
        let party = party.map_err(|error| error.to_string())?;
        Ok(Party {
            payer: party.payer,
            signer: party.signer,
            may_have_place: party.may_have_place,
        })
    }
}

fn chain_lock(lock: CoreChainLock) -> Result<ChainLock, String> {
    let block_hash = lock.core_block_hash.try_into();
    let signature: Result<[u8; 96], _> = lock.signature.try_into();
    Ok(ChainLock {
        block_height: lock.core_block_height,
        block_hash: BlockHash::from_byte_array(
            block_hash.map_err(|_| "a chain lock without a block")?,
        ),
        signature: signature
            .map_err(|_| "a chain lock without a signature")?
            .into(),
    })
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
            seed_required: info.last_block_seed_required,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        call(&request, |request| self.0.init_chain(request))
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let mut response: ResponsePrepareProposal =
            call(&request, |request| self.0.prepare_proposal(request))?;
        response.announcement = self.announce(
            &mut response.consensus_param_updates,
            &mut response.validator_set_update,
        )?;
        Ok(response)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        self.answer(call(&request, |request| self.0.process_proposal(request))?)
    }

    fn build(
        &mut self,
        order: &RequestProcessProposal,
        without: &BTreeSet<usize>,
        control: &Control,
    ) -> Result<Built, String> {
        let is_cut = Cell::new(false);
        let count = order.txs.len();
        let next = |index| match control.next(index) {
            RunOrder::GoOn => NextTransaction::Run,
            RunOrder::Finish if index == count => NextTransaction::Run,
            RunOrder::Finish => {
                is_cut.set(true);
                NextTransaction::Finish
            }
            RunOrder::Stop => NextTransaction::Stop,
        };
        let run = OrderedRun {
            without,
            next: &next,
        };
        let core_chain_lock = order.core_chain_lock_update.clone();
        let request = proto::RequestPrepareProposal {
            max_tx_bytes: i64::MAX,
            max_witness_bytes: i64::MAX,
            txs: order.txs.clone(),
            witnesses: order.witnesses.clone(),
            height: order.height,
            round: 0,
            time: order.time.map(|time| Timestamp {
                seconds: time.seconds,
                nanos: time.nanos,
            }),
            core_chain_locked_height: order.core_chain_locked_height,
            proposer_pro_tx_hash: order.proposer_pro_tx_hash.clone(),
            proposed_app_version: order.proposed_app_version,
            version: order.version.as_ref().map(convert).transpose()?,
            quorum_hash: order.quorum_hash.clone(),
            last_block_seed: order.last_block_seed.clone(),
            ..Default::default()
        };
        let core_chain_lock = core_chain_lock.map(chain_lock).transpose()?;
        let built = self.0.complete_order(request, core_chain_lock, run);
        let mut response: ResponsePrepareProposal = match built {
            Ok(response) => convert(&response)?,
            Err(Error::Execution(ExecutionError::OrderedRunEnded(end))) => {
                return Ok(match end {
                    OrderedRunEnd::Stopped => Built::Stopped,
                    OrderedRunEnd::Failed(place) => Built::Failed { at: Some(place) },
                })
            }
            // No transition is at fault, and what is missing may come.
            Err(error) if error.is_local_failure() => {
                warn!(%error, "something around Drive keeps it from building a block");
                return Ok(Built::Failed { at: None });
            }
            Err(error) => return Err(error.to_string()),
        };
        response.announcement = self.announce(
            &mut response.consensus_param_updates,
            &mut response.validator_set_update,
        )?;
        Ok(Built::Block {
            response: Box::new(response),
            is_cut: is_cut.get(),
        })
    }

    fn check(
        &mut self,
        request: &RequestProcessProposal,
        control: &Control,
    ) -> Result<Option<ResponseProcessProposal>, String> {
        // Whoever checks a block has to run all of it.
        let next = |index| match control.next(index) {
            RunOrder::Stop => NextTransaction::Stop,
            RunOrder::GoOn | RunOrder::Finish => NextTransaction::Run,
        };
        let run = OrderedRun {
            without: &BTreeSet::new(),
            next: &next,
        };
        match self.0.check_ordered_block(convert(request)?, run) {
            Ok(response) => self.answer(convert(&response)?).map(Some),
            Err(Error::Execution(ExecutionError::OrderedRunEnded(OrderedRunEnd::Stopped))) => {
                Ok(None)
            }
            // This says nothing about the block, which runs again in the next round.
            Err(error)
                if error.is_local_failure()
                    || matches!(&error, Error::Execution(ExecutionError::OrderedRunEnded(_))) =>
            {
                warn!(%error, "something around Drive keeps it from running a block");
                Ok(Some(ResponseProcessProposal {
                    status: ProposalStatus::Reject.into(),
                    app_hash: vec![0; 32],
                    ..Default::default()
                }))
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn adopt(&mut self, request: &RequestProcessProposal) -> Result<(), String> {
        let taken = self.0.adopt_block(&convert(request)?);
        taken.map_err(|error| error.to_string())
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
        let next = self.0.platform().next_validators();
        let (update, only_voters) = next.map_err(|error| error.to_string())?;
        let mut update = convert(&update)?;
        mark_voters(&mut update, &only_voters);
        Ok(Some(update))
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        call(&request, |request| self.0.finalize_block(request))
    }
}
