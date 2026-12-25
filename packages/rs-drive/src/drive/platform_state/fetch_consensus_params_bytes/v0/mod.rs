use crate::drive::platform_state::CONSENSUS_PARAMS_KEY;
use crate::drive::Drive;
use crate::error::Error;
use grovedb::TransactionArg;

impl Drive {
    pub(super) fn fetch_consensus_params_bytes_v0(
        &self,
        transaction: TransactionArg,
    ) -> Result<Option<Vec<u8>>, Error> {
        self.grove
            .get_aux(CONSENSUS_PARAMS_KEY, transaction)
            .value
            .map_err(Error::from)
    }
}
