//! A Platform of its own for one test.

use dash_contract_build::estimate::plan_upload;
use dash_contract_build::Package;
use dash_sdk_contract::value::{ContractType, Value};
use dashvm::abi::codec::{decode, encode};
use dashvm::abi::context::Asset;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::platform_value::Value as PlatformValue;
use dpp::prelude::{DataContract, Identifier, IdentityNonce};
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::action::{
    ContractCodeUpload, ContractDeployment, ContractMethodCall, SmartContractAction,
};
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::poll::ContractPollSubject;
use dpp::smart_contract::receipt::{ContractInvocation, ContractReceipt};
use dpp::smart_contract::state::{ContractExecutionState, ContractExecutionStateV0};
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::smart_contract_transition::methods::SmartContractTransitionMethodsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::drive::Drive;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::run_block::run_block;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use futures::executor::block_on;
use rand::rngs::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;
use std::collections::{BTreeMap, BTreeSet};

/// The time between two blocks.
const BLOCK_MS: u64 = 1_000;
const CORE_HEIGHT: u32 = 42;
/// The key every account signs with.
const KEY: KeyID = 1;
/// What a call may cost unless the test says otherwise.
const MAX_FEE: Credits = 10_000_000_000;

/// A Platform with one node, without other contracts than its own system contracts.
///
/// Every transaction gets a block of its own, one second after the last one. It is validated,
/// executed and paid for as on the network, and the credits of the whole Platform are counted
/// after every block. Two things are different: a new version does not wait for the evonodes to
/// be ready, and [`Sandbox::create_account`] makes credits out of nothing.
pub struct Sandbox {
    platform: TempPlatform<MockCoreRPCLike>,
    platform_version: &'static PlatformVersion,
    time_ms: u64,
    rng: StdRng,
}

/// An identity that signs transactions.
pub struct Account {
    identity: Identity,
    signer: SimpleSigner,
}

impl Account {
    /// Its id.
    pub fn id(&self) -> Identifier {
        self.identity.id()
    }

    fn key(&self) -> &IdentityPublicKey {
        self.identity
            .public_keys()
            .get(&KEY)
            .expect("expected the key of an account")
    }
}

/// The record of a call that succeeded.
#[derive(Clone, Debug)]
pub struct Receipt {
    /// What the network keeps.
    pub receipt: ContractReceipt,
    /// What the call cost. It includes the receipt, and storage a contract paid for.
    pub fee: Credits,
    /// The root of the messages the call published, which the block commits to.
    pub messages_root: Option<[u8; 32]>,
}

impl Receipt {
    /// What the call returned. The network keeps only the hash of a long result, which cannot
    /// be read back.
    pub fn returned<T: ContractType>(&self) -> T {
        let bytes = self
            .receipt
            .returned_bytes()
            .unwrap_or_else(|| panic!("the receipt holds no result: {:?}", self.receipt));
        decode(bytes)
            .ok()
            .and_then(|value| T::from_value(value).ok())
            .expect("expected the call to return a value of this type")
    }
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Sandbox {
    /// A Platform at the latest protocol version.
    pub fn new() -> Self {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut sandbox = Self {
            platform,
            platform_version: PlatformVersion::latest(),
            time_ms: 1_800_000_000_000,
            rng: StdRng::seed_from_u64(1),
        };
        sandbox.pass(0);
        sandbox
    }

    /// Creates an identity that holds these credits.
    pub fn create_account(&mut self, credits: Credits) -> Account {
        let mut signer = SimpleSigner::default();
        let mut public_keys = BTreeMap::new();
        let make = [
            IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng,
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng,
        ];
        for (id, make) in (0..).zip(make) {
            let (key, private_key) =
                make(id, &mut self.rng, self.platform_version).expect("expected to make a key");
            signer.add_identity_public_key(key.clone(), private_key);
            public_keys.insert(id, key);
        }
        let identity: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut self.rng),
            public_keys,
            balance: credits,
            revision: 0,
        }
        .into();
        let drive = &self.platform.drive;
        drive
            .add_to_system_credits(credits, None, self.platform_version)
            .expect("expected to create credits");
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                self.platform_version,
            )
            .expect("expected to add an identity");
        Account { identity, signer }
    }

    /// Creates the data contract of a package, stores its code and activates it.
    pub fn deploy(&mut self, owner: &Account, package: &Package) -> Identifier {
        let nonce = self
            .platform
            .drive
            .fetch_identity_nonce(owner.id().to_buffer(), true, None, self.platform_version)
            .expect("expected to fetch a nonce");
        let nonce = next(nonce);
        let contract = package
            .new_contract(owner.id(), nonce, self.platform_version)
            .expect("expected a valid data contract");
        let contract_id = contract.id();
        let create = block_on(DataContractCreateTransition::new_from_data_contract(
            contract,
            nonce,
            &owner.identity.clone().into_partial_identity_info(),
            KEY,
            &owner.signer,
            self.platform_version,
            None,
        ))
        .expect("expected to sign the creation of a contract");
        self.expect(create);
        self.deploy_code(owner, contract_id, package);
        contract_id
    }

    /// Replaces the version of a contract by that of a package, and updates the data contract
    /// first if the package declares another one.
    pub fn upgrade(&mut self, owner: &Account, contract_id: Identifier, package: &Package) {
        let current = self.contract(contract_id);
        let updated = package
            .updated_contract(&current, self.platform_version)
            .expect("expected a valid data contract");
        if let Some(updated) = updated {
            let update = block_on(DataContractUpdateTransition::new_from_data_contract(
                updated,
                &owner.identity.clone().into_partial_identity_info(),
                KEY,
                self.contract_nonce(owner, contract_id),
                0,
                &owner.signer,
                self.platform_version,
                None,
            ))
            .expect("expected to sign the update of a contract");
            self.expect(update);
        }
        self.deploy_code(owner, contract_id, package);
    }

    fn deploy_code(&mut self, owner: &Account, contract_id: Identifier, package: &Package) {
        let drive = &self.platform.drive;
        let stored: BTreeSet<_> = package
            .modules
            .values()
            .map(|module| module.hash)
            .filter(|hash| {
                drive
                    .fetch_contract_module(*hash, None, &mut vec![], self.platform_version)
                    .expect("expected to look for a module")
                    .is_some()
            })
            .collect();
        let plan = plan_upload(package, &stored, self.platform_version)
            .expect("expected the package to fit into transitions");
        for modules in plan.stored {
            let store = SmartContractAction::StoreCode(ContractCodeUpload { modules });
            let store = self.sign(owner, contract_id, store);
            self.expect(store);
        }
        let deploy = SmartContractAction::Deploy(ContractDeployment {
            manifest: package.manifest.clone(),
            modules: plan.deployed,
        });
        let deploy = self.sign(owner, contract_id, deploy);
        self.expect(deploy);
        self.activate(contract_id);
    }

    /// Does what the evonodes do when they are ready and the wait is over.
    fn activate(&mut self, contract_id: Identifier) {
        let previous = self
            .platform
            .drive
            .fetch_contract_execution_state(contract_id, None, &mut vec![], self.platform_version)
            .expect("expected to fetch the state of a contract")
            .expect("expected the contract to have code");
        let mut state = previous.clone();
        let pending = state
            .v0_mut()
            .pending
            .as_mut()
            .expect("expected a version that waits");
        pending.activates_at_ms = Some(self.time_ms);
        let poll_id = ContractPollSubject::VersionReady {
            version: pending.version,
            manifest_hash: pending.manifest_hash,
        }
        .poll_id(contract_id)
        .expect("expected the id of a poll");
        let poll = self
            .platform
            .drive
            .fetch_contract_poll(poll_id, None, &mut vec![], self.platform_version)
            .expect("expected to fetch a poll")
            .expect("expected the poll about the version");
        let operations = [
            SmartContractOperationType::SetPollDeadline {
                poll_id,
                poll: Box::new(poll),
                closes_at_ms: self.time_ms,
            },
            SmartContractOperationType::SetState {
                contract_id,
                previous: Some(Box::new(previous)),
                state: Box::new(state),
            },
        ];
        self.platform
            .drive
            .apply_drive_operations(
                operations
                    .map(DriveOperation::SmartContractOperation)
                    .to_vec(),
                true,
                &self.block_info(),
                None,
                self.platform_version,
            )
            .expect("expected to let a version activate");
        self.pass(0);
        assert!(self.state(contract_id).pending.is_none());
    }

    /// Calls the active version of a contract.
    pub fn call(
        &mut self,
        caller: &Account,
        contract_id: Identifier,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Receipt, Box<ConsensusError>> {
        let call = self.prepare_call(method, arguments);
        self.send_call(caller, contract_id, call)
    }

    /// A call without deposits and rights, for a test that wants to add some.
    pub fn prepare_call(&self, method: &str, arguments: Vec<Value>) -> ContractMethodCall {
        let limits = self.platform_version.system_limits.smart_contracts.as_ref();
        ContractMethodCall {
            method: method.to_string(),
            version: None,
            arguments: encode(&arguments)
                .expect("expected arguments to encode")
                .into(),
            deposits: vec![],
            rights: vec![],
            max_units: limits
                .expect("expected smart contracts to be active")
                .call
                .max_units,
            max_fee: MAX_FEE,
        }
    }

    /// Makes a call.
    pub fn send_call(
        &mut self,
        caller: &Account,
        contract_id: Identifier,
        call: ContractMethodCall,
    ) -> Result<Receipt, Box<ConsensusError>> {
        let nonce = self.contract_nonce(caller, contract_id);
        let transition = self.sign(caller, contract_id, SmartContractAction::Call(call));
        let (fee, messages_root) = self.execute(transition)?;
        let receipt_id = ContractInvocation::Transaction {
            identity_id: caller.id(),
            nonce,
        }
        .receipt_id(contract_id);
        let receipt = self
            .receipt(contract_id, receipt_id)
            .expect("expected the contract to keep the receipts of its calls");
        Ok(Receipt {
            receipt,
            fee,
            messages_root,
        })
    }

    /// Does something with a contract, signed by an account.
    pub fn act(
        &mut self,
        account: &Account,
        contract_id: Identifier,
        action: SmartContractAction,
    ) -> Result<Credits, Box<ConsensusError>> {
        let transition = self.sign(account, contract_id, action);
        self.send(transition)
    }

    /// Creates a document as a user does, which a predicate can refuse.
    pub fn create_document(
        &mut self,
        account: &Account,
        contract_id: Identifier,
        document_type: &str,
        properties: BTreeMap<String, PlatformValue>,
    ) -> Result<Identifier, Box<ConsensusError>> {
        let contract = self.contract(contract_id);
        let document_type = contract
            .document_type_for_name(document_type)
            .expect("expected the document type");
        let entropy = Identifier::random_with_rng(&mut self.rng).to_buffer();
        let document = document_type
            .create_document_from_data(
                properties.into(),
                account.id(),
                0,
                0,
                entropy,
                self.platform_version,
            )
            .expect("expected to make a document");
        let id = document.id();
        let create = block_on(
            BatchTransition::new_document_creation_transition_from_document(
                document,
                document_type,
                entropy,
                account.key(),
                self.contract_nonce(account, contract_id),
                0,
                None,
                &account.signer,
                self.platform_version,
                None,
            ),
        )
        .expect("expected to sign the creation of a document");
        self.send(create).map(|_| id)
    }

    /// Runs one transaction in the next block, and returns what it cost.
    pub fn send(&mut self, transition: StateTransition) -> Result<Credits, Box<ConsensusError>> {
        self.execute(transition).map(|(fee, _)| fee)
    }

    fn execute(
        &mut self,
        transition: StateTransition,
    ) -> Result<(Credits, Option<[u8; 32]>), Box<ConsensusError>> {
        let transition = transition
            .serialize_to_bytes()
            .expect("expected to serialize a transition");
        match self.run_block(&[transition]).pop() {
            Some(StateTransitionExecutionResult::SuccessfulExecution {
                fee_result,
                messages_root,
                ..
            }) => Ok((fee_result.total_base_fee(), messages_root)),
            Some(
                StateTransitionExecutionResult::PaidConsensusError { error, .. }
                | StateTransitionExecutionResult::UnpaidConsensusError(error),
            ) => Err(Box::new(error)),
            other => panic!("expected the transition to be executed, got {other:?}"),
        }
    }

    fn expect(&mut self, transition: StateTransition) {
        if let Err(error) = self.send(transition) {
            panic!("expected the network to accept a transition: {error}");
        }
    }

    /// Lets time pass, and runs a block without transactions. The jobs that are due run in it.
    pub fn pass(&mut self, duration_ms: u64) {
        self.time_ms += duration_ms;
        self.run_block(&[]);
    }

    fn run_block(&mut self, transitions: &[Vec<u8>]) -> Vec<StateTransitionExecutionResult> {
        self.time_ms += BLOCK_MS;
        run_block(&self.platform, transitions, &self.block_info())
    }

    fn block_info(&self) -> BlockInfo {
        BlockInfo {
            time_ms: self.time_ms,
            height: self.platform.state.load().last_committed_block_height() + 1,
            core_height: CORE_HEIGHT,
            epoch: Default::default(),
        }
    }

    fn sign(
        &self,
        account: &Account,
        contract_id: Identifier,
        action: SmartContractAction,
    ) -> StateTransition {
        block_on(SmartContractTransition::try_from_identity_with_signer(
            &account.identity,
            &KEY,
            contract_id,
            action,
            self.contract_nonce(account, contract_id),
            0,
            &account.signer,
            self.platform_version,
            None,
        ))
        .expect("expected to sign a transition about a contract")
    }

    fn contract_nonce(&self, account: &Account, contract_id: Identifier) -> IdentityNonce {
        let nonce = self
            .platform
            .drive
            .fetch_identity_contract_nonce(
                account.id().to_buffer(),
                contract_id.to_buffer(),
                true,
                None,
                self.platform_version,
            )
            .expect("expected to fetch a nonce");
        next(nonce)
    }

    /// The storage of the Platform, for everything this harness has no method for.
    pub fn drive(&self) -> &Drive {
        &self.platform.drive
    }

    /// The time of the last block, in milliseconds.
    pub fn time_ms(&self) -> u64 {
        self.time_ms
    }

    /// A data contract as it is stored.
    pub fn contract(&self, contract_id: Identifier) -> DataContract {
        self.platform
            .drive
            .fetch_contract(
                contract_id.to_buffer(),
                None,
                None,
                None,
                self.platform_version,
            )
            .unwrap()
            .expect("expected to fetch a contract")
            .expect("expected the contract to exist")
            .contract
            .clone()
    }

    /// Which versions a contract has, and what stops it.
    pub fn state(&self, contract_id: Identifier) -> ContractExecutionStateV0 {
        let ContractExecutionState::V0(state) = self
            .platform
            .drive
            .fetch_contract_execution_state(contract_id, None, &mut vec![], self.platform_version)
            .expect("expected to fetch the state of a contract")
            .expect("expected the contract to have code");
        state
    }

    /// The receipt of a call, also of one that failed.
    pub fn receipt(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
    ) -> Option<ContractReceipt> {
        self.platform
            .drive
            .fetch_contract_receipt(
                contract_id,
                receipt_id,
                None,
                &mut vec![],
                self.platform_version,
            )
            .expect("expected to fetch a receipt")
    }

    /// The documents of a type, in the order of their ids.
    pub fn documents(&self, contract_id: Identifier, document_type: &str) -> Vec<Document> {
        let contract = self.contract(contract_id);
        let document_type = contract
            .document_type_for_name(document_type)
            .expect("expected the document type");
        let query =
            drive::query::DriveDocumentQuery::all_items_query(&contract, document_type, None);
        self.platform
            .drive
            .query_documents(query, None, false, None, None)
            .expect("expected to query documents")
            .documents_owned()
    }

    /// How much of an asset a bucket of a contract holds.
    pub fn bucket(&self, contract_id: Identifier, bucket: &str, asset: Asset) -> u64 {
        match asset {
            Asset::Token(token_id) => {
                self.tokens(token_id.into(), token_holder_id(contract_id, bucket))
            }
            Asset::Credits => self
                .platform
                .drive
                .fetch_contract_bucket_credits(
                    contract_id,
                    bucket,
                    None,
                    &mut vec![],
                    self.platform_version,
                )
                .expect("expected to fetch the credits of a bucket"),
        }
    }

    /// How much of an asset an identity holds.
    pub fn balance(&self, identity_id: Identifier, asset: Asset) -> u64 {
        match asset {
            Asset::Token(token_id) => self.tokens(token_id.into(), identity_id),
            Asset::Credits => self
                .platform
                .drive
                .fetch_identity_balance(identity_id.to_buffer(), None, self.platform_version)
                .expect("expected to fetch a balance")
                .unwrap_or(0),
        }
    }

    fn tokens(&self, token_id: Identifier, holder_id: Identifier) -> u64 {
        self.platform
            .drive
            .fetch_identity_token_balance(
                token_id.to_buffer(),
                holder_id.to_buffer(),
                None,
                self.platform_version,
            )
            .expect("expected to fetch a token balance")
            .unwrap_or(0)
    }
}

fn next(nonce: Option<IdentityNonce>) -> IdentityNonce {
    (nonce.unwrap_or(0) & IDENTITY_NONCE_VALUE_FILTER) + 1
}
