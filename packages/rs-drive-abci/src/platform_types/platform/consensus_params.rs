use dpp::version::PlatformVersion;
use tenderdash_abci::consensus_params::hashed_params_v2_hash;
use tenderdash_abci::proto::types::version_params::ConsensusVersion;
use tenderdash_abci::proto::types::ConsensusParams;

/// Tenderdash consensus v3 reserves 1 MiB of the 100 MiB ABCI message for framing.
const MAX_COMBINED_BLOCK_AND_WITNESS_BYTES: i64 = 99 * 1024 * 1024;

/// Allow one maximum-size transition plus the witness entry tag and length prefix.
fn min_max_witness_bytes(platform_version: &PlatformVersion) -> Result<i64, String> {
    let limits = &platform_version.system_limits;
    limits
        .max_state_transition_size
        .max(limits.max_contract_state_transition_size)
        .checked_add(4)
        .and_then(|bytes| i64::try_from(bytes).ok())
        .ok_or_else(|| "minimum block.max_witness_bytes exceeds the consensus field range".into())
}

/// The consensus version of complete parameters. A chain whose blocks are ordered ahead takes that
/// up after its first block, which cannot have an order but may ask for its seed.
pub(crate) fn activation_consensus_version(platform_version: &PlatformVersion) -> i32 {
    match platform_version.consensus.ordering {
        Some(_) => ConsensusVersion::ConsensusVersion4 as i32,
        None => i32::from(platform_version.consensus.tenderdash_consensus_version),
    }
}

/// Both a full genesis and a version-raising response must be complete.
/// The commitment alone does not distinguish omitted fields from their zero values.
pub(crate) fn validate_activation_params(
    params: &ConsensusParams,
    platform_version: &PlatformVersion,
) -> Result<[u8; 32], String> {
    let version = params
        .version
        .ok_or("version must be stated")?
        .consensus_version;
    let expected_consensus_version = activation_consensus_version(platform_version);
    if version != expected_consensus_version {
        return Err(format!(
            "consensus version {version}, expected {expected_consensus_version} at activation"
        ));
    }
    let block = params.block.ok_or("block must be stated")?;
    for (name, value) in [
        ("max_bytes", block.max_bytes),
        ("max_witness_bytes", block.max_witness_bytes),
        ("witness_retention", block.witness_retention),
    ] {
        if value <= 0 {
            return Err(format!("block.{name} must be positive (got {value})"));
        }
    }
    let minimum = min_max_witness_bytes(platform_version)?;
    if block.max_witness_bytes < minimum {
        return Err(format!(
            "block.max_witness_bytes must be at least {minimum} (got {})",
            block.max_witness_bytes
        ));
    }
    if block.max_bytes > MAX_COMBINED_BLOCK_AND_WITNESS_BYTES - block.max_witness_bytes {
        return Err(format!(
            "block.max_bytes and block.max_witness_bytes together exceed {MAX_COMBINED_BLOCK_AND_WITNESS_BYTES} bytes"
        ));
    }
    validate_consensus_params_record(params)
}

/// An ordinary update may retain a zero witness limit, but the merged record must
/// still contain every group and all fields with presence.
pub(crate) fn validate_consensus_params_record(
    params: &ConsensusParams,
) -> Result<[u8; 32], String> {
    params.block.ok_or("block must be stated")?;
    if params
        .validator
        .as_ref()
        .and_then(|v| v.voting_power_threshold)
        .is_none()
    {
        return Err("validator.threshold must be stated".into());
    }
    let hash = hashed_params_v2_hash(params).map_err(|error| error.to_string())?;
    let evidence = params.evidence.ok_or("evidence must be stated")?;
    let synchrony = params.synchrony.ok_or("synchrony must be stated")?;
    let timeout = params.timeout.ok_or("timeout must be stated")?;
    params.abci.ok_or("abci must be stated")?;
    // The hash checks the version, valid nanosecond encodings and both liveness timeouts.
    for (name, duration) in [
        ("evidence.max_age_duration", evidence.max_age_duration),
        ("synchrony.message_delay", synchrony.message_delay),
        ("synchrony.precision", synchrony.precision),
        ("timeout.propose", timeout.propose),
        ("timeout.propose_delta", timeout.propose_delta),
        ("timeout.vote", timeout.vote),
        ("timeout.vote_delta", timeout.vote_delta),
    ] {
        if !duration.is_some_and(|d| d.seconds > 0 || d.nanos > 0) {
            return Err(format!("{name} must be stated and positive"));
        }
    }
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::fixture::abci::complete_consensus_params;
    use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
    use tenderdash_abci::proto::google::protobuf::Duration;

    #[track_caller]
    fn assert_invalid_when(change: impl FnOnce(&mut ConsensusParams)) {
        let mut params = complete_consensus_params(0);
        change(&mut params);
        assert_invalid(&params);
    }

    #[track_caller]
    fn assert_invalid(params: &ConsensusParams) {
        assert!(validate_activation_params(params, &TEST_PLATFORM_V8).is_err());
        assert!(validate_consensus_params_record(params).is_err());
    }

    #[test]
    fn should_return_the_canonical_hash_for_complete_params() {
        for threshold in [0, u64::MAX] {
            let params = complete_consensus_params(threshold);
            let hash = hashed_params_v2_hash(&params).unwrap();
            assert_eq!(
                validate_activation_params(&params, &TEST_PLATFORM_V8),
                Ok(hash)
            );
            assert_eq!(validate_consensus_params_record(&params), Ok(hash));
        }
    }

    #[test]
    fn should_require_every_group() {
        assert_invalid_when(|p| p.block = None);
        assert_invalid_when(|p| p.evidence = None);
        assert_invalid_when(|p| p.validator = None);
        assert_invalid_when(|p| p.version = None);
        assert_invalid_when(|p| p.synchrony = None);
        assert_invalid_when(|p| p.timeout = None);
        assert_invalid_when(|p| p.abci = None);
    }

    #[test]
    fn should_require_an_explicit_voting_power_threshold_even_when_zero() {
        let mut params = complete_consensus_params(0);
        let hash = hashed_params_v2_hash(&params).unwrap();
        params.validator.as_mut().unwrap().voting_power_threshold = None;
        assert_eq!(hashed_params_v2_hash(&params).unwrap(), hash);
        assert_invalid(&params);
    }

    #[test]
    fn should_bound_the_combined_block_and_witness_size_at_activation() {
        let platform_version = PlatformVersion::latest();
        let mut params = complete_consensus_params(0);
        params.version.as_mut().unwrap().consensus_version =
            activation_consensus_version(platform_version);
        params.block.as_mut().unwrap().max_witness_bytes = 1_048_576;
        for (size, valid) in [
            (0, false),
            (98 * 1_048_576, true),
            (98 * 1_048_576 + 1, false),
            (i64::MAX, false),
        ] {
            params.block.as_mut().unwrap().max_bytes = size;
            assert_eq!(
                validate_activation_params(&params, platform_version).is_ok(),
                valid
            );
        }
    }

    #[test]
    fn should_require_positive_witness_values_at_activation() {
        for value in [-1, 0] {
            let mut params = complete_consensus_params(0);
            params.block.as_mut().unwrap().max_witness_bytes = value;
            assert!(validate_activation_params(&params, &TEST_PLATFORM_V8).is_err());

            let mut params = complete_consensus_params(0);
            params.block.as_mut().unwrap().witness_retention = value;
            assert!(validate_activation_params(&params, &TEST_PLATFORM_V8).is_err());
        }
    }

    #[test]
    fn should_allow_a_zero_witness_limit_in_a_merged_record() {
        let mut params = complete_consensus_params(0);
        params.block.as_mut().unwrap().max_witness_bytes = 0;
        assert_eq!(
            validate_consensus_params_record(&params),
            Ok(hashed_params_v2_hash(&params).unwrap())
        );
    }

    #[test]
    fn should_reject_missing_or_non_positive_durations() {
        for duration in [
            None,
            Some(Duration::default()),
            Some(Duration {
                seconds: 0,
                nanos: -1,
            }),
        ] {
            assert_invalid_when(|p| p.evidence.as_mut().unwrap().max_age_duration = duration);
            assert_invalid_when(|p| p.synchrony.as_mut().unwrap().message_delay = duration);
            assert_invalid_when(|p| p.synchrony.as_mut().unwrap().precision = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().propose = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().propose_delta = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().vote = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().vote_delta = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().proposer_heartbeat = duration);
            assert_invalid_when(|p| p.timeout.as_mut().unwrap().proposer_silence = duration);
        }
    }

    #[test]
    fn should_require_the_exact_consensus_version_before_hashing() {
        let mut params = complete_consensus_params(0);
        for (actual, expected) in [(3, 4), (4, 3)] {
            params.version.as_mut().unwrap().consensus_version = actual;
            let mut version = TEST_PLATFORM_V8;
            version.consensus.tenderdash_consensus_version = expected;
            let error = validate_activation_params(&params, &version).unwrap_err();
            assert!(error.contains(&format!("consensus version {actual}, expected {expected}")));
        }
    }

    #[test]
    fn should_use_the_larger_limit_and_refuse_an_unrepresentable_minimum() {
        let mut version = TEST_PLATFORM_V8;
        version.system_limits.max_state_transition_size = 120_000;
        assert_eq!(min_max_witness_bytes(&version), Ok(120_004));
        for limit in [i64::MAX as u64, u64::MAX] {
            version.system_limits.max_state_transition_size = limit;
            assert!(min_max_witness_bytes(&version).is_err());
        }
    }

    #[test]
    fn should_reject_unsupported_consensus_versions() {
        for version in [2, 5] {
            let mut params = complete_consensus_params(0);
            params.version.as_mut().unwrap().consensus_version = version;
            assert_invalid(&params);
        }
    }
}
