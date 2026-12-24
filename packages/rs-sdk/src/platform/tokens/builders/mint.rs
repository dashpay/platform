use super::public_note_for_signer;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::group::GroupStateTransitionInfoStatus;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use std::sync::Arc;

/// A builder to configure and broadcast token mint transitions
pub struct TokenMintTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub token_position: TokenContractPosition,
    pub issuer_id: Identifier,
    pub amount: TokenAmount,
    pub recipient_id: Option<Identifier>,
    pub public_note: Option<String>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub using_group_info: Option<GroupStateTransitionInfoStatus>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// The least the mint issues when its amount is random (protocol version 17); see
    /// [`Self::with_random_minimum_amount`]
    pub random_minimum_amount: Option<TokenAmount>,
}

impl TokenMintTransitionBuilder {
    /// Start building a mint tokens transition for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - An Arc to the data contract
    /// * `token_position` - The position of the token in the contract
    /// * `issuer_id` - The identifier of the issuer
    /// * `amount` - The amount of tokens to mint
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        issuer_id: Identifier,
        amount: TokenAmount,
    ) -> Self {
        Self {
            data_contract,
            token_position,
            issuer_id,
            amount,
            recipient_id: None,
            public_note: None,
            settings: None,
            user_fee_increase: None,
            using_group_info: None,
            state_transition_creation_options: None,
            random_minimum_amount: None,
        }
    }

    /// Sets the recipient identity ID for the minted tokens
    ///
    /// # Arguments
    ///
    /// * `issued_to_id` - The identifier of the recipient
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn issued_to_identity_id(mut self, issued_to_id: Identifier) -> Self {
        self.recipient_id = Some(issued_to_id);

        // TODO: Validate with minting_allow_choosing_destination

        self
    }

    /// Adds a public note to the token mint transition
    ///
    /// Only the proposer of a group action writes a note. When the group info marks the
    /// signer as another signer who is not the proposer, `sign` leaves the note off and
    /// the action keeps the proposer's note.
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

    /// Adds a user fee increase to the token mint transition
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

    /// Adds group information to the token mint transition
    ///
    /// # Arguments
    ///
    /// * `group_info` - The group information to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_using_group_info(mut self, group_info: GroupStateTransitionInfoStatus) -> Self {
        self.using_group_info = Some(group_info);

        // TODO: Simplify group actions automatically find position if group action is required

        self
    }

    /// Adds settings to the token mint transition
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

    /// Adds state transition creation options to the token mint transition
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

    /// Makes the mint issue a random amount (protocol version 17): the recipient receives an
    /// amount drawn uniformly from `random_minimum_amount` to the builder's amount, both
    /// included, from the random beacon of the block that carries the mint. The token's
    /// maximum supply must have room for the builder's amount, which the block adds to the
    /// total supply before the draw; what the draw leaves is taken off again. Nobody knows the
    /// amount before the block is accepted: read it from the proof of the transition, the mint
    /// history document when the token keeps one.
    ///
    /// The transition is built in format version 1, which no protocol version before 15
    /// accepts. Structure validation requires the minimum to be at least 1 and below the
    /// amount, a recipient set with [`Self::issued_to_identity_id`], and no group action.
    ///
    /// # Arguments
    ///
    /// * `random_minimum_amount` - The least the mint issues
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_random_minimum_amount(mut self, random_minimum_amount: TokenAmount) -> Self {
        self.random_minimum_amount = Some(random_minimum_amount);
        self
    }

    /// Signs the token mint transition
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
                Ok(BatchTransition::new_token_mint_transition(
                    token_id,
                    self.issuer_id,
                    self.data_contract.id(),
                    self.token_position,
                    self.amount,
                    self.recipient_id,
                    public_note_for_signer(self.public_note, self.using_group_info.as_ref()),
                    self.using_group_info,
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
