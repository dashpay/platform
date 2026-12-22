use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::data_contract::data_contract_is_readonly_error::DataContractIsReadonlyError;
use dpp::consensus::state::smart_contract::{
    ContractHasNoCodeError, ContractManagementNotAllowedError, SmartContractStoppedError,
};
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::Bytes32;
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::smart_contract::abi::manifest::{Manifest, UpdatePolicy};
use dpp::smart_contract::state::{
    ContractExecutionState, ContractExecutionStateV0, ContractManagementRefusal, ContractStop,
};
use dpp::smart_contract::version::ContractVersion;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::StateTransitionOwned;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::error::drive::DriveError;
use drive::fees::op::LowLevelDriveOperation;
use drive::grovedb::TransactionArg;
use std::sync::Arc;

/// Why validation stopped.
pub(super) enum Stop {
    /// The signer asked for something that may not be done.
    Refused(ConsensusError),
    /// This node could not find out.
    Fault(Error),
}

/// The contract a transition is about, and what validation read of it so far.
pub(super) struct Subject<'a, 'db: 'a> {
    pub drive: &'a Drive,
    pub block_info: &'a BlockInfo,
    pub transaction: TransactionArg<'db, 'a>,
    pub platform_version: &'a PlatformVersion,
    pub signer_id: Identifier,
    pub nonce: IdentityNonce,
    pub contract: Arc<DataContractFetchInfo>,
    /// `None` for a contract without code.
    pub state: Option<ContractExecutionState>,
    /// The reads that are not billed yet.
    pub reads: Vec<LowLevelDriveOperation>,
    /// What else is billed.
    pub fees: Vec<FeeResult>,
}

pub(super) fn refused(error: impl Into<ConsensusError>) -> Stop {
    Stop::Refused(error.into())
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Stop::Fault(error)
    }
}

impl From<drive::error::Error> for Stop {
    fn from(error: drive::error::Error) -> Self {
        Stop::Fault(error.into())
    }
}

impl From<dpp::ProtocolError> for Stop {
    fn from(error: dpp::ProtocolError) -> Self {
        Stop::Fault(error.into())
    }
}

impl From<drive_contracts::Error> for Stop {
    fn from(error: drive_contracts::Error) -> Self {
        Stop::Fault(error.into())
    }
}

impl<'a, 'db: 'a> Subject<'a, 'db> {
    pub(super) fn read(
        transition: &SmartContractTransition,
        contract: Arc<DataContractFetchInfo>,
        drive: &'a Drive,
        block_info: &'a BlockInfo,
        transaction: TransactionArg<'db, 'a>,
        platform_version: &'a PlatformVersion,
    ) -> Result<Self, Error> {
        let mut reads = vec![];
        let state = drive.fetch_contract_execution_state(
            transition.data_contract_id(),
            transaction,
            &mut reads,
            platform_version,
        )?;
        Ok(Self {
            drive,
            block_info,
            transaction,
            platform_version,
            signer_id: transition.owner_id(),
            nonce: transition.identity_contract_nonce(),
            contract,
            state,
            reads,
            fees: vec![],
        })
    }

    pub(super) fn id(&self) -> Identifier {
        self.contract.contract.id()
    }

    /// What was read and checked, as it is billed.
    pub(super) fn costs(self) -> Result<Vec<ValidationOperation>, Error> {
        let reads = self.drive.calculate_fee(
            None,
            Some(self.reads),
            &self.block_info.epoch,
            self.platform_version,
        )?;
        Ok(self
            .fees
            .into_iter()
            .chain([reads])
            .map(ValidationOperation::PrecalculatedOperation)
            .collect())
    }

    pub(super) fn bill(&mut self, processing_fee: Credits) {
        self.fees
            .push(FeeResult::new_from_processing_fee(processing_fee));
    }

    /// The state of a contract that has code.
    pub(super) fn code_state(&self) -> Result<&ContractExecutionState, Stop> {
        self.state
            .as_ref()
            .ok_or_else(|| refused(ContractHasNoCodeError::new(self.id())))
    }

    pub(super) fn version(&mut self, number: u32) -> Result<Option<ContractVersion>, Stop> {
        Ok(self.drive.fetch_executable_version(
            self.id(),
            number,
            self.transaction,
            &mut self.reads,
            self.platform_version,
        )?)
    }

    /// The number and the record of the version new calls run.
    pub(super) fn active_version(&mut self) -> Result<Option<(u32, ContractVersion)>, Stop> {
        let Some(number) = self
            .state
            .as_ref()
            .and_then(|state| state.v0().active_version)
        else {
            return Ok(None);
        };
        match self.version(number)? {
            Some(version) => Ok(Some((number, version))),
            None => Err(
                drive::error::Error::Drive(DriveError::CorruptedDriveState(format!(
                    "contract {} has no version {number}, its active one",
                    self.id()
                )))
                .into(),
            ),
        }
    }

    /// The version new calls run, for a contract that has one.
    pub(super) fn required_active_version(&mut self) -> Result<(u32, ContractVersion), Stop> {
        self.active_version()?
            .ok_or_else(|| self.stopped(ContractStop::NotActivated))
    }

    pub(super) fn stopped(&self, stop: ContractStop) -> Stop {
        refused(SmartContractStoppedError::new(self.id(), stop))
    }

    pub(super) fn management_refused(&self, refusal: ContractManagementRefusal) -> Stop {
        refused(ContractManagementNotAllowedError::new(self.id(), refusal))
    }

    /// Only the owner of a contract that was not wiped manages its code.
    pub(super) fn require_owner(&self) -> Result<(), Stop> {
        if self.contract.contract.owner_id() != self.signer_id {
            return Err(self.management_refused(ContractManagementRefusal::NotOwner));
        }
        if self.state.as_ref().is_some_and(|state| state.v0().wiped) {
            return Err(self.management_refused(ContractManagementRefusal::Wiped));
        }
        Ok(())
    }

    /// What the version new calls run says about replacing it. A contract without one can still
    /// be given its first.
    pub(super) fn update_policy(&mut self) -> Result<UpdatePolicy, Stop> {
        Ok(self
            .active_version()?
            .map_or(UpdatePolicy::Owner, |(_, version)| {
                version.manifest().policy().update
            }))
    }

    /// The owner may add code to the contract, and what its policy asks for beside.
    pub(super) fn require_replaceable(&mut self) -> Result<UpdatePolicy, Stop> {
        self.require_owner()?;
        // Code decides who may write the documents of a contract, and writes those nobody else
        // may, so it would change one that was promised not to change.
        if self.contract.contract.config().readonly() {
            return Err(refused(DataContractIsReadonlyError::new(self.id())));
        }
        match self.update_policy()? {
            UpdatePolicy::Never => {
                Err(self.management_refused(ContractManagementRefusal::NeverReplaced))
            }
            policy => Ok(policy),
        }
    }

    pub(super) fn approved(&self, manifest_hash: Bytes32) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.v0().approved_manifest == Some(manifest_hash))
    }

    pub(super) fn is_active(&self, version: u32) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.v0().active_version == Some(version))
    }

    pub(super) fn state_after(
        &self,
        change: impl FnOnce(&mut ContractExecutionStateV0),
    ) -> ContractExecutionState {
        let mut state = self.state.clone().unwrap_or_default();
        change(state.v0_mut());
        state
    }
}

/// The manifest of a version, to share with whoever runs it.
pub(super) fn shared_manifest(version: ContractVersion) -> Arc<Manifest> {
    let ContractVersion::V0(version) = version;
    Arc::new(version.manifest)
}
