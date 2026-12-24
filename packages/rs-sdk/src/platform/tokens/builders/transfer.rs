use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::{calculate_token_id, PrivateEncryptedNote, SharedEncryptedNote};
use dpp::version::PlatformVersion;
use std::sync::Arc;

/// A builder to configure and broadcast token transfer transitions
pub struct TokenTransferTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub token_position: TokenContractPosition,
    pub issuer_id: Identifier,
    pub amount: TokenAmount,
    pub recipient_id: Identifier,
    pub public_note: Option<String>,
    pub shared_encrypted_note: Option<SharedEncryptedNote>,
    pub private_encrypted_note: Option<PrivateEncryptedNote>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// The least the transfer moves when its amount is random (protocol version 17); see
    /// [`Self::with_random_minimum_amount`]
    pub random_minimum_amount: Option<TokenAmount>,
}

impl TokenTransferTransitionBuilder {
    /// Start building a transfer tokens transition for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - An Arc to the data contract
    /// * `token_position` - The position of the token in the contract
    /// * `sender_id` - The identifier of the sender
    /// * `recipient_id` - The identifier of the recipient
    /// * `amount` - The amount of tokens to transfer
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        sender_id: Identifier,
        recipient_id: Identifier,
        amount: TokenAmount,
    ) -> Self {
        Self {
            data_contract,
            token_position,
            issuer_id: sender_id,
            amount,
            recipient_id,
            public_note: None,
            settings: None,
            user_fee_increase: None,
            private_encrypted_note: None,
            shared_encrypted_note: None,
            state_transition_creation_options: None,
            random_minimum_amount: None,
        }
    }

    /// Adds a shared encrypted note to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `shared_encrypted_note` - The shared encrypted note to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_shared_encrypted_note(
        mut self,
        shared_encrypted_note: SharedEncryptedNote,
    ) -> Self {
        self.shared_encrypted_note = Some(shared_encrypted_note);
        self
    }

    /// Adds a public note to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `note` - The public note to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_public_note(mut self, note: String) -> Self {
        self.public_note = Some(note);
        self
    }

    /// Adds a private encrypted note to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `private_encrypted_note` - The private encrypted note to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_private_encrypted_note(
        mut self,
        private_encrypted_note: PrivateEncryptedNote,
    ) -> Self {
        self.private_encrypted_note = Some(private_encrypted_note);

        self
    }

    /// Adds a user fee increase to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `user_fee_increase` - The user fee increase to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_user_fee_increase(mut self, user_fee_increase: UserFeeIncrease) -> Self {
        self.user_fee_increase = Some(user_fee_increase);
        self
    }

    /// Adds settings to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `settings` - The settings to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_settings(mut self, settings: PutSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Adds state transition creation options to the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `state_transition_creation_options` - The state transition creation options to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_state_transition_creation_options(
        mut self,
        state_transition_creation_options: StateTransitionCreationOptions,
    ) -> Self {
        self.state_transition_creation_options = Some(state_transition_creation_options);
        self
    }

    /// Makes the transfer move a random amount (protocol version 17): the recipient receives
    /// an amount drawn uniformly from `random_minimum_amount` to the builder's amount, both
    /// included, from the random beacon of the block that carries the transfer. The sender
    /// must hold the builder's amount, which the block takes before the draw; what the draw
    /// leaves goes back to the sender. Nobody knows the amount before the block is accepted:
    /// read it from the proof of the transition, the transfer history document when the token
    /// keeps one.
    ///
    /// The transition is built in format version 1, which no protocol version before 15
    /// accepts. Structure validation requires the minimum to be at least 1 and below the
    /// amount.
    ///
    /// # Arguments
    ///
    /// * `random_minimum_amount` - The least the transfer moves
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_random_minimum_amount(mut self, random_minimum_amount: TokenAmount) -> Self {
        self.random_minimum_amount = Some(random_minimum_amount);
        self
    }

    /// Signs the token transfer transition
    ///
    /// # Arguments
    ///
    /// * `sdk` - The SDK instance
    /// * `identity_public_key` - The public key of the identity
    /// * `signer` - The signer instance
    /// * `platform_version` - The platform version
    ///
    /// # Returns
    ///
    /// * `Result<StateTransition, Error>` - The signed state transition or an error
    pub async fn sign(
        self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        let token_id = Identifier::from(calculate_token_id(
            self.data_contract.id().as_bytes(),
            self.token_position,
        ));

        // The random minimum amount rides in the creation options, which the batch builder reads
        let state_transition_creation_options = match self.random_minimum_amount {
            Some(random_minimum_amount) => Some(StateTransitionCreationOptions {
                random_minimum_amount: Some(random_minimum_amount),
                ..self.state_transition_creation_options.unwrap_or_default()
            }),
            None => self.state_transition_creation_options,
        };

        let (owner_id, contract_id, settings) =
            (self.issuer_id, self.data_contract.id(), self.settings);
        sdk.sign_with_identity_contract_nonce(
            owner_id,
            contract_id,
            settings,
            |identity_contract_nonce| async move {
                Ok(BatchTransition::new_token_transfer_transition(
                    token_id,
                    self.issuer_id,
                    self.data_contract.id(),
                    self.token_position,
                    self.amount,
                    self.recipient_id,
                    self.public_note,
                    self.shared_encrypted_note,
                    self.private_encrypted_note,
                    identity_public_key,
                    identity_contract_nonce,
                    self.user_fee_increase.unwrap_or_default(),
                    signer,
                    platform_version,
                    state_transition_creation_options,
                )
                .await?)
            },
        )
        .await
    }
}
