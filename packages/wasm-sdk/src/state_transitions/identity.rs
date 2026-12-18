//! Identity state transition implementations for the WASM SDK.
//!
//! This module provides WASM bindings for identity operations like creation,
//! top-up, credit transfer, withdrawal, and updates.

use crate::error::WasmSdkError;
use crate::queries::utils::deserialize_required_query;
use crate::sdk::WasmSdk;
use crate::settings::PutSettingsInput;
use dash_sdk::dpp::identity::accessors::IdentityGettersV0;
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::identity::signer::Signer;
use dash_sdk::dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dash_sdk::dpp::platform_value::Identifier;
use dash_sdk::dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dash_sdk::dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dash_sdk::dpp::voting::vote_polls::VotePoll;
use dash_sdk::dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dash_sdk::dpp::voting::votes::resource_vote::ResourceVote;
use dash_sdk::dpp::voting::votes::Vote;
use dash_sdk::dpp::ProtocolError;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::checked_identity_create::CheckedIdentityCreate;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentity;
use dash_sdk::platform::transition::update_identity::{update_signing_key, UpdateSigningKey};
use dash_sdk::platform::transition::update_identity_key_limits::{
    raised_key_limits, UpdateIdentityKeyLimits,
};
use dash_sdk::platform::transition::vote::PutVote;
use js_sys::BigInt;
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_dpp2::asset_lock_proof::AssetLockProofWasm;
use wasm_dpp2::identifier::IdentifierWasm;
use wasm_dpp2::identity::IdentityPublicKeyWasm;
use wasm_dpp2::utils::{
    try_from_options_optional, try_from_options_optional_with, try_from_options_with, try_to_array,
    try_to_string, try_to_u64, IntoWasm,
};
use wasm_dpp2::voting::resource_vote_choice::ResourceVoteChoiceWasm;
use wasm_dpp2::voting::vote::VoteWasm;
use wasm_dpp2::voting::vote_poll::VotePollWasm;
use wasm_dpp2::PrivateKeyWasm;
use wasm_dpp2::{IdentityPublicKeyInCreationWasm, IdentitySignerWasm, IdentityWasm};

// ============================================================================
// Identity Create
// ============================================================================

/// TypeScript interface for identity create options
#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_CREATE_OPTIONS_TS: &'static str = r#"
/**
 * Options for creating a new identity on Dash Platform.
 */
export interface IdentityCreateOptions {
  /**
   * The identity to create (with public keys set up).
   * Use Identity.create() to build the identity structure first.
   */
  identity: Identity;

  /**
   * Asset lock proof from the Core chain.
   * Use AssetLockProof.createInstantAssetLockProof() or AssetLockProof.createChainAssetLockProof().
   */
  assetLockProof: AssetLockProof;

  /**
   * Private key for signing the asset lock proof.
   * This is the private key that controls the asset lock output.
   */
  assetLockPrivateKey: PrivateKey;

  /**
   * Signer containing private keys for the identity's public keys.
   * Use IdentitySigner to add keys for signing identity key proofs.
   */
  signer: IdentitySigner;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityCreateOptions")]
    pub type IdentityCreateOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Create a new identity on Dash Platform.
    ///
    /// This method handles the complete identity creation flow:
    /// 1. Checks the identity's keys at the protocol version the network runs now
    ///    (`checkIdentityCreateKeys`), refusing keys Platform would refuse before sending
    /// 2. Validates the asset lock proof
    /// 3. Signs each public key with the corresponding private key
    /// 4. Builds and signs the identity create transition
    /// 5. Broadcasts and waits for confirmation
    ///
    /// @param options - Creation options including identity, asset lock, and signer
    /// @returns Promise that resolves when the identity is created
    #[wasm_bindgen(js_name = "identityCreate")]
    pub async fn identity_create(
        &self,
        options: IdentityCreateOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract identity from options
        let identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();

        // Extract asset lock proof from options
        let asset_lock_proof: dash_sdk::dpp::prelude::AssetLockProof =
            AssetLockProofWasm::try_from_options(&options, "assetLockProof")?.into();

        // Extract asset lock private key from options
        let asset_lock_private_key: dash_sdk::dpp::dashcore::PrivateKey =
            PrivateKeyWasm::try_from_options(&options, "assetLockPrivateKey")?.into();

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract settings from options
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Platform charges a refused key set to the asset lock, so refuse it unsent.
        let checked = CheckedIdentityCreate::check_now(self.inner_sdk(), &identity).await?;

        // Put identity to platform and wait
        checked
            .put_to_platform_and_wait_for_response_with_private_key(
                asset_lock_proof,
                &asset_lock_private_key,
                &signer,
                settings,
            )
            .await
            .map_err(|e| WasmSdkError::with_context("Failed to create identity", e))?;

        Ok(())
    }
}

// ============================================================================
// Identity TopUp
// ============================================================================

/// TypeScript interface for identity top up options
#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_TOP_UP_OPTIONS_TS: &'static str = r#"
/**
 * Options for topping up an identity with additional credits.
 */
export interface IdentityTopUpOptions {
  /**
   * The identity to top up.
   */
  identity: Identity;

  /**
   * Asset lock proof from the Core chain.
   * Use AssetLockProof.createInstantAssetLockProof() or AssetLockProof.createChainAssetLockProof().
   */
  assetLockProof: AssetLockProof;

  /**
   * Private key for signing the asset lock proof.
   * This is the private key that controls the asset lock output.
   */
  assetLockPrivateKey: PrivateKey;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityTopUpOptions")]
    pub type IdentityTopUpOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Top up an existing identity with additional credits.
    ///
    /// This method handles the complete top up flow:
    /// 1. Validates the asset lock proof
    /// 2. Builds and signs the identity top up transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// @param options - Top up options including identity, asset lock, and private key
    /// @returns Promise resolving to the new balance after top up
    #[wasm_bindgen(js_name = "identityTopUp")]
    pub async fn identity_top_up(
        &self,
        options: IdentityTopUpOptionsJs,
    ) -> Result<BigInt, WasmSdkError> {
        // Extract identity from options
        let identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();

        // Extract asset lock proof from options
        let asset_lock_proof: dash_sdk::dpp::prelude::AssetLockProof =
            AssetLockProofWasm::try_from_options(&options, "assetLockProof")?.into();

        // Extract asset lock private key from options
        let asset_lock_private_key: dash_sdk::dpp::dashcore::PrivateKey =
            PrivateKeyWasm::try_from_options(&options, "assetLockPrivateKey")?.into();

        // Extract settings from options
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Top up the identity
        let new_balance = identity
            .top_up_identity_with_private_key(
                self.inner_sdk(),
                asset_lock_proof,
                &asset_lock_private_key,
                settings,
            )
            .await
            .map_err(|e| WasmSdkError::with_context("Failed to top up identity", e))?;

        Ok(BigInt::from(new_balance))
    }
}

// ============================================================================
// Identity Credit Transfer
// ============================================================================

/// TypeScript interface for identity credit transfer options
#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_CREDIT_TRANSFER_OPTIONS_TS: &'static str = r#"
/**
 * Options for transferring credits from one identity to another.
 */
export interface IdentityCreditTransferOptions {
  /**
   * The sender identity.
   */
  identity: Identity;

  /**
   * The identity ID of the recipient.
   */
  recipientId: IdentifierLike;

  /**
   * The amount of credits to transfer.
   */
  amount: bigint;

  /**
   * Signer containing the private key for the sender's transfer key.
   * Use IdentitySigner to add the transfer key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional identity public key to use for signing.
   * If not provided, auto-selects an available transfer key.
   */
  signingKey?: IdentityPublicKey;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityCreditTransferOptions")]
    pub type IdentityCreditTransferOptionsJs;
}

/// Result of transferring credits between identities.
#[wasm_bindgen(js_name = "IdentityCreditTransferResult")]
pub struct IdentityCreditTransferResultWasm {
    sender_balance: u64,
    recipient_balance: u64,
}

#[wasm_bindgen(js_class = IdentityCreditTransferResult)]
impl IdentityCreditTransferResultWasm {
    /// Balance of the sender identity after the transfer.
    #[wasm_bindgen(getter = "senderBalance")]
    pub fn sender_balance(&self) -> BigInt {
        BigInt::from(self.sender_balance)
    }

    /// Balance of the recipient identity after the transfer.
    #[wasm_bindgen(getter = "recipientBalance")]
    pub fn recipient_balance(&self) -> BigInt {
        BigInt::from(self.recipient_balance)
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Transfer credits from one identity to another.
    ///
    /// This method handles the complete transfer flow:
    /// 1. Finds the appropriate transfer key to use for signing (or uses the provided one)
    /// 2. Builds and signs the credit transfer transition
    /// 3. Broadcasts and waits for confirmation
    ///
    /// @param options - Transfer options including identity, recipient, amount, and signer
    /// @returns Promise resolving to IdentityCreditTransferResult with both balances
    #[wasm_bindgen(js_name = "identityCreditTransfer")]
    pub async fn identity_credit_transfer(
        &self,
        options: IdentityCreditTransferOptionsJs,
    ) -> Result<IdentityCreditTransferResultWasm, WasmSdkError> {
        use dash_sdk::platform::transition::transfer::TransferToIdentity;

        // Extract identity from options
        let identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();

        // Extract recipient ID from options
        let recipient_id: Identifier =
            IdentifierWasm::try_from_options(&options, "recipientId")?.into();

        // Extract amount from options
        let amount: u64 = try_from_options_with(&options, "amount", |v| try_to_u64(v, "amount"))?;

        // Extract signer from options
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;

        // Extract optional signing key from options
        let signing_key: Option<IdentityPublicKey> =
            IdentityPublicKeyWasm::try_from_optional_options(&options, "signingKey")?
                .map(|k| k.into());

        // Extract settings from options
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Transfer credits using rs-sdk method
        let (sender_balance, recipient_balance) = identity
            .transfer_credits(
                self.inner_sdk(),
                recipient_id,
                amount,
                signing_key.as_ref(),
                signer,
                settings,
            )
            .await?;

        Ok(IdentityCreditTransferResultWasm {
            sender_balance,
            recipient_balance,
        })
    }
}

// ============================================================================
// Identity Credit Withdrawal
// ============================================================================

/// TypeScript interface for identity credit withdrawal options
#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_CREDIT_WITHDRAWAL_OPTIONS_TS: &'static str = r#"
/**
 * Options for withdrawing credits from an identity to a Dash address.
 */
export interface IdentityCreditWithdrawalOptions {
  /**
   * The identity to withdraw from.
   */
  identity: Identity;

  /**
   * The amount of credits to withdraw.
   */
  amount: bigint;

  /**
   * Optional Dash address to send the withdrawn credits to.
   */
  toAddress?: string;

  /**
   * Core (L1) fee per byte for the withdrawal transaction, a non-zero
   * Fibonacci number. This determines the mining fee for the Core blockchain
   * transaction; from protocol version 14 it is taken out of the amount.
   * When omitted, the Rust SDK's `DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE` (144).
   * @default 144
   */
  coreFeePerByte?: number;

  /**
   * Signer containing the private key for the identity's transfer/owner key.
   * Use IdentitySigner to add the key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional identity public key to use for signing.
   * If not provided, auto-selects a matching transfer or owner key.
   */
  signingKey?: IdentityPublicKey;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityCreditWithdrawalOptions")]
    pub type IdentityCreditWithdrawalOptionsJs;
}

/// Input struct for identity credit withdrawal options (serde-deserializable fields).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityCreditWithdrawalOptionsInput {
    amount: u64,
    #[serde(default)]
    to_address: Option<String>,
    #[serde(default)]
    core_fee_per_byte: Option<u32>,
}

fn deserialize_withdrawal_options(
    options: JsValue,
) -> Result<IdentityCreditWithdrawalOptionsInput, WasmSdkError> {
    deserialize_required_query(
        options,
        "Options object is required",
        "identity credit withdrawal options",
    )
}

#[wasm_bindgen]
impl WasmSdk {
    /// Withdraw credits from an identity to a Dash address.
    ///
    /// This method handles the complete withdrawal flow:
    /// 1. Finds the appropriate transfer/owner key to use for signing (or uses the provided one)
    /// 2. Builds and signs the withdrawal transition
    /// 3. Broadcasts and waits for confirmation
    /// 4. The withdrawal may be pooled with others depending on the pooling strategy
    ///
    /// @param options - Withdrawal options including identity, amount, destination, and signer
    /// @returns Promise resolving to the remaining balance after withdrawal
    #[wasm_bindgen(js_name = "identityCreditWithdrawal")]
    pub async fn identity_credit_withdrawal(
        &self,
        options: IdentityCreditWithdrawalOptionsJs,
    ) -> Result<BigInt, WasmSdkError> {
        use dash_sdk::dpp::dashcore::Address;
        use dash_sdk::platform::transition::withdraw_from_identity::WithdrawFromIdentity;
        use std::str::FromStr;

        // Extract complex types first (borrows &options)
        let identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;
        let signing_key: Option<IdentityPublicKey> =
            IdentityPublicKeyWasm::try_from_optional_options(&options, "signingKey")?
                .map(|k| k.into());
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Deserialize simple fields last (consumes options)
        let parsed = deserialize_withdrawal_options(options.into())?;

        // Validate amount
        if parsed.amount == 0 {
            return Err(WasmSdkError::invalid_argument(
                "Withdrawal amount must be greater than 0",
            ));
        }

        // Parse address if provided
        let address = parsed
            .to_address
            .map(|addr| {
                Address::from_str(&addr)
                    .map(|a| a.assume_checked())
                    .map_err(|e| {
                        WasmSdkError::invalid_argument(format!("Invalid Dash address: {}", e))
                    })
            })
            .transpose()?;

        // Perform the withdrawal
        let remaining_balance = identity
            .withdraw(
                self.inner_sdk(),
                address,
                parsed.amount,
                parsed.core_fee_per_byte,
                signing_key.as_ref(),
                signer,
                settings,
            )
            .await
            .map_err(|e| WasmSdkError::with_context("Withdrawal failed", e))?;

        Ok(BigInt::from(remaining_balance))
    }
}

// ============================================================================
// Identity Update
// ============================================================================

/// TypeScript interface for identity update options
#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_UPDATE_OPTIONS_TS: &'static str = r#"
/**
 * Options for updating an identity (adding or disabling public keys).
 */
export interface IdentityUpdateOptions {
  /**
   * The identity to update.
   */
  identity: Identity;

  /**
   * Array of public keys to add to the identity.
   * Use IdentityPublicKeyInCreation to create new keys. A key built with `totalBudget` or
   * `expiresAt` is registered with those limits (protocol version 14); the signer must hold
   * its private key as well as the master key, since a new key signs its own registration.
   */
  addPublicKeys?: IdentityPublicKeyInCreation[];

  /**
   * Array of key IDs to disable.
   * The update is refused before signing if it would disable the last valid authentication
   * key of a security level (DIP-11). A valid key is enabled, has no expiry and no budget, and
   * has a key type that can sign (not BIP13_SCRIPT_HASH or EDDSA_25519_HASH160). It stands in
   * only at its own security level, and only if it has no contract bounds or the same bounds as
   * the key being disabled. Keys added in the same update count. Keys of other purposes are not
   * restricted.
   */
  disablePublicKeys?: number[];

  /**
   * Signer containing the private key for the identity's master key.
   * Use IdentitySigner to add the master key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityUpdateOptions")]
    pub type IdentityUpdateOptionsJs;
}

/// Main input struct for identity update options.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityUpdateOptionsInput {
    #[serde(default)]
    disable_public_keys: Option<Vec<u32>>,
}

fn deserialize_identity_update_options(
    options: JsValue,
) -> Result<IdentityUpdateOptionsInput, WasmSdkError> {
    deserialize_required_query(
        options,
        "Options object is required",
        "identity update options",
    )
}

#[wasm_bindgen]
impl WasmSdk {
    /// Update an identity by adding or disabling public keys.
    ///
    /// This method handles the complete update flow:
    /// 1. Validates the master key for signing
    /// 2. Builds and signs the identity update transition; the builder refuses, before
    ///    signing, to disable the last valid authentication key of a security level
    ///    (DIP-11), counting keys added in the same update
    /// 3. Broadcasts and waits for confirmation
    ///
    /// @param options - Update options including identity, keys to add/disable, and signer
    /// @returns Promise that resolves when the update is complete
    #[wasm_bindgen(js_name = "identityUpdate")]
    pub async fn identity_update(
        &self,
        options: IdentityUpdateOptionsJs,
    ) -> Result<(), WasmSdkError> {
        // Extract complex types first (borrows &options)
        let mut identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;
        let keys_to_add: Vec<IdentityPublicKey> = if let Some(keys_array) =
            try_from_options_optional_with(&options, "addPublicKeys", |v| {
                try_to_array(v, "addPublicKeys")
            })? {
            let max_existing_key_id = identity.public_keys().keys().max().copied().unwrap_or(0);
            let mut next_key_id = max_existing_key_id.checked_add(1).ok_or_else(|| {
                WasmSdkError::invalid_argument("Key ID overflow: identity has too many keys")
            })?;

            keys_array
                .iter()
                .map(|key_js| {
                    let mut key_in_creation = key_js
                        .to_wasm::<IdentityPublicKeyInCreationWasm>("IdentityPublicKeyInCreation")?
                        .clone();

                    // Set the key ID to the next available ID
                    key_in_creation.set_key_id(next_key_id.into())?;

                    // Convert to IdentityPublicKey using From impl
                    let public_key: IdentityPublicKey = key_in_creation.into();
                    next_key_id = next_key_id.checked_add(1).ok_or_else(|| {
                        WasmSdkError::invalid_argument("Key ID overflow: too many keys to add")
                    })?;
                    Ok(public_key)
                })
                .collect::<Result<Vec<_>, WasmSdkError>>()?
        } else {
            Vec::new()
        };
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Deserialize simple fields last (consumes options)
        let parsed = deserialize_identity_update_options(options.into())?;

        // Increment the identity revision for the update transition
        // The platform expects the new revision (current + 1) in the state transition
        use dash_sdk::dpp::identity::accessors::IdentitySettersV0;
        let original_revision = identity.revision();
        identity.set_revision(original_revision + 1);

        let master_key_id =
            update_master_key_id(&identity, &signer, &self.inner_sdk().stopped_key_types())?;

        // Get keys to disable
        let keys_to_disable = parsed.disable_public_keys.unwrap_or_default();

        // The SDK refuses a DIP-11 violation before it reserves the nonce.
        let identity_nonce = self
            .inner_sdk()
            .identity_update_nonce(&identity, &keys_to_add, &keys_to_disable, settings)
            .await
            .map_err(|e| match e {
                dash_sdk::Error::Protocol(refusal @ ProtocolError::LastAuthenticationKey(_)) => {
                    WasmSdkError::with_context("Failed to create update transition", refusal)
                }
                e => WasmSdkError::generic(format!("Failed to get identity nonce: {}", e)),
            })?;

        // Create the identity update transition
        use crate::settings::get_user_fee_increase;
        use dash_sdk::dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dash_sdk::dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

        let state_transition = IdentityUpdateTransition::try_from_identity_with_signer(
            &identity,
            &master_key_id,
            keys_to_add,
            keys_to_disable,
            identity_nonce,
            get_user_fee_increase(settings.as_ref()),
            &signer,
            self.inner_sdk().version(),
            None,
        )
        .await
        .map_err(|e| WasmSdkError::with_context("Failed to create update transition", e))?;

        // Broadcast the transition
        use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
        state_transition
            .broadcast_and_wait::<StateTransitionProofResult>(self.inner_sdk(), settings)
            .await
            .map_err(|e| WasmSdkError::with_context("Failed to broadcast update", e))?;

        Ok(())
    }
}

// ============================================================================
// Masternode Vote
// ============================================================================

/// TypeScript interface for masternode vote options
#[wasm_bindgen(typescript_custom_section)]
const MASTERNODE_VOTE_OPTIONS_TS: &'static str = r#"
/**
 * Options for submitting a masternode vote: on a contested resource, or on a yes/no poll such
 * as a decision proposal's (protocol version 15).
 */
export interface MasternodeVoteOptions {
  /**
   * The ProTxHash of the masternode: an Identifier, its 32 bytes, the hex Core's RPC shows,
   * or base58.
   */
  masternodeProTxHash: IdentifierLike;

  /**
   * The vote poll to vote on: a contested resource poll
   * (VotePoll.createContestedDocumentResourceVotePoll() creates one), or a yes/no poll as
   * getVotePollsByEndDate returns it.
   */
  votePoll: VotePoll;

  /**
   * The vote choice. On a contested resource, a ResourceVoteChoice:
   * ResourceVoteChoice.towardsIdentity(), ResourceVoteChoice.abstain(), or
   * ResourceVoteChoice.lock(). On a yes/no poll, 'yes', 'no' or 'abstain'.
   */
  voteChoice: ResourceVoteChoice | YesNoAbstainVoteChoiceName;

  /**
   * The masternode's voting public key.
   * This should be the voting key associated with the masternode.
   */
  votingKey: IdentityPublicKey;

  /**
   * Signer containing the private key for the masternode's voting key.
   * Use IdentitySigner to add the voting key before calling.
   */
  signer: IdentitySigner;

  /**
   * Optional settings for the broadcast operation.
   * Includes retries, timeouts, userFeeIncrease, etc.
   */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "MasternodeVoteOptions")]
    pub type MasternodeVoteOptionsJs;
}

#[wasm_bindgen]
impl WasmSdk {
    /// Submit a masternode vote on a contested resource, or on a yes/no poll such as a
    /// decision proposal's. A yes/no vote names the poll by its id, which the SDK derives from
    /// the poll's purpose.
    ///
    /// This method handles the complete voting flow:
    /// 1. Builds and signs the vote transition with the voting key
    /// 2. Broadcasts it and waits for the block that records it
    /// 3. Verifies the proof of the recorded vote
    ///
    /// @param options - Vote options including masternode ProTxHash, vote poll, choice, and signer
    /// @returns The vote as Platform recorded it
    #[wasm_bindgen(js_name = "masternodeVote")]
    pub async fn masternode_vote(
        &self,
        options: MasternodeVoteOptionsJs,
    ) -> Result<VoteWasm, WasmSdkError> {
        let pro_tx_hash: Identifier =
            IdentifierWasm::try_from_options(&options, "masternodeProTxHash")?.into();
        let vote_poll: VotePoll = VotePollWasm::try_from_options(&options, "votePoll")?.into();
        match vote_poll {
            VotePoll::ContestedDocumentResourceVotePoll(_) => {
                let resource_vote_choice: ResourceVoteChoice =
                    ResourceVoteChoiceWasm::try_from_options(&options, "voteChoice")?.into();
                let signing = MasternodeVoteSigning::from_options(&options)?;
                let vote = Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0::try_new(
                    vote_poll,
                    resource_vote_choice,
                )?));
                self.put_masternode_vote(pro_tx_hash, vote, signing).await
            }
            VotePoll::YesNoVotePoll(vote_poll) => {
                let vote_choice = yes_no_vote_choice_from_options(&options, "voteChoice")?;
                let signing = MasternodeVoteSigning::from_options(&options)?;
                let vote = self
                    .inner_sdk()
                    .yes_no_vote(&vote_poll.purpose, vote_choice)
                    .await?;
                self.put_masternode_vote(pro_tx_hash, vote, signing).await
            }
        }
    }
}

/// How a masternode vote is signed and broadcast: the `votingKey`, `signer` and `settings` of
/// a vote's options, read before anything reaches the network.
pub(crate) struct MasternodeVoteSigning {
    voting_public_key: IdentityPublicKey,
    signer: IdentitySignerWasm,
    settings: Option<PutSettings>,
}

impl MasternodeVoteSigning {
    /// Reads `votingKey`, `signer` and `settings` from `options`.
    pub(crate) fn from_options(options: &JsValue) -> Result<Self, WasmSdkError> {
        Ok(Self {
            voting_public_key: IdentityPublicKeyWasm::try_from_options(options, "votingKey")?
                .into(),
            signer: IdentitySignerWasm::try_from_options(options, "signer")?,
            settings: try_from_options_optional::<PutSettingsInput>(options, "settings")?
                .map(Into::into),
        })
    }
}

impl WasmSdk {
    /// Signs `vote` for the masternode `pro_tx_hash` as `signing` says, broadcasts it, and
    /// returns the vote as Platform recorded it.
    pub(crate) async fn put_masternode_vote(
        &self,
        pro_tx_hash: Identifier,
        vote: Vote,
        signing: MasternodeVoteSigning,
    ) -> Result<VoteWasm, WasmSdkError> {
        let recorded_vote = vote
            .put_to_platform_and_wait_for_response(
                pro_tx_hash,
                &signing.voting_public_key,
                self.inner_sdk(),
                &signing.signer,
                signing.settings,
            )
            .await?;

        Ok(recorded_vote.into())
    }
}

/// The answer `property` of `options` gives on a yes/no poll: `'yes'`, `'no'` or `'abstain'`.
pub(crate) fn yes_no_vote_choice_from_options(
    options: &JsValue,
    property: &str,
) -> Result<YesNoAbstainVoteChoice, WasmSdkError> {
    let choice = try_from_options_with(options, property, |value| try_to_string(value, property))?;
    match choice.as_str() {
        "yes" => Ok(YesNoAbstainVoteChoice::Yes),
        "no" => Ok(YesNoAbstainVoteChoice::No),
        "abstain" => Ok(YesNoAbstainVoteChoice::Abstain),
        other => Err(WasmSdkError::invalid_argument(format!(
            "{property} on a yes/no poll is 'yes', 'no' or 'abstain', got '{other}'"
        ))),
    }
}

// ============================================================================
// Identity Key Limits Update
// ============================================================================

#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_KEY_LIMITS_UPDATE_OPTIONS_TS: &str = r#"
/**
 * Options for raising the limits of one of an identity's authentication keys
 * (protocol version 14). At least one of addBudget and expiresAt must be given.
 */
export interface IdentityKeyLimitsUpdateOptions {
  /** The identity holding the key: the new total is computed from the key as it holds it */
  identity: Identity;
  /** The key whose limits are raised */
  keyId: number;
  /** Credits added to the key's total budget, and to what is left of it */
  addBudget?: bigint;
  /** The new expiry of the key in milliseconds, later than its current one */
  expiresAt?: bigint;
  /** Signer holding a MASTER key, or a CRITICAL authentication key without limits and without contract bounds, of the identity */
  signer: IdentitySigner;
  /** Optional broadcast settings */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "IdentityKeyLimitsUpdateOptions")]
    pub type IdentityKeyLimitsUpdateOptionsJs;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityKeyLimitsUpdateOptionsInput {
    key_id: u32,
    #[serde(default)]
    add_budget: Option<u64>,
    #[serde(default)]
    expires_at: Option<u64>,
}

#[wasm_bindgen]
impl WasmSdk {
    /// Raises the limits of one of the identity's authentication keys: adds credits to its
    /// total budget (and to what is left of it), or moves its expiry later. An update only
    /// ever loosens limits, and what consensus would refuse and charge for (a disabled key, a
    /// limit the key does not have, a value that does not raise it) is refused here before
    /// anything is signed. Signed by a MASTER key, or a CRITICAL authentication key without limits and
    /// without contract bounds, that the signer holds.
    ///
    /// @param options - The identity, the key, what to raise, and the signer
    /// @returns The key as it is stored after the update
    #[wasm_bindgen(js_name = "identityUpdateKeyLimits")]
    pub async fn identity_update_key_limits(
        &self,
        options: IdentityKeyLimitsUpdateOptionsJs,
    ) -> Result<IdentityPublicKeyWasm, WasmSdkError> {
        // Extract complex types first (borrows &options)
        let identity: Identity = IdentityWasm::try_from_options(&options, "identity")?.into();
        let signer = IdentitySignerWasm::try_from_options(&options, "signer")?;
        let settings =
            try_from_options_optional::<PutSettingsInput>(&options, "settings")?.map(Into::into);

        // Deserialize simple fields last (consumes options)
        let parsed: IdentityKeyLimitsUpdateOptionsInput = deserialize_required_query(
            options,
            "Options object is required",
            "identity key limits update options",
        )?;

        // The wire carries absolute values; the SDK turns "add" into a total from the key the
        // identity holds and refuses what consensus would charge for. An update that sets
        // neither field is left to consensus (10539, unpaid), which is the one home of that rule.
        let (total_budget, expires_at) = raised_key_limits(
            &identity,
            parsed.key_id,
            parsed.add_budget,
            parsed.expires_at,
        )
        .map_err(|e| WasmSdkError::invalid_argument(e.to_string()))?;

        let updated_key = identity
            .update_key_limits(
                self.inner_sdk(),
                parsed.key_id,
                total_budget,
                expires_at,
                None,
                signer,
                settings,
            )
            .await?;

        Ok(updated_key.into())
    }
}

/// The id of the MASTER key an identity update of `identity` is signed with: the SDK's rule
/// every client follows (`update_signing_key`), so this SDK and the wallet sign the same update
/// with the same key. A key of a type in `stopped`, the key types the SDK knows an emergency
/// switch stops, is taken only when no other can sign.
fn update_master_key_id(
    identity: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<KeyID, WasmSdkError> {
    match update_signing_key(identity, signer, stopped) {
        UpdateSigningKey::Signable(key) => Ok(key.id()),
        UpdateSigningKey::NotSignable(_) => Err(WasmSdkError::invalid_argument(
            "Signer does not have a private key for any of the identity's master keys",
        )),
        UpdateSigningKey::NoEligibleKey => Err(WasmSdkError::invalid_argument(
            "Identity does not have an enabled master key of a type a private key signs for",
        )),
    }
}

#[cfg(test)]
mod update_master_key_tests {
    use super::*;
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::v0::IdentityV0;
    use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
    use wasm_dpp2::IdentitySignerWasm;

    fn master(id: KeyID, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// An identity that replaced its ECDSA master key with an ML_DSA_65 one, disabling the old
    /// key, signs its update with the new key once its seed is loaded, though the signer still
    /// holds the old one.
    #[test]
    fn should_sign_an_update_with_a_loaded_post_quantum_master_key() {
        let ecdsa_private_key = [3u8; 32];
        let seed = [0x44u8; 32];
        let mut old_master = master(
            0,
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_SECP256K1
                .public_key_data_from_private_key_data(&ecdsa_private_key, Network::Testnet)
                .expect("expected the key data"),
        );
        old_master.set_disabled_at(1);
        let new_master = master(
            4,
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65
                .public_key_data_from_private_key_data(&seed, Network::Testnet)
                .expect("expected the key data"),
        );
        let identity: Identity = IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: [old_master, new_master.clone()]
                .into_iter()
                .map(|key| (key.id(), key))
                .collect(),
            balance: 0,
            revision: 1,
        }
        .into();

        let mut signer = IdentitySignerWasm::constructor();
        signer
            .add_key(
                &dash_sdk::dpp::dashcore::PrivateKey::from_byte_array(
                    &ecdsa_private_key,
                    Network::Testnet,
                )
                .expect("expected a valid key")
                .into(),
            )
            .expect("expected the ECDSA key to be added");
        assert!(update_master_key_id(&identity, &signer, &StoppedKeyTypes::none()).is_err());
        signer
            .add_identity_key(&new_master.into(), seed.to_vec())
            .expect("expected the seed to be added");
        assert_eq!(
            update_master_key_id(&identity, &signer, &StoppedKeyTypes::none()).ok(),
            Some(4)
        );
    }
}
