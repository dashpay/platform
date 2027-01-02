use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;
use dpp::tokens::token_event::TokenEvent;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

mod v0;

impl Drive {
    /// Adds token transaction history
    #[allow(clippy::too_many_arguments)]
    pub fn add_token_transaction_history_operations(
        &self,
        token_id: Identifier,
        owner_id: Identifier,
        owner_nonce: IdentityNonce,
        event: TokenEvent,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        self.add_token_transaction_history_with_entropy_operations(
            token_id,
            owner_id,
            owner_nonce.to_be_bytes().as_slice(),
            event,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )
    }

    /// Adds token transaction history whose id is made out of `entropy`, which `owner_id` uses for
    /// no other event of the token. A contract, which has no nonce, gives its own (protocol
    /// version 17).
    #[allow(clippy::too_many_arguments)]
    pub fn add_token_transaction_history_with_entropy_operations(
        &self,
        token_id: Identifier,
        owner_id: Identifier,
        entropy: &[u8],
        event: TokenEvent,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .token
            .update
            .add_transaction_history_operations
        {
            0 => self.add_token_transaction_history_operations_v0(
                token_id,
                owner_id,
                entropy,
                event,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_token_transaction_history_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
