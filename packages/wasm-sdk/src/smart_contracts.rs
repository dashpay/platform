//! Contracts with code (protocol version 17): what a node can be asked about them
//! (`getContractExecution`), calling and managing them (`smartContractCall`,
//! `smartContractAct`), and the vote of an evonode in a poll about one (`contractVote`).

use crate::queries::voting::yes_no::set;
use crate::sdk::WasmSdk;
use crate::settings::PutSettingsInput;
use crate::state_transitions::identity::MasternodeVoteSigning;
use crate::{ProofMetadataResponseWasm, WasmSdkError};
use dash_sdk::dpp::identity::{Identity, IdentityPublicKey};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::Identifier;
use dash_sdk::dpp::smart_contract::holder::token_holder_id;
use dash_sdk::dpp::smart_contract::poll::ContractPollSubject;
use dash_sdk::dpp::smart_contract::value::from_contract_value;
use dash_sdk::platform::smart_contracts::{SmartContractQuery, SmartContractQueryResult};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::smart_contract::{ActOnSmartContract, ContractCall};
use dash_sdk::platform::Fetch;
use js_sys::Object;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::error::WasmDppError;
use wasm_dpp2::identifier::{IdentifierLikeJs, IdentifierWasm};
use wasm_dpp2::identity::{IdentityPublicKeyWasm, IdentityWasm};
use wasm_dpp2::smart_contract::values::{
    contract_arguments_from_js, contract_input_from_js, contract_output_to_js, contract_value_to_js,
};
use wasm_dpp2::utils::{try_from_options_optional, try_from_options_with};
use wasm_dpp2::{IdentitySignerWasm, VoteWasm};

#[wasm_bindgen(typescript_custom_section)]
const SMART_CONTRACTS_TS: &'static str = r#"
/** What a node can be asked about contracts with code. A page has 100 entries by default. */
export type SmartContractQuery =
  /** Which versions run and wait, and whether the code may run at all. */
  | { $type: 'state'; contractId: IdentifierLike }
  /** The versions, by number. */
  | { $type: 'versions'; contractId: IdentifierLike; startAfter?: number; limit?: number }
  /** The modules with these hashes, whichever contracts use them, by hash in base64. */
  | { $type: 'modules'; codeHashes: Array<Uint8Array | string> }
  /** The credits in these buckets. */
  | { $type: 'credits'; contractId: IdentifierLike; buckets: string[] }
  /** The names of the buckets credits were put in. */
  | { $type: 'buckets'; contractId: IdentifierLike; startAfter?: string; limit?: number }
  /** These receipts, by id. */
  | { $type: 'receipts'; contractId: IdentifierLike; receiptIds: IdentifierLike[] }
  /** The scheduled calls, by id. */
  | { $type: 'jobs'; contractId: IdentifierLike; startAfter?: IdentifierLike; limit?: number }
  /** One scheduled call. */
  | { $type: 'job'; contractId: IdentifierLike; jobId: IdentifierLike }
  /** These polls, by id. */
  | { $type: 'polls'; pollIds: IdentifierLike[] }
  /** The open polls of a kind, those with the fewest votes in favour first. */
  | {
      $type: 'openPolls';
      kind: 'versionReady' | 'networkAction';
      startAfter?: OpenContractPoll;
      limit?: number;
    }
  /** The votes in an open poll, by the evonode's ProTxHash. */
  | { $type: 'pollVotes'; pollId: IdentifierLike; startAfter?: IdentifierLike; limit?: number }
  /** The vote of one evonode in an open poll. */
  | { $type: 'pollVote'; pollId: IdentifierLike; proTxHash: IdentifierLike };

/** An open poll about a contract, as the list of open polls has it. */
export interface OpenContractPoll {
  inFavour: number;
  pollId: string;
}

/** The answer to each question of a `SmartContractQuery`. */
export interface SmartContractAnswers {
  /** `undefined` for a contract without code, and for one that does not exist. */
  state: ContractExecutionState | undefined;
  versions: Record<number, ContractVersion>;
  modules: Record<string, Uint8Array | undefined>;
  credits: Record<string, bigint>;
  buckets: string[];
  /** `undefined` for a receipt that was never written or is no longer kept. */
  receipts: Record<string, ContractReceipt | undefined>;
  jobs: Record<string, ContractJob>;
  job: ContractJob | undefined;
  polls: Record<string, ContractPoll | undefined>;
  openPolls: OpenContractPoll[];
  pollVotes: Record<string, StoredContractVote>;
  pollVote: StoredContractVote | undefined;
}

export type SmartContractAnswer = SmartContractAnswers[keyof SmartContractAnswers];

/** Who acts on a contract, and how the transition is sent. */
export interface SmartContractSigning {
  /** The identity that signs and pays. */
  identity: Identity;
  /**
   * The key that signs. By default a critical authentication key the signer holds, or for a
   * call that hands the contract nothing a high one, if the signer holds one. A key bound to the
   * contract signs a call that hands over no token, if the signer holds no other.
   */
  identityKey?: IdentityPublicKey;
  signer: IdentitySigner;
  settings?: PutSettings;
}

export interface SmartContractActOptions extends SmartContractSigning {
  contractId: IdentifierLike;
  action: SmartContractAction;
}

/** What a call may do and cost. */
export interface ContractCallOptions extends SmartContractSigning {
  /** The most the call may cost in credits, beside its deposits. The identity must hold it. */
  maxFee: bigint | number;
  /** The most computation units it may use. By default as many as the network allows. */
  maxUnits?: bigint | number;
  /** The version to call, while it is supported. By default the active one. */
  version?: number;
  /** What is given to the contract with the call. */
  deposits?: ContractAmount<ContractInput>[];
  /** What the contract may take from the identity. */
  rights?: ContractRight<ContractInput>[];
}

export interface SmartContractCallOptions extends ContractCallOptions {
  contractId: IdentifierLike;
  method: string;
  /**
   * The arguments, in the order the method takes them. An identifier is an `Identifier` or
   * `{ $identifier: '<base58>' }`, as a string is a text, and `{ $float: 1 }` is a float, as a
   * whole number is an integer.
   */
  arguments?: unknown[];
}

/** What a call that succeeded left. */
export interface ContractCallReceipt<T = unknown> {
  /**
   * What the method returned: identifiers in base58, bytes as Uint8Array and every integer as
   * bigint. `undefined` when no receipt tells, as the contract keeps none or the value is too
   * long for one.
   */
  returned: T | undefined;
  receiptId: string;
  receipt: ContractReceipt | undefined;
}

/** An evonode's vote in a poll about a contract. */
export interface ContractVoteOptions {
  /** The evonode's ProTxHash, in ProTxHash order. */
  masternodeProTxHash: IdentifierLike;
  contractId: IdentifierLike;
  /** What the poll is about, as the poll states it. */
  subject: ContractPollSubject<ContractInput>;
  /** true votes in favour, false withdraws the evonode's vote. */
  inFavour: boolean;
  /** The evonode's voting public key. */
  votingKey: IdentityPublicKey;
  /** Signer containing the private key of the voting key. */
  signer: IdentitySigner;
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "SmartContractQuery")]
    pub type SmartContractQueryJs;

    #[wasm_bindgen(typescript_type = "SmartContractActOptions")]
    pub type SmartContractActOptionsJs;

    #[wasm_bindgen(typescript_type = "SmartContractCallOptions")]
    pub type SmartContractCallOptionsJs;

    #[wasm_bindgen(typescript_type = "ContractVoteOptions")]
    pub type ContractVoteOptionsJs;
}

/// The `identity`, `identityKey`, `signer` and `settings` of an action's options, and the
/// contract it is about.
struct Signing {
    contract_id: Identifier,
    identity: Identity,
    key: Option<IdentityPublicKey>,
    signer: IdentitySignerWasm,
    settings: Option<PutSettings>,
}

impl Signing {
    fn from_options(options: &JsValue) -> Result<Self, WasmSdkError> {
        Ok(Self {
            contract_id: IdentifierWasm::try_from_options(options, "contractId")?.into(),
            identity: IdentityWasm::try_from_options(options, "identity")?.into(),
            key: IdentityPublicKeyWasm::try_from_optional_options(options, "identityKey")?
                .map(Into::into),
            signer: IdentitySignerWasm::try_from_options(options, "signer")?,
            settings: try_from_options_optional::<PutSettingsInput>(options, "settings")?
                .map(Into::into),
        })
    }
}

/// The part of the options that is the call itself.
fn call_from_options(options: &JsValue) -> Result<ContractCall, WasmSdkError> {
    let option = |name: &str| {
        js_sys::Reflect::get(options, &name.into())
            .map_err(|_| WasmSdkError::invalid_argument("Options object is required"))
    };
    let call = Object::new();
    for name in [
        "method", "version", "deposits", "rights", "maxUnits", "maxFee",
    ] {
        set(&call, name, option(name)?)?;
    }
    let mut call: ContractCall = contract_input_from_js(&call)?;
    call.arguments = contract_arguments_from_js(&option("arguments")?)?;
    Ok(call)
}

#[wasm_bindgen]
impl WasmSdk {
    /// Asks a node about contracts with code. The answer is proved, and its type is that of
    /// `SmartContractAnswers` under the `$type` of the question.
    ///
    /// # Example
    /// ```javascript
    /// const state = await sdk.getContractExecution({ $type: 'state', contractId });
    /// if (state?.activeVersion !== undefined) console.log('the contract can be called');
    /// ```
    #[wasm_bindgen(
        js_name = "getContractExecution",
        unchecked_return_type = "SmartContractAnswer"
    )]
    pub async fn get_contract_execution(
        &self,
        query: SmartContractQueryJs,
    ) -> Result<JsValue, WasmSdkError> {
        let query: SmartContractQuery = contract_input_from_js(&query.into())?;
        let answer = SmartContractQueryResult::fetch(self.as_ref(), query)
            .await?
            .ok_or_else(|| WasmSdkError::generic("the query has no answer"))?;
        Ok(contract_output_to_js(&answer)?)
    }

    /// Asks a node about contracts with code, and returns the proof and metadata with the
    /// answer.
    #[wasm_bindgen(
        js_name = "getContractExecutionWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<SmartContractAnswer>"
    )]
    pub async fn get_contract_execution_with_proof_info(
        &self,
        query: SmartContractQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query: SmartContractQuery = contract_input_from_js(&query.into())?;
        let (answer, metadata, proof) =
            SmartContractQueryResult::fetch_with_metadata_and_proof(self.as_ref(), query, None)
                .await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            contract_output_to_js(&answer)?,
            metadata,
            proof,
        ))
    }

    /// Calls a method of a contract and waits for the proof of what it did. A call that fails
    /// in the contract is an error, and is charged for.
    ///
    /// @param options - The identity and signer, the contract, the method with its arguments,
    /// and the most the call may cost
    /// @returns What the method returned, with the receipt of the call
    #[wasm_bindgen(
        js_name = "smartContractCall",
        unchecked_return_type = "ContractCallReceipt"
    )]
    pub async fn smart_contract_call(
        &self,
        options: SmartContractCallOptionsJs,
    ) -> Result<JsValue, WasmSdkError> {
        let signing = Signing::from_options(&options)?;
        let call = call_from_options(&options)?;
        let result = signing
            .identity
            .call_smart_contract(
                self.inner_sdk(),
                signing.contract_id,
                call,
                signing.key.as_ref(),
                signing.signer,
                signing.settings,
            )
            .await?;

        let receipt = Object::new();
        let returned = match result.returned {
            Some(value) => contract_value_to_js(&from_contract_value(value))?,
            None => JsValue::UNDEFINED,
        };
        set(&receipt, "returned", returned)?;
        set(
            &receipt,
            "receiptId",
            IdentifierWasm::from(result.receipt_id).to_base58().into(),
        )?;
        set(&receipt, "receipt", contract_output_to_js(&result.receipt)?)?;
        Ok(receipt.into())
    }

    /// Does anything an identity can do with a contract that has code: stores its code,
    /// deploys and manages its versions, cancels its jobs, gives it something, or proposes that
    /// the network acts against it. `smartContractCall` calls it.
    ///
    /// @param options - The identity and signer, the contract and the action
    /// @returns What the action left, as Platform proved it
    #[wasm_bindgen(
        js_name = "smartContractAct",
        unchecked_return_type = "SmartContractActionOutcome"
    )]
    pub async fn smart_contract_act(
        &self,
        options: SmartContractActOptionsJs,
    ) -> Result<JsValue, WasmSdkError> {
        let signing = Signing::from_options(&options)?;
        let action = try_from_options_with(&options, "action", contract_input_from_js)?;
        let result = signing
            .identity
            .act_on_smart_contract(
                self.inner_sdk(),
                signing.contract_id,
                action,
                signing.key.as_ref(),
                signing.signer,
                signing.settings,
            )
            .await?;
        Ok(contract_output_to_js(&result.outcome)?)
    }

    /// Casts an evonode's vote in a poll about a contract: that its node is ready to run a
    /// version, or that the network should act against the contract. The vote is free. The
    /// network accepts it from an evonode only, a limited number of times per poll.
    ///
    /// @param options - The evonode's ProTxHash, the contract, the subject of the poll, whether
    /// the vote is in favour, and the voting key with its signer
    /// @returns The vote as Platform recorded it
    #[wasm_bindgen(js_name = "contractVote")]
    pub async fn contract_vote(
        &self,
        options: ContractVoteOptionsJs,
    ) -> Result<VoteWasm, WasmSdkError> {
        let pro_tx_hash: Identifier =
            IdentifierWasm::try_from_options(&options, "masternodeProTxHash")?.into();
        let contract_id: Identifier =
            IdentifierWasm::try_from_options(&options, "contractId")?.into();
        let subject: ContractPollSubject =
            try_from_options_with(&options, "subject", contract_input_from_js)?;
        let in_favour = try_from_options_with(&options, "inFavour", |value| {
            value.as_bool().ok_or_else(|| {
                WasmDppError::invalid_argument("inFavour must be a boolean".to_string())
            })
        })?;
        let signing = MasternodeVoteSigning::from_options(&options)?;
        let vote = self
            .inner_sdk()
            .contract_vote(contract_id, &subject, in_favour)
            .await?;
        self.put_masternode_vote(pro_tx_hash, vote, signing).await
    }

    /// The id the tokens of a contract's bucket are held under: what the token balance queries
    /// take in place of an identity's id. The main bucket's are held under the contract's own id.
    #[wasm_bindgen(js_name = "contractTokenHolderId")]
    pub fn contract_token_holder_id(
        #[wasm_bindgen(js_name = "contractId")] contract_id: IdentifierLikeJs,
        bucket: &str,
    ) -> Result<String, WasmSdkError> {
        let contract_id: Identifier = contract_id.try_into().map_err(|error| {
            WasmSdkError::invalid_argument(format!("Invalid contract ID: {error}"))
        })?;
        Ok(token_holder_id(contract_id, bucket).to_string(Encoding::Base58))
    }
}
