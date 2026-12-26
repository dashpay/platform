#[cfg(test)]
mod tests {
    use crate::execution::run_chain_for_strategy;
    use crate::strategy::CoreHeightIncrease::RandomCoreHeightIncrease;
    use crate::strategy::{MasternodeListChangesStrategy, NetworkStrategy};
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::QuorumHash;
    use dpp::version::PlatformVersion;
    use drive::drive::system::block_schedule::{BlockSchedule, ValidatorTerms};
    use drive_abci::config::{
        ChainLockConfig, InstantLockConfig, PlatformConfig, PlatformTestConfig, ValidatorSetConfig,
    };
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::test::helpers::setup::TestPlatformBuilder;
    use std::collections::BTreeSet;
    use strategy_tests::frequency::Frequency;

    const QUORUM_SIZE: u16 = 10;
    const HOUR_MS: u64 = 3_600_000;
    const BLOCK_MS: u64 = 60_000;

    fn often(chance: f64) -> Frequency {
        Frequency {
            times_per_block_range: 1..2,
            chance_per_block: Some(chance),
        }
    }

    /// Masternodes are banned, revived and removed while quorums come and go. Whoever ran out of
    /// turns, was banned or left: the list of a term stays, and the next term starts in time.
    #[tokio::test]
    async fn should_keep_the_validators_of_a_term_while_masternodes_change() {
        let strategy = NetworkStrategy {
            total_hpmns: 100,
            validator_quorum_count: 24,
            chain_lock_quorum_count: 24,
            core_height_increase: RandomCoreHeightIncrease(Frequency {
                times_per_block_range: 1..2,
                chance_per_block: None,
            }),
            proposer_strategy: MasternodeListChangesStrategy {
                banned_hpmns: often(0.3),
                unbanned_hpmns: often(0.2),
                removed_hpmns: often(0.03),
                ..Default::default()
            },
            rotate_quorums: true,
            ..Default::default()
        };
        let config = PlatformConfig {
            validator_set: ValidatorSetConfig {
                quorum_size: QUORUM_SIZE,
                ..Default::default()
            },
            chain_lock: ChainLockConfig::default_100_67(),
            instant_lock: InstantLockConfig::default_100_67(),
            block_spacing_ms: BLOCK_MS,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let outcome = run_chain_for_strategy(
            &mut platform,
            500,
            strategy,
            config,
            21,
            &mut None,
            &mut None,
        )
        .await;

        let state = outcome.abci_app.platform.state.load();
        let updates = &outcome.validator_set_updates;
        // The first block hands over to the fixed list of the quorum that is there.
        let starts: Vec<u64> = updates.keys().copied().collect();
        assert!(starts.len() >= 6, "{starts:?}");
        let hour = HOUR_MS / BLOCK_MS;
        let terms: Vec<_> = starts[1..]
            .windows(2)
            .map(|terms| {
                let quorum = updates[&terms[0]].quorum_hash.as_slice();
                let quorum = QuorumHash::from_slice(quorum).expect("a quorum hash");
                let is_known = state.validator_sets().contains_key(&quorum);
                (terms[0], terms[1] - terms[0], is_known)
            })
            .collect();
        for (_, blocks, is_known) in &terms {
            assert!(*blocks <= hour + 2 * u64::from(QUORUM_SIZE), "{terms:?}");
            // Only a quorum that Dash Core drops makes way before its hour is over.
            assert!(*blocks >= hour || !is_known, "{terms:?}");
        }
        let quorums: Vec<_> = updates.values().map(|update| &update.quorum_hash).collect();
        assert!(quorums.windows(2).skip(1).all(|pair| pair[0] != pair[1]));
        for update in updates.values() {
            assert!(update.validator_updates.len() >= 7, "too few could decide");
        }

        let version = PlatformVersion::latest();
        let drive = &outcome.abci_app.platform.drive;
        let schedule = drive.fetch_block_schedule(None, version).unwrap();
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            panic!("no schedule");
        };
        let terms = drive.fetch_validator_terms(None, version).unwrap();
        let terms = terms.expect("the validators of the last term");
        let ValidatorTerms::V0(kept) = &terms;
        assert!(kept.len() <= 2);
        let term = terms
            .term(schedule.rules[1].term)
            .expect("the next block's");
        assert_eq!(
            state.current_validator_set_quorum_hash()[..],
            term.quorum_hash
        );
        let last = updates.values().next_back().expect("an update");
        assert_eq!(last.quorum_hash, term.quorum_hash);
        let sent = last.validator_updates.iter();
        let sent: BTreeSet<_> = sent.map(|one| one.pro_tx_hash.clone()).collect();
        let kept = term.members.iter();
        let kept: BTreeSet<_> = kept.map(|one| one.pro_tx_hash.to_vec()).collect();
        assert_eq!(sent, kept);
        // Some of them were banned when the term was settled.
        let has_voters = |terms: &ValidatorTerms| {
            let ValidatorTerms::V0(terms) = terms;
            let mut members = terms.iter().flat_map(|term| &term.members);
            members.any(|member| !member.proposes)
        };
        assert!(has_voters(&terms));
    }
}
