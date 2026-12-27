use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::version::PlatformVersion;
use drive::grovedb::{Transaction, TransactionArg};
use prost::Message;
use tenderdash_abci::proto::types::ConsensusParams;

impl<C> Platform<C> {
    /// Store the complete effective parameters in the transaction committing the block
    /// or genesis. Protobuf preserves threshold presence, which the hash does not.
    pub(crate) fn store_consensus_params(
        &self,
        params: &ConsensusParams,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.drive.store_consensus_params_bytes(
            &params.encode_to_vec(),
            transaction,
            platform_version,
        )?;
        Ok(())
    }

    /// Read the effective parameter record, absent before activation.
    pub fn fetch_consensus_params(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusParams>, Error> {
        self.drive
            .fetch_consensus_params_bytes(transaction, platform_version)?
            .map(|bytes| {
                ConsensusParams::decode(bytes.as_slice()).map_err(|error| {
                    Error::Execution(ExecutionError::CorruptedCachedState(format!(
                        "invalid consensus parameter record: {error}"
                    )))
                })
            })
            .transpose()
    }

    /// Return the effective per-block witness byte limit (`0` when paused or non-positive),
    /// requiring the record installed by InitChain or the activation block.
    pub(crate) fn effective_max_witness_bytes(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<usize, Error> {
        let limit = match self.fetch_consensus_params(transaction, platform_version)? {
            Some(params) => {
                params
                    .block
                    .ok_or_else(|| {
                        ExecutionError::CorruptedCachedState(
                            "effective consensus parameters have no block group".into(),
                        )
                    })?
                    .max_witness_bytes
            }
            None if !platform_version.consensus.segregated_witness_active => {
                platform_version.consensus.max_witness_bytes
            }
            None => {
                return Err(ExecutionError::CorruptedCachedState(
                    "missing active consensus parameter record".into(),
                )
                .into())
            }
        };
        Ok(usize::try_from(limit).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
    use tenderdash_abci::proto::types::{BlockParams, ValidatorParams};

    #[test]
    fn should_preserve_threshold_presence_across_commits_and_reject_corrupt_records() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let version = &TEST_PLATFORM_V8;
        for threshold in [None, Some(0), Some(100)] {
            let params = ConsensusParams {
                validator: Some(ValidatorParams {
                    voting_power_threshold: threshold,
                    pub_key_types: vec!["bls12381".into()],
                }),
                ..Default::default()
            };
            let tx = platform.drive.grove.start_transaction();
            platform
                .store_consensus_params(&params, &tx, version)
                .unwrap();
            platform.drive.grove.commit_transaction(tx).value.unwrap();
            assert_eq!(
                platform.fetch_consensus_params(None, version).unwrap(),
                Some(params)
            );
        }
        let tx = platform.drive.grove.start_transaction();
        platform
            .drive
            .store_consensus_params_bytes(&[0xff], &tx, version)
            .unwrap();
        assert!(matches!(
            platform.fetch_consensus_params(Some(&tx), version),
            Err(Error::Execution(ExecutionError::CorruptedCachedState(_)))
        ));
    }

    #[test]
    fn should_require_a_consensus_params_record_only_after_activation() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        for protocol in 1..=15 {
            let version = PlatformVersion::get(protocol).unwrap();
            assert_eq!(
                platform.effective_max_witness_bytes(None, version).unwrap(),
                0
            );
        }
        let version = PlatformVersion::latest();
        let tx = platform.drive.grove.start_transaction();
        for transaction in [None, Some(&tx)] {
            assert!(matches!(
                platform.effective_max_witness_bytes(transaction, version),
                Err(Error::Execution(ExecutionError::CorruptedCachedState(message)))
                    if message == "missing active consensus parameter record"
            ));
        }
    }

    #[test]
    fn should_resolve_effective_max_witness_bytes_from_record() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let version = PlatformVersion::latest();

        for (stored, expected) in [(131_072, 131_072), (0, 0), (-1, 0)] {
            let tx = platform.drive.grove.start_transaction();
            platform
                .store_consensus_params(
                    &ConsensusParams {
                        block: Some(BlockParams {
                            max_witness_bytes: stored,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    &tx,
                    version,
                )
                .unwrap();
            assert_eq!(
                platform
                    .effective_max_witness_bytes(Some(&tx), version)
                    .unwrap(),
                expected
            );
        }

        let tx = platform.drive.grove.start_transaction();
        platform
            .store_consensus_params(&ConsensusParams::default(), &tx, version)
            .unwrap();
        assert!(matches!(
            platform.effective_max_witness_bytes(Some(&tx), version),
            Err(Error::Execution(ExecutionError::CorruptedCachedState(_)))
        ));
    }
}
