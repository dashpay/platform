mod v0;
mod v1;
mod v2;
mod v3;

// Private helpers belong to the generation that uses them, except
// `without_operator_payout_changes` and `drop_unchanged_operator_keys`, which v0 and v1 share,
// and `is_basic_re_encoding_of_legacy_key`, which v0, v1, v2 and v3 share.

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::update_state_masternode_list_outcome;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::{CoreRPCLike, V24_COINBASE_PAYLOAD_VERSION};
use dpp::bls::PublicKey as BlsPublicKey;
use dpp::dashcore::ProTxHash;
use dpp::dashcore_rpc::dashcore_rpc_json::{DMNStateDiff, MasternodeListDiff, MasternodeListItem};
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use std::collections::BTreeMap;

/// The Core diff without the operator payouts of its updated masternodes.
///
/// The generations calling this take operator payouts only from full masternode states
/// (`added_mns`), never from an updated masternode's diff: the stored list and the operator
/// identities' TRANSFER keys of every block they processed follow from that, so a diff's
/// operator payout must not reach them.
fn without_operator_payout_changes(mut masternode_diff: MasternodeListDiff) -> MasternodeListDiff {
    for (_, state_diff) in &mut masternode_diff.updated_mns {
        state_diff.operator_payout_address = None;
    }
    masternode_diff
}

/// The first byte of the point at infinity, which has the same 48 bytes in both schemes.
const BLS_INFINITY_FIRST_BYTE: u8 = 0xc0;
/// The legacy scheme's only flag: bit 7 of the first byte is the sign of y. Bits 5 and 6 are
/// clear in every legacy encoding but the point at infinity.
const LEGACY_SIGN_BIT: u8 = 0x80;
const LEGACY_CLEAR_BITS: u8 = 0x60;
/// The basic scheme flags a compressed point in bit 7 and the sign of y in bit 5.
const BASIC_COMPRESSION_BIT: u8 = 0x80;
const BASIC_SIGN_BIT: u8 = 0x20;

/// Whether `new` is the basic-scheme encoding of the BLS public key that `old` encodes in the
/// legacy scheme. The verdict decides whether a masternode keeps its operator identity, so the
/// encodings it accepts are pinned by tests. `update_state_masternode_list` v0, v1, v2 and v3
/// use it, so a change of behaviour here needs new generations of all four.
///
/// The legacy flags are moved to their basic-scheme positions and the result must decode as a
/// basic-scheme key: an x coordinate below the field modulus, a point on the curve and in the
/// prime-order subgroup, or the point at infinity.
fn is_basic_re_encoding_of_legacy_key(old: &[u8], new: &[u8]) -> bool {
    let Ok(mut basic) = <[u8; 48]>::try_from(old) else {
        return false;
    };
    if basic[0] != BLS_INFINITY_FIRST_BYTE {
        let negative = basic[0] & LEGACY_SIGN_BIT != 0;
        basic[0] &= !LEGACY_SIGN_BIT;
        if basic[0] & LEGACY_CLEAR_BITS != 0 {
            return false;
        }
        basic[0] |= BASIC_COMPRESSION_BIT;
        if negative {
            basic[0] |= BASIC_SIGN_BIT;
        }
    }
    BlsPublicKey::try_from(basic.as_slice()).is_ok_and(|key| key.to_bytes().as_slice() == new)
}

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Applies Core's masternode list diff up to `core_block_height` to the full masternode list,
    /// the evonode list and the validator sets of `state`.
    ///
    /// # Parameters
    ///
    /// * `state` - The platform state of the block being executed, which the diff is applied to.
    /// * `core_block_height` - The Core height the diff ends at.
    /// * `start_from_scratch` - Whether to take Core's full list instead of the diff from the last
    ///   committed Core height.
    /// * `transaction` - The current GroveDB transaction. Generations 0 and 1 read nothing from
    ///   GroveDB.
    /// * `platform_version` - The protocol version governing the update.
    ///
    /// # Returns
    ///
    /// * The diff the masternode identities are updated from and the masternodes it removed, or an
    ///   error when Core's answer cannot be fetched or used.
    pub(super) fn update_state_masternode_list(
        &self,
        state: &mut PlatformState,
        core_block_height: u32,
        start_from_scratch: bool,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<update_state_masternode_list_outcome::v0::UpdateStateMasternodeListOutcome, Error>
    {
        match platform_version
            .drive_abci
            .methods
            .core_based_updates
            .update_state_masternode_list
        {
            0 => self.update_state_masternode_list_v0(state, core_block_height, start_from_scratch),
            1 => self.update_state_masternode_list_v1(state, core_block_height, start_from_scratch),
            2 => self.update_state_masternode_list_v2(
                state,
                core_block_height,
                start_from_scratch,
                transaction,
                platform_version,
            ),
            3 => self.update_state_masternode_list_v3(
                state,
                core_block_height,
                start_from_scratch,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "update_state_masternode_list".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }

    /// Clears `pub_key_operator` in each entry of `updated_mns` whose reported key is the key
    /// `masternode_list` already holds for that masternode: the same bytes, or the basic-scheme
    /// encoding of the key the stored bytes encode in the legacy scheme.
    ///
    /// Once DEPLOYMENT_V24 is active, Dash Core re-serializes a legacy-scheme operator key in the
    /// basic scheme when it raises a masternode's state version, and reports the new bytes as a
    /// changed key. The key is the same. Platform keeps the stored bytes, which its operator
    /// identity's id is derived from, so the masternode keeps that identity. While V24 is not
    /// active at `core_block_height`, every entry stays as Core reports it, so blocks at earlier
    /// Core heights execute as they always have.
    ///
    /// The stored operator key therefore depends on the list's history: a list rebuilt from
    /// Core's full listing holds Core's bytes instead.
    ///
    /// Core is asked whether V24 is active only when an entry would be cleared, at most once.
    ///
    /// Used by `update_state_masternode_list` v0 and v1, so a change of behaviour here needs new
    /// generations of both.
    fn drop_unchanged_operator_keys(
        &self,
        masternode_list: &BTreeMap<ProTxHash, MasternodeListItem>,
        core_block_height: u32,
        updated_mns: &mut [(ProTxHash, DMNStateDiff)],
    ) -> Result<(), Error> {
        let mut v24_active = false;
        for (pro_tx_hash, state_diff) in updated_mns.iter_mut() {
            let (Some(masternode), Some(new_key)) = (
                masternode_list.get(pro_tx_hash),
                state_diff.pub_key_operator.as_deref(),
            ) else {
                continue;
            };
            let stored_key = masternode.state.pub_key_operator.as_slice();
            if new_key != stored_key && !is_basic_re_encoding_of_legacy_key(stored_key, new_key) {
                continue;
            }
            if !v24_active {
                // Every block at a Core height Platform follows carries a coinbase payload.
                let version = self
                    .core_rpc
                    .get_coinbase_payload_version(core_block_height)?
                    .ok_or_else(|| {
                        ExecutionError::DashCoreBadResponseError(format!(
                            "the coinbase of the block at core height {core_block_height} has no payload"
                        ))
                    })?;
                if version < V24_COINBASE_PAYLOAD_VERSION {
                    return Ok(());
                }
                v24_active = true;
            }
            state_diff.pub_key_operator = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::platform_types::masternode::payout_address::stored_payout_address;
    use super::{is_basic_re_encoding_of_legacy_key, without_operator_payout_changes};
    use crate::error::execution::ExecutionError;
    use crate::error::Error;
    use crate::execution::platform_events::core_based_updates::update_masternode_list::operator_key_encoding_tests::{
        bytes, diff_entry, key_and_negation, pro_tx_hash, recorded_masternodes, MN_L1,
        MN_L1_BASIC_KEY, MN_L1_LEGACY_KEY, MN_L2, MN_L2_BASIC_KEY, MN_L2_LEGACY_KEY, MN_L3,
        MN_L3_NEW_KEY, MN_L4,
    };
    use crate::config::PlatformConfig;
    use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
    use crate::rpc::core::V24_COINBASE_PAYLOAD_VERSION;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::dashcore::{Network, ProTxHash};
    use dpp::dashcore_rpc::dashcore_rpc_json::{DMNStateDiff, MasternodeListDiff};
    use dpp::dashcore_rpc::Error as CoreRpcError;
    use dpp::version::PlatformVersion;
    use platform_version::version::FeatureVersion;
    use serde_json::json;
    use std::str::FromStr;

    /// An operator key as Dash Core v24.0.0-rc.3 printed it before and after re-encoding it, with
    /// the legacy sign bit clear and set.
    const CORE_RE_ENCODINGS: [(&str, &str); 2] = [
        (MN_L1_LEGACY_KEY, MN_L1_BASIC_KEY),
        (MN_L2_LEGACY_KEY, MN_L2_BASIC_KEY),
    ];

    /// The BLS12-381 base field modulus, big-endian: no field element, so no x coordinate.
    const FIELD_MODULUS: &str = "1a0111ea397fe69a4b1ba7b6434bacd764774b84f38512bf6730d2a0f6b0f6241eabfffeb153ffffb9feffffffffaaab";

    #[test]
    fn should_recognise_the_basic_encoding_of_a_legacy_key_as_core_prints_it() {
        for (i, (legacy, _)) in CORE_RE_ENCODINGS.iter().enumerate() {
            for (j, (_, basic)) in CORE_RE_ENCODINGS.iter().enumerate() {
                assert_eq!(
                    is_basic_re_encoding_of_legacy_key(&bytes(legacy), &bytes(basic)),
                    i == j,
                    "{legacy} -> {basic}"
                );
            }
        }
        for (legacy, basic) in CORE_RE_ENCODINGS {
            let (legacy, basic) = (bytes(legacy), bytes(basic));
            assert!(!is_basic_re_encoding_of_legacy_key(&basic, &legacy));
            assert!(!is_basic_re_encoding_of_legacy_key(&legacy, &legacy));
            assert!(!is_basic_re_encoding_of_legacy_key(&basic, &basic));
            assert!(!is_basic_re_encoding_of_legacy_key(&legacy, &basic[..47]));
        }
    }

    /// Bytes that are not a legacy-scheme public key never match.
    #[test]
    fn should_not_recognise_bytes_that_are_not_a_legacy_key() {
        let basic = bytes(MN_L1_BASIC_KEY);
        // The null key Core prints for a revoked operator; it reads as a curve point outside the
        // prime-order subgroup.
        let null_key = vec![0u8; 48];
        let mut sign_set_x_zero = vec![0u8; 48];
        sign_set_x_zero[0] = 0x80;
        let mut bit_6_set = bytes(MN_L1_LEGACY_KEY);
        bit_6_set[0] |= 0x40;
        let mut bit_5_set = bytes(MN_L1_LEGACY_KEY);
        bit_5_set[0] |= 0x20;
        let mut too_long = bytes(MN_L1_LEGACY_KEY);
        too_long.push(0);
        for old in [
            null_key,
            sign_set_x_zero,
            bytes(FIELD_MODULUS),
            bit_6_set,
            bit_5_set,
            vec![],
            bytes(MN_L1_LEGACY_KEY)[..47].to_vec(),
            too_long,
        ] {
            for new in [basic.clone(), old.clone()] {
                assert!(
                    !is_basic_re_encoding_of_legacy_key(&old, &new),
                    "{} -> {}",
                    hex::encode(&old),
                    hex::encode(&new)
                );
            }
        }
    }

    /// The point at infinity has one encoding in both schemes, so it matches only itself, where
    /// the bytes are unchanged anyway.
    #[test]
    fn should_recognise_the_point_at_infinity_only_as_itself() {
        let mut infinity = vec![0u8; 48];
        infinity[0] = 0xc0;
        assert!(is_basic_re_encoding_of_legacy_key(&infinity, &infinity));
        assert!(!is_basic_re_encoding_of_legacy_key(
            &infinity,
            &bytes(MN_L1_BASIC_KEY)
        ));
    }

    /// The bytes alone do not tell which scheme a stored key is in: a basic-scheme key whose sign
    /// bit is clear also decodes in the legacy scheme, to its negation. So the predicate holds for
    /// a key and its negation too; whoever holds the secret of one holds the secret of the other.
    #[test]
    fn should_hold_for_a_basic_key_with_a_clear_sign_bit_and_its_negation() {
        let (key, negation) = key_and_negation(7);
        assert_eq!(key[0] & 0x20, 0);
        assert!(is_basic_re_encoding_of_legacy_key(&key, &negation));
        // The negation's sign bit is set, so it does not decode in the legacy scheme.
        assert!(!is_basic_re_encoding_of_legacy_key(&negation, &key));
    }

    /// One entry of each kind, as one Core diff: MN_L1's key re-encoded with a voting address
    /// change, MN_L2's key unchanged with a service change, MN_L3's key replaced and MN_L4's key
    /// revoked.
    fn updated_mns() -> Vec<(ProTxHash, DMNStateDiff)> {
        vec![
            (
                pro_tx_hash(MN_L1),
                diff_entry(json!({
                    "pubKeyOperator": MN_L1_BASIC_KEY,
                    "votingAddress": "yd59MzNMSWf5LdNE9qxZGrcFeR2BzjuqM2",
                })),
            ),
            (
                pro_tx_hash(MN_L2),
                diff_entry(json!({
                    "pubKeyOperator": MN_L2_LEGACY_KEY,
                    "service": "127.0.0.1:30009",
                })),
            ),
            (
                pro_tx_hash(MN_L3),
                diff_entry(json!({ "pubKeyOperator": MN_L3_NEW_KEY })),
            ),
            (
                pro_tx_hash(MN_L4),
                diff_entry(json!({ "pubKeyOperator": "00".repeat(48) })),
            ),
        ]
    }

    /// While V24 is active at the block's Core height, the re-encoded and the unchanged key are
    /// cleared, and nothing else: their other fields, the replaced key and the revocation stay.
    /// Before V24 nothing changes. Core is asked once, about the block's Core height.
    #[test]
    fn should_clear_unchanged_operator_keys_only_while_v24_is_active() {
        let masternodes = recorded_masternodes();
        for (coinbase_payload_version, cleared) in [
            (V24_COINBASE_PAYLOAD_VERSION - 1, false),
            (V24_COINBASE_PAYLOAD_VERSION, true),
        ] {
            let mut platform = TestPlatformBuilder::new().build_with_mock_rpc();
            // Without the default answers, which would shadow the ones set here.
            platform.core_rpc.checkpoint();
            platform
                .core_rpc
                .expect_get_coinbase_payload_version()
                .withf(|core_height| *core_height == 401)
                .times(1)
                .returning(move |_| Ok(Some(coinbase_payload_version)));
            let mut entries = updated_mns();
            platform
                .drop_unchanged_operator_keys(&masternodes, 401, &mut entries)
                .expect("expected to normalize the diff");
            let mut expected = updated_mns();
            if cleared {
                expected[0].1.pub_key_operator = None;
                expected[1].1.pub_key_operator = None;
            }
            assert_eq!(
                entries, expected,
                "coinbase payload version {coinbase_payload_version}"
            );
        }
    }

    /// A Core error, or a coinbase without a payload, fails the update instead of being read as
    /// V24 not being active, and leaves the entries as reported.
    #[test]
    fn should_fail_when_core_cannot_say_whether_v24_is_active() {
        let masternodes = recorded_masternodes();
        for answer in [
            Err(CoreRpcError::UnexpectedStructure("refused".to_string())),
            Ok(None),
        ] {
            let mut platform = TestPlatformBuilder::new().build_with_mock_rpc();
            // Without the default answers, which would shadow the ones set here.
            platform.core_rpc.checkpoint();
            let expect_none = answer.is_ok();
            platform
                .core_rpc
                .expect_get_coinbase_payload_version()
                .times(1)
                .return_once(move |_| answer);
            let mut entries = updated_mns();
            let result = platform.drop_unchanged_operator_keys(&masternodes, 401, &mut entries);
            if expect_none {
                assert!(matches!(
                    result,
                    Err(Error::Execution(ExecutionError::DashCoreBadResponseError(
                        _
                    )))
                ));
            } else {
                assert!(result.is_err());
            }
            assert_eq!(entries, updated_mns());
        }
    }

    /// A real key change, an entry without a key and an entry for a masternode Platform does not
    /// list are kept as reported, without asking Core.
    #[test]
    fn should_keep_other_entries_without_asking_core() {
        let masternodes = recorded_masternodes();
        let mut platform = TestPlatformBuilder::new().build_with_mock_rpc();
        // Without the default answers, so asking Core fails the test.
        platform.core_rpc.checkpoint();
        let unlisted = ProTxHash::from_str(&"11".repeat(32)).expect("expected a pro tx hash");
        let mut entries = vec![
            (
                pro_tx_hash(MN_L1),
                diff_entry(json!({ "pubKeyOperator": MN_L2_BASIC_KEY })),
            ),
            (
                pro_tx_hash(MN_L2),
                diff_entry(json!({ "service": "127.0.0.1:30009" })),
            ),
            (
                unlisted,
                diff_entry(json!({ "pubKeyOperator": MN_L1_BASIC_KEY })),
            ),
        ];
        let reported = entries.clone();
        platform
            .drop_unchanged_operator_keys(&masternodes, 401, &mut entries)
            .expect("expected to normalize the diff");
        assert_eq!(entries, reported);
    }

    /// v0 and v1 drop operator payouts from a fetched diff and then the operator keys Core
    /// re-encoded. The first reads nothing and writes only `operator_payout_address`; the second
    /// reads the stored list and `pub_key_operator`, asks Core only about entries it would clear,
    /// and writes only `pub_key_operator`. So the diff they apply is the same whichever runs first,
    /// also for entries that carry an operator payout and a re-encoded or unchanged key at once.
    #[test]
    fn should_normalize_a_diff_the_same_whichever_normalization_runs_first() {
        let masternodes = recorded_masternodes();
        let reported = MasternodeListDiff {
            base_height: 400,
            block_height: 401,
            added_mns: vec![],
            removed_mns: vec![],
            updated_mns: updated_mns()
                .into_iter()
                .map(|(pro_tx_hash, state_diff)| {
                    (
                        pro_tx_hash,
                        DMNStateDiff {
                            operator_payout_address: Some(Some(stored_payout_address([0x81; 20]))),
                            ..state_diff
                        },
                    )
                })
                .collect(),
        };
        let mut platform = TestPlatformBuilder::new().build_with_mock_rpc();
        // Without the default answers, which would shadow the ones set here.
        platform.core_rpc.checkpoint();
        platform
            .core_rpc
            .expect_get_coinbase_payload_version()
            .times(2)
            .returning(|_| Ok(Some(V24_COINBASE_PAYLOAD_VERSION)));

        let mut payouts_first = without_operator_payout_changes(reported.clone());
        platform
            .drop_unchanged_operator_keys(&masternodes, 401, &mut payouts_first.updated_mns)
            .expect("expected to normalize the diff");

        let mut keys_first = reported;
        platform
            .drop_unchanged_operator_keys(&masternodes, 401, &mut keys_first.updated_mns)
            .expect("expected to normalize the diff");
        let keys_first = without_operator_payout_changes(keys_first);

        let mut expected = updated_mns();
        expected[0].1.pub_key_operator = None;
        expected[1].1.pub_key_operator = None;
        assert_eq!(payouts_first.updated_mns, expected);
        assert_eq!(keys_first.updated_mns, expected);
    }

    /// When a re-encoded operator key and an operator payout are the only stored fields a diff
    /// changes, v0 and v1 drop both before they check whether the diff changes the stored list.
    /// So the block keeps the masternode lists as they were, leaves the platform state clean, and
    /// hands the identity updates an entry with neither.
    #[test]
    fn should_leave_the_state_clean_when_a_diff_only_re_encodes_a_key_and_sets_an_operator_payout()
    {
        let mn_l2 = pro_tx_hash(MN_L2);
        let listed = recorded_masternodes()
            .remove(&mn_l2)
            .expect("expected MN_L2 in the recording");
        let reported = DMNStateDiff {
            operator_payout_address: Some(Some(stored_payout_address([0x81; 20]))),
            ..diff_entry(json!({ "pubKeyOperator": MN_L2_BASIC_KEY, "lastPaidHeight": 401 }))
        };
        for (generation, platform_version) in [
            (
                0,
                PlatformVersion::get(13).expect("expected protocol version 13"),
            ),
            (1, PlatformVersion::latest()),
        ] {
            let mut platform = TestPlatformBuilder::new().build_with_mock_rpc();
            // Without the default answers, which would shadow the ones set here.
            platform.core_rpc.checkpoint();
            let reported = reported.clone();
            platform
                .core_rpc
                .expect_get_protx_diff_with_masternodes()
                .times(1)
                .returning(move |base_block, block| {
                    Ok(MasternodeListDiff {
                        base_height: base_block.unwrap_or_default(),
                        block_height: block,
                        added_mns: vec![],
                        removed_mns: vec![],
                        updated_mns: vec![(mn_l2, reported.clone())],
                    })
                });
            platform
                .core_rpc
                .expect_get_coinbase_payload_version()
                .times(1)
                .returning(|_| Ok(Some(V24_COINBASE_PAYLOAD_VERSION)));
            let mut state = PlatformState::default_with_protocol_versions(
                platform_version.protocol_version,
                platform_version.protocol_version,
                &PlatformConfig::default_for_network(Network::Testnet),
            )
            .expect("expected a platform state");
            state.insert_masternode(listed.clone());
            state.mark_saved();
            let before = state.full_masternode_list().clone();

            let outcome = if generation == 0 {
                platform.update_state_masternode_list_v0(&mut state, 401, false)
            } else {
                platform.update_state_masternode_list_v1(&mut state, 401, false)
            }
            .expect("expected to update the masternode list");

            assert!(!state.heavy_fields_dirty, "v{generation}");
            assert!(state.masternode_changes.is_empty(), "v{generation}");
            assert_eq!(state.full_masternode_list(), &before, "v{generation}");
            assert_eq!(
                outcome.masternode_list_diff.updated_mns,
                vec![(mn_l2, diff_entry(json!({ "lastPaidHeight": 401 })))],
                "v{generation}"
            );
        }
    }

    #[test]
    fn should_refuse_a_generation_it_does_not_know() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive_abci
            .methods
            .core_based_updates
            .update_state_masternode_list = FeatureVersion::MAX;
        let mut state = platform.state.load().as_ref().clone();
        let transaction = platform.drive.grove.start_transaction();

        let result = platform.update_state_masternode_list(
            &mut state,
            401,
            false,
            &transaction,
            &platform_version,
        );

        assert_matches!(
            result.map(|_| ()),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: FeatureVersion::MAX,
                ..
            }))
        );
    }
}
