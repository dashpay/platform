use crate::drive::system::block_schedule::{from_bytes, ValidatorTerms, VALIDATOR_TERMS_KEY};
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_validator_terms_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ValidatorTerms>, Error> {
        let element = self.grove_get_raw_optional(
            (&misc_path()).into(),
            VALIDATOR_TERMS_KEY,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;
        match element {
            None => Ok(None),
            Some(Element::Item(bytes, _)) => from_bytes(&bytes).map(Some),
            Some(_) => Err(Error::Drive(DriveError::CorruptedDriveState(
                "the validator terms must be an item".to_string(),
            ))),
        }
    }
}
