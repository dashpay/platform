use crate::drive::system::block_schedule::{to_bytes, ValidatorTerms, VALIDATOR_TERMS_KEY};
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn store_validator_terms_v0(
        &self,
        terms: &ValidatorTerms,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert(
            (&misc_path()).into(),
            VALIDATOR_TERMS_KEY,
            Element::Item(to_bytes(terms)?, None),
            transaction,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
