//! The commands that talk to the network.
//!
//! Every answer is proved, and the keys the proofs are checked with come from a server the
//! network's operator runs.

use crate::local::Built;
use crate::print;
use anyhow::{anyhow, bail, ensure, Context, Result};
use clap::{Args, Subcommand};
use dash_contract_build::estimate::plan_upload;
use dash_contract_build::json::{decode_result, encode_arguments};
use dash_contract_build::{Package, KEY_VARIABLE};
use dash_sdk::dapi_client::{Address, AddressList};
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::masternode_vote_keys::put_masternode_vote;
use dash_sdk::platform::transition::smart_contract::ActOnSmartContract;
use dash_sdk::platform::Fetch;
use dash_sdk::{Error as SdkError, Sdk, SdkBuilder};
use dashvm::validation::{prepare_bundle, Profile, AVAILABLE_CAPABILITIES};
use dashvm::Runtime;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::{Network as CoreNetwork, PrivateKey, ProTxHash};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer as _;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::prelude::{DataContract, Identifier};
use dpp::smart_contract::action::{
    ContractCodeUpload, ContractDeployment, ContractMethodCall, SmartContractAction,
};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::smart_contract::outcome::SmartContractActionOutcome;
use dpp::smart_contract::poll::{ContractPollKind, ContractPollSubject};
use dpp::smart_contract::state::ContractExecutionState;
use dpp::smart_contract::version::ContractVersion;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
use serde_json::json;
use simple_signer::identity_key_signer::IdentityKeySigner;
use simple_signer::single_key_signer::SingleKeySigner;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;
use zeroize::Zeroizing;

/// How often a node is asked that may not know a contract yet that was created just now, and how
/// long that is given to change in between.
const ATTEMPTS: usize = 10;
const PAUSE: Duration = Duration::from_secs(2);

#[derive(Subcommand)]
pub enum Network {
    /// Creates the contract of a built package, or replaces the version of one that exists. What
    /// an interrupted deployment has done already is not done again
    Deploy {
        #[command(flatten)]
        connection: Connection,
        #[command(flatten)]
        signer: Signer,
        #[command(flatten)]
        built: Built,
        /// The contract to deploy to [default: a new one]
        #[arg(long, value_parser = parse_identifier)]
        contract: Option<Identifier>,
    },
    /// Calls a method and prints what it returned
    Call {
        #[command(flatten)]
        connection: Connection,
        #[command(flatten)]
        signer: Signer,
        #[command(flatten)]
        built: Built,
        /// The contract
        #[arg(value_parser = parse_identifier)]
        contract: Identifier,
        /// The method
        method: String,
        /// The arguments as JSON: a list, or an object with their names
        #[arg(default_value = "[]")]
        arguments: String,
        /// The most the call may cost, in credits
        #[arg(long, default_value_t = 1_000_000_000)]
        max_fee: Credits,
        /// The most computation units it may use [default: what the network allows]
        #[arg(long)]
        max_units: Option<u64>,
        /// The version to call [default: the active one]
        #[arg(long)]
        contract_version: Option<u32>,
        /// What to give the contract with the call: `credits=<amount>` or `<token id>=<amount>`
        #[arg(long = "deposit", value_parser = parse_deposit)]
        deposits: Vec<ContractAmount>,
    },
    /// Does anything else with a contract: cancels a waiting version or a job, changes the
    /// status of a version, deposits, or proposes that the network acts against it
    Act {
        #[command(flatten)]
        connection: Connection,
        #[command(flatten)]
        signer: Signer,
        /// The contract
        #[arg(value_parser = parse_identifier)]
        contract: Identifier,
        /// The action as JSON, like `{"$type": "cancelPendingVersion", "version": 2}`
        action: String,
    },
    /// Prints the versions of a contract, what stops it and what it holds
    Status {
        #[command(flatten)]
        connection: Connection,
        /// The contract
        #[arg(value_parser = parse_identifier)]
        contract: Identifier,
    },
    /// Reports for an evonode that it is ready to run the versions that wait for it. Every
    /// module is fetched, checked and compiled on this machine first, which should be the
    /// evonode
    Ready {
        #[command(flatten)]
        connection: Connection,
        /// The evonode, by its ProTxHash
        #[arg(long)]
        pro_tx_hash: ProTxHash,
        /// A file with its voting key as WIF or hex [default: the variable DASH_PRIVATE_KEY]
        #[arg(long)]
        key_file: Option<PathBuf>,
        /// Only for this contract [default: for all contracts with a waiting version]
        #[arg(long, value_parser = parse_identifier)]
        contract: Option<Identifier>,
    },
}

/// The network to talk to.
#[derive(Args)]
pub struct Connection {
    /// `mainnet`, `testnet`, `devnet-<name>` or `regtest`
    #[arg(long, env = "DASH_NETWORK", default_value = "testnet")]
    network: String,
    /// The nodes to ask, like `https://127.0.0.1:2443` [default: the evonodes of the network]
    #[arg(long = "dapi-address")]
    dapi_addresses: Vec<Address>,
    /// The server that knows the keys the proofs are checked with [default: that of the network]
    #[arg(long)]
    quorum_url: Option<String>,
}

/// The identity that signs.
#[derive(Args)]
pub struct Signer {
    /// The identity that signs and pays
    #[arg(long, env = "DASH_IDENTITY", value_parser = parse_identifier)]
    identity: Identifier,
    /// A file with one of its private keys, as hex or for ECDSA also as WIF [default: the
    /// variable DASH_PRIVATE_KEY]
    #[arg(long)]
    key_file: Option<PathBuf>,
}

/// An identity on a network.
struct Account {
    sdk: Sdk,
    identity: Identity,
    signer: IdentityKeySigner,
}

impl Connection {
    fn core_network(&self) -> Result<(CoreNetwork, Option<String>)> {
        Ok(match self.network.as_str() {
            "mainnet" => (CoreNetwork::Mainnet, None),
            "testnet" => (CoreNetwork::Testnet, None),
            "regtest" => (CoreNetwork::Regtest, None),
            other => match other.strip_prefix("devnet-") {
                Some(name) => (CoreNetwork::Devnet, Some(name.to_string())),
                None => bail!("there is no network {other}"),
            },
        })
    }

    async fn connect(&self) -> Result<Sdk> {
        let (network, devnet) = self.core_network()?;
        let cache = NonZeroUsize::new(100).context("a cache has a size")?;
        let provider = match &self.quorum_url {
            Some(url) => TrustedHttpContextProvider::new_with_url(network, url.clone(), cache),
            None => TrustedHttpContextProvider::new(network, devnet, cache),
        }?;
        let addresses: AddressList = if self.dapi_addresses.is_empty() {
            provider
                .fetch_masternode_addresses()
                .await?
                .into_iter()
                .map(|url| Ok(url.to_string().parse()?))
                .collect::<Result<_>>()?
        } else {
            self.dapi_addresses.iter().cloned().collect()
        };
        Ok(SdkBuilder::new(addresses)
            .with_network(network)
            .with_context_provider(provider)
            .build()?)
    }
}

fn private_key(file: Option<&PathBuf>) -> Result<Zeroizing<String>> {
    Ok(Zeroizing::new(match file {
        Some(file) => std::fs::read_to_string(file)
            .with_context(|| format!("{} cannot be read", file.display()))?,
        None => std::env::var(KEY_VARIABLE)
            .map_err(|_| anyhow!("set {KEY_VARIABLE}, or name a file with --key-file"))?,
    }))
}

/// A signer for the keys of an identity that a private key belongs to, whatever their type.
fn identity_signer(
    identity: &Identity,
    private_key: &str,
    network: CoreNetwork,
) -> Result<IdentityKeySigner> {
    let private_key = Zeroizing::new(match hex::decode(private_key.trim()) {
        Ok(bytes) => bytes,
        Err(_) => PrivateKey::from_wif(private_key.trim())
            .map_err(|_| anyhow!("the private key is neither hex nor WIF"))?
            .to_bytes(),
    });
    let mut signer = IdentityKeySigner::default();
    for key in identity.public_keys().values() {
        // Fails for the keys the private key is not of.
        let _ = signer.add_identity_key(key, private_key.clone(), network);
    }
    ensure!(
        !signer.is_empty(),
        "the private key is of no key of the identity {}",
        identity.id()
    );
    Ok(signer)
}

impl Signer {
    async fn account(&self, connection: &Connection) -> Result<Account> {
        let private_key = private_key(self.key_file.as_ref())?;
        let sdk = connection.connect().await?;
        let identity = Identity::fetch(&sdk, self.identity)
            .await?
            .with_context(|| format!("there is no identity {}", self.identity))?;
        let signer = identity_signer(&identity, &private_key, connection.core_network()?.0)?;
        Ok(Account {
            sdk,
            identity,
            signer,
        })
    }
}

impl Account {
    async fn act(
        &self,
        contract_id: Identifier,
        action: SmartContractAction,
    ) -> Result<SmartContractActionOutcome> {
        let result = self
            .identity
            .act_on_smart_contract(
                &self.sdk,
                contract_id,
                action,
                None,
                self.signer.clone(),
                None,
            )
            .await?;
        Ok(result.outcome)
    }

    /// The key that signs changes of data contracts.
    fn contract_key(&self) -> Result<&IdentityPublicKey> {
        deployment_key(&self.identity, &self.signer)
    }

    /// Creates the contract of a package. Its id is known, and printed, before that is asked for:
    /// if the answer gets lost, the contract may exist all the same.
    async fn create_contract(&self, package: &Package) -> Result<Identifier> {
        let key = self.contract_key()?.id();
        let version = self.sdk.version();
        let nonce = self
            .sdk
            .get_identity_nonce(self.identity.id(), true, None)
            .await?;
        let contract = package.new_contract(self.identity.id(), nonce, version)?;
        require_changeable(&contract)?;
        let contract_id = contract.id();
        eprintln!("creating the contract {contract_id}");
        let create = DataContractCreateTransition::new_from_data_contract(
            contract,
            nonce,
            &self.identity.clone().into_partial_identity_info(),
            key,
            &self.signer,
            version,
            None,
        )
        .await?;
        let created: Result<DataContract, _> = create.broadcast_and_wait(&self.sdk, None).await;
        created.with_context(|| {
            format!(
                "if the contract was created all the same, go on with `--contract {contract_id}`"
            )
        })?;
        Ok(contract_id)
    }

    async fn update_contract(&self, package: &Package, contract_id: Identifier) -> Result<()> {
        let version = self.sdk.version();
        let current = DataContract::fetch(&self.sdk, contract_id)
            .await?
            .with_context(|| format!("there is no contract {contract_id}"))?;
        require_changeable(&current)?;
        let Some(updated) = package.updated_contract(&current, version)? else {
            return Ok(());
        };
        let nonce = self
            .sdk
            .get_identity_contract_nonce(self.identity.id(), contract_id, true, None)
            .await?;
        let update = DataContractUpdateTransition::new_from_data_contract(
            updated,
            &self.identity.clone().into_partial_identity_info(),
            self.contract_key()?.id(),
            nonce,
            0,
            &self.signer,
            version,
            None,
        )
        .await?;
        // The proof shows the contract as it is now, not which update made it so.
        let updated: DataContract = update
            .broadcast_and_wait_for_affected_state(&self.sdk, None)
            .await?;
        eprintln!("updated the data contract to version {}", updated.version());
        Ok(())
    }

    async fn deploy(&self, package: &Package, contract_id: Identifier) -> Result<()> {
        if let Some(state) = self.sdk.contract_execution_state(contract_id).await? {
            let pending = state.v0().pending.as_ref();
            if pending.is_some_and(|pending| pending.manifest_hash == package.manifest_hash.into())
            {
                eprintln!("this version waits for the evonodes already");
                return print(&state);
            }
            let active = match state.v0().active_version {
                Some(number) => version(&self.sdk, contract_id, number).await?,
                None => None,
            };
            if active.is_some_and(|version| *version.manifest() == package.manifest) {
                eprintln!("this version is active already");
                return print(&state);
            }
        }
        let hashes: Vec<Bytes32> = package
            .modules
            .values()
            .map(|module| module.hash.into())
            .collect();
        let stored: BTreeSet<_> = self
            .sdk
            .contract_modules(contract_id, hashes)
            .await?
            .into_iter()
            .filter(|(_, code)| code.is_some())
            .map(|(hash, _)| hash.to_buffer())
            .collect();
        let plan = plan_upload(package, &stored, self.sdk.version())?;
        for modules in plan.stored {
            let count = modules.len();
            let store = SmartContractAction::StoreCode(ContractCodeUpload { modules });
            once_known(PAUSE, || self.act(contract_id, store.clone())).await?;
            eprintln!("stored {count} modules");
        }
        let deploy = SmartContractAction::Deploy(ContractDeployment {
            manifest: package.manifest.clone(),
            modules: plan.deployed,
        });
        let outcome = once_known(PAUSE, || self.act(contract_id, deploy.clone())).await?;
        eprintln!("the version activates once the evonodes are ready to run it");
        print(&json!({ "contractId": contract_id, "outcome": outcome }))
    }
}

/// The key that signs a data contract and can also sign its code, which a HIGH key cannot. A
/// contract that such a key registered would be paid for and left without code.
fn deployment_key<'a>(
    identity: &'a Identity,
    signer: &IdentityKeySigner,
) -> Result<&'a IdentityPublicKey> {
    identity
        .public_keys()
        .values()
        .find(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && key.security_level() == SecurityLevel::CRITICAL
                && key.contract_bounds().is_none()
                && !key.is_disabled()
                && signer.can_sign_with(key)
        })
        .context(
            "deploying takes a CRITICAL authentication key of the identity, and the private \
             key is of none",
        )
}

/// Tries again while the node that is asked does not know the contract. One that is a block behind
/// the others refuses what comes next, before anything is paid for.
async fn once_known<T, P>(pause: Duration, attempt: impl Fn() -> P) -> Result<T>
where
    P: Future<Output = Result<T>>,
{
    for _ in 1..ATTEMPTS {
        match attempt().await {
            Err(error) if names_unknown_contract(&error) => tokio::time::sleep(pause).await,
            result => return result,
        }
    }
    attempt().await
}

fn names_unknown_contract(error: &anyhow::Error) -> bool {
    let refusal = error
        .downcast_ref::<SdkError>()
        .and_then(SdkError::consensus_error);
    matches!(
        refusal,
        Some(ConsensusError::BasicError(
            BasicError::DataContractNotPresentError(_)
        ))
    )
}

/// Platform charges for refusing this, and for the contract that was made for it.
fn require_changeable(contract: &DataContract) -> Result<()> {
    ensure!(
        !contract.config().readonly(),
        "a contract whose configuration says `readonly` can not have code"
    );
    Ok(())
}

impl Network {
    pub async fn run(self) -> Result<()> {
        match self {
            Self::Deploy {
                connection,
                signer,
                built,
                contract,
            } => {
                let package = built.read()?;
                let account = signer.account(&connection).await?;
                // Before anything is paid for.
                plan_upload(&package, &BTreeSet::new(), account.sdk.version())?;
                let contract_id = match contract {
                    Some(contract_id) => {
                        account.update_contract(&package, contract_id).await?;
                        contract_id
                    }
                    None => account.create_contract(&package).await?,
                };
                account
                    .deploy(&package, contract_id)
                    .await
                    .with_context(|| format!("to go on, add `--contract {contract_id}`"))
            }
            Self::Call {
                connection,
                signer,
                built,
                contract,
                method,
                arguments,
                max_fee,
                max_units,
                contract_version,
                deposits,
            } => {
                let package = built.read()?;
                let entry = package
                    .interface
                    .callable()
                    .find(|entry| entry.name == method)
                    .with_context(|| format!("the package has no method {method}"))?;
                let arguments =
                    serde_json::from_str(&arguments).context("the arguments are no JSON")?;
                let arguments = encode_arguments(entry, arguments)?;
                let account = signer.account(&connection).await?;
                let limits = account.sdk.version().system_limits.smart_contracts.as_ref();
                let max_units = max_units
                    .or(limits.map(|limits| limits.call.max_units))
                    .context("the network has no smart contracts yet")?;
                let call = SmartContractAction::Call(ContractMethodCall {
                    method,
                    version: contract_version,
                    arguments: arguments.into(),
                    deposits,
                    rights: vec![],
                    max_units,
                    max_fee,
                });
                let outcome = account.act(contract, call).await?;
                let returned = match &outcome {
                    SmartContractActionOutcome::Called {
                        receipt: Some(receipt),
                        ..
                    } => receipt.returned_bytes().and_then(|bytes| {
                        decode_result(entry, bytes)
                            .inspect_err(|error| {
                                eprintln!("warning: the package is not of this contract: {error}")
                            })
                            .ok()
                    }),
                    _ => None,
                };
                print(&json!({ "returned": returned, "outcome": outcome }))
            }
            Self::Act {
                connection,
                signer,
                contract,
                action,
            } => {
                let action: SmartContractAction =
                    serde_json::from_str(&action).context("this is no action")?;
                let account = signer.account(&connection).await?;
                print(&account.act(contract, action).await?)
            }
            Self::Status {
                connection,
                contract,
            } => status(&connection.connect().await?, contract).await,
            Self::Ready {
                connection,
                pro_tx_hash,
                key_file,
                contract,
            } => {
                let private_key = private_key(key_file.as_ref())?;
                let network = connection.core_network()?.0;
                let signer = SingleKeySigner::from_string(private_key.trim(), network)
                    .map_err(|error| anyhow!(error))?;
                let sdk = connection.connect().await?;
                Evonode {
                    sdk,
                    pro_tx_hash,
                    signer,
                }
                .report(contract)
                .await
            }
        }
    }
}

async fn status(sdk: &Sdk, contract_id: Identifier) -> Result<()> {
    let Some(state) = sdk.contract_execution_state(contract_id).await? else {
        bail!("{contract_id} has no code, or there is no such contract");
    };
    let versions = every_page(|last| sdk.contract_versions(contract_id, last, None)).await?;
    let versions: Vec<_> = versions
        .into_iter()
        .map(|(number, version)| {
            let version = version.v0();
            json!({
                "version": number,
                "deployedAtMs": version.deployed_at_ms,
                "activatedAtMs": version.activated_at_ms,
                "deprecated": version.deprecated,
                "unsupportedFromMs": version.unsupported_from_ms,
                "modules": version.manifest.modules(),
                "methods": version
                    .manifest
                    .methods()
                    .iter()
                    .map(|method| &method.name)
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let poll = match waiting(&state) {
        Some(subject) => {
            let poll_id = subject.poll_id(contract_id)?;
            sdk.contract_polls(vec![poll_id])
                .await?
                .remove(&poll_id)
                .flatten()
        }
        None => None,
    };
    let credits = every_page(|last| async move {
        let buckets = sdk.contract_bucket_names(contract_id, last, None).await?;
        if buckets.is_empty() {
            return Ok(BTreeMap::new());
        }
        sdk.contract_bucket_credits(contract_id, buckets).await
    })
    .await?;
    let jobs = every_page(|last| sdk.contract_jobs(contract_id, last, None)).await?;
    print(&json!({
        "state": state,
        "versions": versions,
        "readyPoll": poll,
        "credits": credits,
        "jobs": jobs,
    }))
}

/// Everything a query answers in pages, each of which starts after the last key of the one before.
async fn every_page<K: Clone + Ord, V, P>(page: impl Fn(Option<K>) -> P) -> Result<BTreeMap<K, V>>
where
    P: Future<Output = Result<BTreeMap<K, V>, dash_sdk::Error>>,
{
    let mut all = BTreeMap::new();
    loop {
        let more = page(all.last_key_value().map(|(key, _): (&K, &V)| key.clone())).await?;
        if more.is_empty() {
            return Ok(all);
        }
        all.extend(more);
    }
}

async fn version(
    sdk: &Sdk,
    contract_id: Identifier,
    number: u32,
) -> Result<Option<ContractVersion>> {
    let before = number.checked_sub(1);
    let mut versions = sdk.contract_versions(contract_id, before, Some(1)).await?;
    Ok(versions.remove(&number))
}

/// What the evonodes are asked about a contract with a waiting version.
fn waiting(state: &ContractExecutionState) -> Option<ContractPollSubject> {
    let pending = state.v0().pending.as_ref()?;
    pending
        .activates_at_ms
        .is_none()
        .then_some(ContractPollSubject::VersionReady {
            version: pending.version,
            manifest_hash: pending.manifest_hash,
        })
}

struct Evonode {
    sdk: Sdk,
    pro_tx_hash: ProTxHash,
    signer: SingleKeySigner,
}

impl Evonode {
    /// Votes in the polls of all waiting versions, or in that of one contract.
    async fn report(&self, contract_id: Option<Identifier>) -> Result<()> {
        let contracts = match contract_id {
            Some(contract_id) => BTreeSet::from([contract_id]),
            None => self.contracts_with_waiting_version().await?,
        };
        let mut reported = vec![];
        let mut failed = vec![];
        for contract_id in contracts {
            match self.vote(contract_id).await {
                Ok(true) => reported.push(contract_id),
                Ok(false) => {}
                Err(error) => {
                    eprintln!("{contract_id}: {error:#}");
                    failed.push(contract_id);
                }
            }
        }
        print(&json!({ "reported": reported, "failed": failed }))?;
        ensure!(
            failed.is_empty(),
            "not every waiting version could be reported"
        );
        Ok(())
    }

    /// Votes for the waiting version of a contract, if there is one and this evonode has not
    /// done so.
    async fn vote(&self, contract_id: Identifier) -> Result<bool> {
        let Some(state) = self.sdk.contract_execution_state(contract_id).await? else {
            return Ok(false);
        };
        let Some(subject) = waiting(&state) else {
            return Ok(false);
        };
        let poll_id = subject.poll_id(contract_id)?;
        let evonode = Identifier::new(self.pro_tx_hash.to_byte_array());
        let vote = self.sdk.contract_poll_vote(poll_id, evonode).await?;
        if vote.is_some_and(|vote| vote.in_favour()) {
            return Ok(false);
        }
        self.prepare(contract_id, &subject).await?;
        let vote = self.sdk.contract_vote(contract_id, &subject, true).await?;
        let key = self.signer.private_key().public_key();
        put_masternode_vote(
            &self.sdk,
            &vote,
            self.pro_tx_hash,
            &key.pubkey_hash().to_byte_array(),
            &self.signer,
            None,
        )
        .await
        .map_err(|failure| anyhow!("the vote is refused: {failure:?}"))?;
        Ok(true)
    }

    async fn contracts_with_waiting_version(&self) -> Result<BTreeSet<Identifier>> {
        let mut contracts = BTreeSet::new();
        let mut last = None;
        loop {
            let polls = self
                .sdk
                .open_contract_polls(ContractPollKind::VersionReady, last, None)
                .await?;
            let Some(poll) = polls.last() else {
                return Ok(contracts);
            };
            last = Some(*poll);
            let ids = polls.iter().map(|poll| poll.poll_id).collect();
            let polls = self.sdk.contract_polls(ids).await?;
            contracts.extend(
                polls
                    .into_values()
                    .flatten()
                    .map(|poll| poll.v0().contract_id),
            );
        }
    }

    /// Checks and compiles a version as a node does.
    async fn prepare(&self, contract_id: Identifier, subject: &ContractPollSubject) -> Result<()> {
        let ContractPollSubject::VersionReady { version, .. } = subject else {
            bail!("the poll is about no version");
        };
        let version = self::version(&self.sdk, contract_id, *version)
            .await?
            .with_context(|| format!("there is no version {version}"))?;
        let manifest = version.manifest();
        let hashes: Vec<Bytes32> = manifest
            .modules()
            .iter()
            .map(|module| module.code_hash.into())
            .collect();
        let modules: BTreeMap<_, BinaryData> = self
            .sdk
            .contract_modules(contract_id, hashes)
            .await?
            .into_iter()
            .filter_map(|(hash, code)| Some((hash.to_buffer(), code?)))
            .collect();
        ensure!(!modules.is_empty(), "the contract stores no module");

        let profile =
            Profile::of(self.sdk.version()).context("the network has no smart contracts yet")?;
        let code = modules
            .iter()
            .map(|(hash, code)| (*hash, code.as_slice()))
            .collect();
        let bundle = prepare_bundle(manifest, &code, &profile, &AVAILABLE_CAPABILITIES)?;
        let runtime = Runtime::new()?;
        for module in bundle.modules.values() {
            runtime.compile(module)?;
        }
        Ok(())
    }
}

fn parse_identifier(text: &str) -> Result<Identifier> {
    Ok(Identifier::from_string(text, Encoding::Base58)?)
}

fn parse_deposit(text: &str) -> Result<ContractAmount> {
    let (asset, amount) = text
        .split_once('=')
        .context("expected `credits=<amount>` or `<token id>=<amount>`")?;
    let asset = match asset {
        "credits" => ContractAsset::Credits,
        token => ContractAsset::Token {
            token_id: parse_identifier(token)?,
        },
    };
    Ok(ContractAmount {
        asset,
        amount: amount.parse()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::consensus::basic::document::DataContractNotPresentError;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use std::cell::Cell;
    use std::ops::Bound;

    #[tokio::test]
    async fn should_follow_a_query_to_its_last_page() {
        for entries in [0, 1, 100, 250] {
            let stored: BTreeMap<u32, u32> = (0..entries).map(|key| (key, key + 1)).collect();
            let page = |last: Option<u32>| {
                let start = last.map_or(Bound::Unbounded, Bound::Excluded);
                let page = stored.range((start, Bound::Unbounded)).take(100);
                std::future::ready(Ok(page.map(|(key, value)| (*key, *value)).collect()))
            };
            assert_eq!(every_page(page).await.expect("expected pages"), stored);
        }
    }

    #[tokio::test]
    async fn should_try_again_only_while_a_node_does_not_know_the_contract() {
        let unknown = || {
            let error = DataContractNotPresentError::new(Identifier::default());
            anyhow::Error::from(SdkError::from(ConsensusError::from(error)))
        };
        let other = || anyhow!("no node answers");
        for (failures, error, expected) in [
            (3, &unknown as &dyn Fn() -> anyhow::Error, (true, 4)),
            (ATTEMPTS, &unknown, (false, ATTEMPTS)),
            (1, &other, (false, 1)),
        ] {
            let attempts = Cell::new(0);
            let result = once_known(Duration::ZERO, || {
                attempts.set(attempts.get() + 1);
                let failed = attempts.get() <= failures;
                std::future::ready(if failed { Err(error()) } else { Ok(()) })
            })
            .await;
            assert_eq!((result.is_ok(), attempts.get()), expected);
        }
    }

    #[test]
    fn should_sign_for_the_key_the_private_key_belongs_to() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(7);
        let keys: Vec<_> = [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44]
            .into_iter()
            .zip(0..)
            .map(|(key_type, id)| {
                IdentityPublicKey::random_key_with_known_attributes(
                    id,
                    &mut rng,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::CRITICAL,
                    key_type,
                    None,
                    platform_version,
                )
                .expect("expected a key")
            })
            .collect();
        let public_keys = keys.iter().map(|(key, _)| (key.id(), key.clone()));
        let identity = Identity::new_with_id_and_keys(
            Identifier::default(),
            public_keys.collect(),
            platform_version,
        )
        .expect("expected an identity");

        let network = CoreNetwork::Testnet;
        for (own, private_key) in &keys {
            let private_key = format!("{}\n", hex::encode(private_key));
            let signer =
                identity_signer(&identity, &private_key, network).expect("expected a signer");
            for (key, _) in &keys {
                assert_eq!(signer.can_sign_with(key), key == own);
            }
        }
        for unknown in [hex::encode([3; 32]), "no key".to_string()] {
            assert!(identity_signer(&identity, &unknown, network).is_err());
        }
    }

    /// A HIGH key registers a data contract, and cannot store or deploy its code.
    #[test]
    fn should_not_deploy_with_a_key_that_cannot_sign_the_code() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(11);
        let keys: Vec<_> = [SecurityLevel::HIGH, SecurityLevel::CRITICAL]
            .into_iter()
            .zip(0..)
            .map(|(level, id)| {
                IdentityPublicKey::random_key_with_known_attributes(
                    id,
                    &mut rng,
                    Purpose::AUTHENTICATION,
                    level,
                    KeyType::ECDSA_SECP256K1,
                    None,
                    platform_version,
                )
                .expect("expected a key")
            })
            .collect();
        let public_keys = keys.iter().map(|(key, _)| (key.id(), key.clone()));
        let identity = Identity::new_with_id_and_keys(
            Identifier::default(),
            public_keys.collect(),
            platform_version,
        )
        .expect("expected an identity");
        let signer_of = |private_key: &[u8]| {
            identity_signer(&identity, &hex::encode(private_key), CoreNetwork::Testnet)
                .expect("expected a signer")
        };
        let [(_, high), (critical_key, critical)] = &keys[..] else {
            unreachable!("two keys were made");
        };

        let error = deployment_key(&identity, &signer_of(high))
            .expect_err("expected a HIGH key to be refused before anything is paid for");
        assert!(error.to_string().contains("CRITICAL"), "{error}");
        assert_eq!(
            deployment_key(&identity, &signer_of(critical)).expect("expected a key"),
            critical_key
        );
    }
}
