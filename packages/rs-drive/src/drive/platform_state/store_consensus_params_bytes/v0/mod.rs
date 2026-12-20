use crate::drive::platform_state::CONSENSUS_PARAMS_KEY;
use crate::drive::Drive;
use crate::error::Error;
use grovedb::Transaction;

impl Drive {
    pub(super) fn store_consensus_params_bytes_v0(
        &self,
        params: &[u8],
        transaction: &Transaction,
    ) -> Result<(), Error> {
        self.grove
            .put_aux(CONSENSUS_PARAMS_KEY, params, None, Some(transaction))
            .value
            .map_err(Error::from)
    }
}
