//! Answers what running contracts ask for.
//!
//! One session serves one invocation: the outer call and every call it makes. Its frames are
//! the contracts that are executing inside each other.

mod assets;
mod bls12_381;
mod calls;
mod contract;
mod documents;
mod jobs;
mod meter;
mod token_configuration;
mod tokens;

use crate::code::ModuleSource;
use crate::error::Error;
use crate::invocation::{Environment, Report};
use crate::native::{Denied, Judged};
use crate::profile::{self, limits, runtime_limits};
use dashvm::abi::context::{Amount, Block, Caller, Context, Right};
use dashvm::abi::host::{HostRequest, HostResponse};
use dashvm::abi::manifest::Manifest;
use dashvm::abi::{Bucket, Id};
use dashvm::validation::is_valid_name;
use dashvm::{
    Budget, CompiledModule, Failure, Host, NodeFault, Program, Refused, RuntimeLimits, Stop,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::smart_contract::message::ContractMessage;
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::smart_contract::ComputationUnits;
use dpp::util::hash::hash_double;
use dpp::version::system_limits::smart_contracts::SmartContractLimits;
use drive::config::DriveConfig;
use drive::drive::contract::DataContractFetchInfo;
use drive::fees::op::LowLevelDriveOperation;
use drive::util::batch::DriveOperation;
use std::collections::BTreeMap;
use std::sync::Arc;

pub use meter::Allowance;

use meter::{Bill, Meter, Prices};

const ENTROPY_DOMAIN: &[u8] = b"dash platform contract entropy";

/// Why a session stops serving its call.
pub(crate) enum Interrupt {
    /// The call failed, on every node.
    Failure(ContractCallFailure),
    /// This node could not go on.
    Fault(Error),
}

/// Whom a call may spend for, and what it must leave them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signer {
    /// The identity.
    pub identity_id: Identifier,
    /// The credits it must still hold afterwards to pay for the call.
    pub reserved: Credits,
}

/// What a session needs to know about the invocation it serves.
pub(crate) struct Purpose {
    /// Names the invocation, and through it everything it creates.
    pub(crate) invocation_id: Identifier,
    /// The identity that signed. A scheduled call has none.
    pub(crate) signer: Option<Signer>,
    /// Who pays for what the call stores, and is owed its refund.
    pub(crate) payer_id: Identifier,
    /// Whether the call may only read.
    pub(crate) read_only: bool,
}

pub(crate) struct Session<'a, 'db> {
    env: &'a Environment<'a, 'db>,
    limits: &'a SmartContractLimits,
    runtime_limits: RuntimeLimits,
    /// The limits of the document queries of guests, which no node may set for itself.
    query_config: DriveConfig,
    purpose: Purpose,
    meter: Meter,
    /// The modules the call loaded and paid for, by the hash of their code. Each is held until the
    /// call ends, so what loading costs bounds how many there are.
    modules: BTreeMap<Id, Arc<CompiledModule>>,
    /// The data contracts the call runs and used, held and paid for like its modules.
    contracts: BTreeMap<Identifier, Arc<DataContractFetchInfo>>,
    frames: Vec<Frame>,
    /// How many things the invocation has created.
    created: u32,
    /// The credits taken from the signer.
    taken: Credits,
    /// The price of the storage that contracts paid for.
    storage_paid_by_contracts: FeeResult,
    /// What the invocation published.
    messages: Vec<ContractMessage>,
    interrupt: Option<Interrupt>,
}

/// A contract that is executing.
pub(crate) struct Frame {
    pub(crate) contract: Arc<DataContractFetchInfo>,
    pub(crate) state: ContractExecutionState,
    pub(crate) version: u32,
    pub(crate) manifest: Arc<Manifest>,
    pub(crate) caller: Caller,
    pub(crate) method: String,
    pub(crate) deposits: Vec<Amount>,
    pub(crate) deposit_bucket: Bucket,
    /// What is left of the rights delegated to it.
    pub(crate) rights: Vec<Amount>,
}

impl Frame {
    pub(crate) fn id(&self) -> Identifier {
        self.contract.contract.id()
    }
}

/// Where a call enters a contract.
pub(crate) struct Entry<'m> {
    pub(crate) module: &'m str,
    pub(crate) export: &'m str,
}

impl<'a, 'db> Session<'a, 'db> {
    pub(crate) fn new(
        env: &'a Environment<'a, 'db>,
        purpose: Purpose,
        allowance: Allowance,
    ) -> Result<Self, Error> {
        let limits = limits(env.platform_version)?;
        let per_query = limits.call.max_documents_per_query;
        let fees = &env.platform_version.fee_version;
        let prices = Prices {
            unit_price: fees.smart_contract.unit_price,
            refund_read_fee: fees.processing.fetch_identity_balance_processing_cost,
            max_host_fee: match purpose.signer {
                Some(_) => limits.call.max_processing_fee_per_block,
                None => limits.jobs.max_processing_fee_per_block,
            },
        };
        Ok(Self {
            env,
            limits,
            runtime_limits: runtime_limits(env.platform_version)?,
            query_config: DriveConfig {
                default_query_limit: per_query,
                max_query_limit: per_query,
                ..Default::default()
            },
            purpose,
            meter: Meter::new(allowance, prices),
            modules: BTreeMap::new(),
            contracts: BTreeMap::new(),
            frames: Vec::new(),
            created: 0,
            taken: 0,
            storage_paid_by_contracts: FeeResult::default(),
            messages: Vec::new(),
            interrupt: None,
        })
    }

    /// Runs the outer call, after `prepare` did what comes before the code.
    pub(crate) fn serve(
        mut self,
        frame: Frame,
        entry: Entry,
        arguments: Vec<u8>,
        prepare: impl FnOnce(&mut Self, &Frame) -> Result<(), Interrupt>,
    ) -> Result<Report, Error> {
        let mut budget = profile::budget(self.env.platform_version, 0)?;
        // Whoever read it to run it has paid for it.
        self.contracts.insert(frame.id(), frame.contract.clone());
        let outcome = prepare(&mut self, &frame).and_then(|()| {
            budget.units = self.meter.grant()?;
            let (returned, _) = self.enter(frame, entry, arguments, &mut budget)?;
            Ok(returned)
        });
        let units = self.meter.used_units(&budget);
        self.settle(outcome, units)
    }

    /// Does something for the signer without running code.
    pub(crate) fn serve_natively(
        mut self,
        act: impl FnOnce(&mut Self) -> Result<(), Interrupt>,
    ) -> Result<Report, Error> {
        // Asking for units checks that what was done stayed within the allowance.
        let outcome = act(&mut self).and_then(|()| self.meter.grant().map(|_| vec![]));
        self.settle(outcome, 0)
    }

    fn settle(
        self,
        outcome: Result<Vec<u8>, Interrupt>,
        units: ComputationUnits,
    ) -> Result<Report, Error> {
        let outcome = match outcome {
            Ok(returned) => Ok(returned),
            Err(Interrupt::Failure(ContractCallFailure::OutOfUnits))
                if self.meter.holds_units_back() =>
            {
                Err(ContractCallFailure::OutOfFee)
            }
            Err(Interrupt::Failure(failure)) => Err(failure),
            // A block leaves out a transaction that ends like this. It cannot leave out a scheduled
            // call: were this an error, no node could make another block.
            Err(Interrupt::Fault(error))
                if self.purpose.signer.is_none() && !error.is_of_this_node() =>
            {
                let payer_id = self.purpose.payer_id;
                tracing::error!(%payer_id, %error, "a scheduled call asked for something impossible");
                Err(ContractCallFailure::Internal)
            }
            Err(Interrupt::Fault(error)) => return Err(error),
        };
        let (taken, storage_paid_by_contracts, messages) = if outcome.is_ok() {
            (self.taken, self.storage_paid_by_contracts, self.messages)
        } else {
            Default::default()
        };
        let Bill { fee, work } = self.meter.bill(units, outcome.is_ok())?;
        Ok(Report {
            outcome,
            units,
            fee,
            work,
            taken,
            storage_paid_by_contracts,
            messages,
        })
    }

    /// Runs one contract on what is left of the budget. Returns its frame too, which holds the
    /// rights it did not use.
    fn enter(
        &mut self,
        frame: Frame,
        entry: Entry,
        arguments: Vec<u8>,
        budget: &mut Budget,
    ) -> Result<(Vec<u8>, Frame), Interrupt> {
        let env = self.env;
        let program = self.program(&frame, entry.module, budget)?;
        let contract_id = frame.id();
        let runtime_limits = self.runtime_limits;
        self.frames.push(frame);
        let result = env.runtime.engine().run(
            &program,
            entry.module,
            entry.export,
            arguments,
            &runtime_limits,
            budget,
            self,
        );
        let frame = self.frames.pop().ok_or_else(no_frame)?;
        match result {
            Ok(returned) => Ok((returned, frame)),
            Err(stop) => Err(self.interrupt_of(stop, contract_id)),
        }
    }

    /// A module of a contract with everything it can reach. The call pays for each module the first
    /// time it loads it, whether or not this node still has it in memory.
    fn program(
        &mut self,
        frame: &Frame,
        module: &str,
        budget: &mut Budget,
    ) -> Result<Arc<Program>, Interrupt> {
        let Self { env, modules, .. } = self;
        let program = Program::new(&frame.manifest, module, |code_hash| {
            if let Some(module) = modules.get(&code_hash) {
                return Ok(module.clone());
            }
            let source = ModuleSource {
                drive: env.drive,
                code_hash,
                transaction: Some(env.transaction),
                platform_version: env.platform_version,
            };
            let facts = env.runtime.facts(&source)?;
            budget
                .charge(facts.load_units)
                .map_err(|_| Interrupt::Failure(ContractCallFailure::OutOfUnits))?;
            let module = env.runtime.module(&source)?;
            modules.insert(code_hash, module.clone());
            Ok::<_, Interrupt>(module)
        })?;
        Ok(Arc::new(program))
    }

    fn interrupt_of(&mut self, stop: Stop, contract_id: Identifier) -> Interrupt {
        use ContractRequestRefusal as Refusal;
        let failure = match stop {
            Stop::Fault(fault) => return Interrupt::Fault(fault.into()),
            Stop::Refused(_) => {
                return self.interrupt.take().unwrap_or_else(|| {
                    Interrupt::Fault(Error::Corrupted(
                        "a request was refused without a reason".to_string(),
                    ))
                })
            }
            Stop::Failure(failure) => failure,
        };
        match failure {
            Failure::OutOfUnits => Interrupt::Failure(ContractCallFailure::OutOfUnits),
            Failure::StackOverflow => Interrupt::Failure(ContractCallFailure::StackOverflow),
            Failure::OutOfMemory => Interrupt::Failure(ContractCallFailure::OutOfMemory),
            Failure::Trapped => Interrupt::Failure(ContractCallFailure::Trapped),
            Failure::BadRange => Refusal::BadRange.into(),
            Failure::BadRequest => Refusal::Malformed.into(),
            Failure::TooLong(_) => Refusal::TooLong.into(),
            Failure::UnknownFunction { .. } => Refusal::UnknownFunction.into(),
            Failure::Rejected { code, message } => {
                Interrupt::Failure(ContractCallFailure::Rejected {
                    contract_id,
                    code,
                    message,
                })
            }
        }
    }

    fn perform(
        &mut self,
        request: HostRequest,
        budget: &mut Budget,
    ) -> Result<HostResponse, Interrupt> {
        self.meter.count_host_call(&self.limits.call)?;
        self.meter.note_used_units(budget);
        if self.purpose.read_only && request.writes() {
            return Err(ContractRequestRefusal::ReadOnly.into());
        }
        if !request.is_declared_by(&self.frame()?.manifest) {
            return Err(ContractRequestRefusal::Undeclared.into());
        }
        match request {
            HostRequest::Context => Ok(HostResponse::Context(self.context()?)),
            // The engine runs the calls between the modules of a version itself.
            HostRequest::CallModule { .. } => Err(ContractRequestRefusal::Malformed.into()),
            HostRequest::CallContract(call) => self.call_contract(call, budget),
            HostRequest::GetDocument {
                contract_id,
                document_type,
                id,
            } => self.get_document(contract_id, &document_type, id),
            HostRequest::QueryDocuments(query) => self.query_documents(query),
            HostRequest::CreateDocument {
                document_type,
                properties,
                storage_payer,
            } => self.create_document(document_type, properties, storage_payer, budget),
            HostRequest::ReplaceDocument {
                document_type,
                id,
                revision,
                properties,
                storage_payer,
            } => self.replace_document(
                document_type,
                id,
                revision,
                properties,
                storage_payer,
                budget,
            ),
            HostRequest::DeleteDocument { document_type, id } => {
                self.delete_document(document_type, id)
            }
            HostRequest::TransferDocument {
                document_type,
                id,
                recipient,
                storage_payer,
            } => self.transfer_document(document_type, id, recipient, storage_payer),
            HostRequest::BucketBalance {
                contract_id,
                bucket,
                asset,
            } => self.bucket_balance(contract_id, &bucket, asset),
            HostRequest::IdentityBalance { identity_id, asset } => {
                self.identity_balance(identity_id, asset)
            }
            HostRequest::Pay {
                bucket,
                asset,
                payments,
            } => self.pay(bucket, asset, payments),
            HostRequest::Pull { bucket, amount } => self.pull(bucket, amount),
            HostRequest::IssueToken { position, action } => self.issue_token(position, action),
            HostRequest::TokenSupply { token_id } => self.token_supply(token_id),
            HostRequest::TokenFrozen {
                token_id,
                identity_id,
            } => self.token_frozen(token_id, identity_id),
            HostRequest::TokenPaused { token_id } => self.token_paused(token_id),
            HostRequest::HoldsRole {
                contract_id,
                role,
                identity_id,
            } => self.holds_role(contract_id, &role, identity_id),
            HostRequest::ScheduleJob(job) => self.schedule_job(job),
            HostRequest::CancelJob { job_id } => self.cancel_job(job_id),
            HostRequest::RequestRandomness { .. } | HostRequest::GetRandomness { .. } => {
                Err(ContractRequestRefusal::Unavailable.into())
            }
            HostRequest::Hash { function, data } => self.hash(function, &data),
            HostRequest::SetFrozen { frozen } => self.set_frozen(frozen),
            HostRequest::ApproveUpdate { manifest_hash } => self.approve_update(manifest_hash),
            HostRequest::DeleteReceipt { receipt_id } => self.delete_receipt(receipt_id),
            HostRequest::PublishMessage { message } => self.publish_message(message),
            HostRequest::Bls12381(operation) => self.bls12_381(operation),
        }
    }

    fn context(&self) -> Result<Context, Interrupt> {
        let frame = self.frame()?;
        Ok(Context {
            signer: self
                .purpose
                .signer
                .map(|signer| signer.identity_id.to_buffer()),
            caller: frame.caller.clone(),
            contract_id: frame.id().to_buffer(),
            contract_owner_id: frame.contract.contract.owner_id().to_buffer(),
            version: frame.version,
            method: frame.method.clone(),
            block: self.env.block(),
            deposits: frame.deposits.clone(),
            deposit_bucket: frame.deposit_bucket.clone(),
            rights: frame.rights.iter().cloned().map(Right::Pull).collect(),
        })
    }

    /// The contract that is asking.
    fn frame(&self) -> Result<&Frame, Interrupt> {
        self.frames.last().ok_or_else(no_frame)
    }

    fn frame_mut(&mut self) -> Result<&mut Frame, Interrupt> {
        self.frames.last_mut().ok_or_else(no_frame)
    }

    /// The id of the contract that is asking.
    fn own_id(&self) -> Result<Identifier, Interrupt> {
        Ok(self.frame()?.id())
    }

    /// Bytes nobody can predict before the invocation and no other write uses.
    fn next_entropy(&mut self) -> [u8; 32] {
        let index = self.next_index();
        let mut preimage = ENTROPY_DOMAIN.to_vec();
        preimage.extend(self.purpose.invocation_id.as_slice());
        preimage.extend(index.to_be_bytes());
        hash_double(preimage)
    }

    fn next_index(&mut self) -> u32 {
        let index = self.created;
        // A call writes far less often than this could count.
        self.created = self.created.saturating_add(1);
        index
    }

    /// Reads from Drive, and charges for it.
    fn read<T>(
        &mut self,
        read: impl FnOnce(
            &Environment<'a, 'db>,
            &mut Vec<LowLevelDriveOperation>,
        ) -> Result<T, drive::error::Error>,
    ) -> Result<T, Interrupt> {
        let mut operations = vec![];
        let result = read(self.env, &mut operations);
        let bytes =
            LowLevelDriveOperation::combine_cost_operations(&operations).storage_loaded_bytes;
        let fee = self.env.fee_of(operations)?;
        let charged = self.meter.charge(fee);
        // A node that could not read must not take that for a failure of the call.
        let value = result.map_err(|error| Interrupt::Fault(error.into()))?;
        charged?;
        self.meter.count_read(bytes, &self.limits.call)?;
        Ok(value)
    }

    /// Runs a query a guest wrote, and charges for it. What the query is wrong about is the
    /// guest's failure, however deep Drive notices it. Only what depends on this node is not.
    fn answer<T>(
        &mut self,
        read: impl FnOnce(
            &Environment<'a, 'db>,
            &mut Vec<LowLevelDriveOperation>,
        ) -> Result<T, drive::error::Error>,
    ) -> Result<T, Interrupt> {
        self.read(|env, operations| match read(env, operations) {
            Err(error) if error.is_storage_failure() => Err(error),
            answer => Ok(answer),
        })?
        .map_err(|_| ContractRequestRefusal::InvalidQuery.into())
    }

    /// Charges for something Drive priced itself.
    fn priced<T>(
        &mut self,
        result: Result<(T, FeeResult), drive::error::Error>,
    ) -> Result<T, Interrupt> {
        let (value, fee) = result.map_err(|error| Interrupt::Fault(error.into()))?;
        self.meter.charge(fee)?;
        Ok(value)
    }

    /// Writes to Drive what no native rule applies to, and charges for it.
    fn write(&mut self, operations: Vec<DriveOperation>) -> Result<(), Interrupt> {
        self.meter.count_write(&self.limits.call)?;
        let env = self.env;
        let fee = env
            .drive
            .apply_drive_operations(
                operations,
                true,
                &env.block_info,
                Some(env.transaction),
                env.platform_version,
            )
            .map_err(|error| Interrupt::Fault(error.into()))?;
        self.meter.charge(fee)
    }

    /// Charges for what the native rules did, or stops the call when they refused it.
    fn judged<T>(&mut self, judged: Result<Judged<T>, Error>) -> Result<T, Interrupt> {
        let Judged { result, fee } = judged?;
        self.meter.charge(fee)?;
        result.map_err(|denied| {
            Interrupt::Failure(match denied {
                Denied::Refused(error) => ContractCallFailure::Refused { code: error.code() },
                Denied::TooExpensive => ContractCallFailure::OutOfFee,
            })
        })
    }

    fn check_bucket(&self, bucket: &str) -> Result<(), Interrupt> {
        if is_valid_name(bucket, self.limits.version.max_name_bytes) {
            Ok(())
        } else {
            Err(ContractRequestRefusal::InvalidBucket.into())
        }
    }
}

impl Host for Session<'_, '_> {
    fn request(
        &mut self,
        request: HostRequest,
        budget: &mut Budget,
    ) -> Result<HostResponse, Refused> {
        self.perform(request, budget)
            .and_then(|response| {
                self.meter.settle(budget)?;
                Ok(response)
            })
            .map_err(|interrupt| {
                self.interrupt = Some(interrupt);
                Refused
            })
    }
}

fn no_frame() -> Interrupt {
    Interrupt::Fault(Error::Corrupted("no contract is running".to_string()))
}

impl From<ContractRequestRefusal> for Interrupt {
    fn from(refusal: ContractRequestRefusal) -> Self {
        Interrupt::Failure(ContractCallFailure::Request { refusal })
    }
}

impl From<Error> for Interrupt {
    fn from(error: Error) -> Self {
        Interrupt::Fault(error)
    }
}

impl From<NodeFault> for Interrupt {
    fn from(fault: NodeFault) -> Self {
        Interrupt::Fault(fault.into())
    }
}

impl Environment<'_, '_> {
    /// The block, as guests see it.
    pub(crate) fn block(&self) -> Block {
        Block {
            height: self.block_info.height,
            time_ms: self.block_info.time_ms,
            core_height: self.block_info.core_height,
            epoch: self.block_info.epoch.index,
        }
    }

    pub(crate) fn fee_of(
        &self,
        operations: Vec<LowLevelDriveOperation>,
    ) -> Result<FeeResult, Error> {
        Ok(self.drive.calculate_fee(
            None,
            Some(operations),
            &self.block_info.epoch,
            self.platform_version,
        )?)
    }
}
