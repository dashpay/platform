use crate::drive::tokens::distribution::queries::QueryPreProgrammedDistributionStartAt;
use crate::drive::tokens::paths::token_pre_programmed_distributions_identity_last_claimed_time_path_vec;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::balances::credits::TokenAmount;
use dpp::identifier::Identifier;
use dpp::identity::TimestampMillis;
use grovedb::Element::SumItem;
use grovedb::GroveDb;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    /// Version 1: Verifies the pre-programmed token distributions using a cryptographic proof,
    /// leaving out the token's last claims.
    ///
    /// A token's pre-programmed subtree holds one sum tree per release time, keyed by the time's
    /// 8 big-endian bytes, and beside them the tree of each recipient's last claim, under the
    /// 1-byte key `TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS_FOR_IDENTITIES_LAST_CLAIM_KEY`. The query
    /// the node proves ranges over the whole subtree, so once a recipient has claimed, the proof
    /// also carries that tree's items, which version 0 refused as a time key that is not
    /// 8 bytes. This version verifies the proof against the same query, so the proof of a node
    /// that predates it verifies too, and then leaves out the items whose path is exactly the
    /// token's last-claim tree. Any other key that is not 8 bytes is still refused.
    ///
    /// # Parameters
    /// - `proof`: The cryptographic proof.
    /// - `token_id`: The ID of the token (32-byte array).
    /// - `start_at`: Where the page starts, as the prover was asked.
    /// - `limit`: The page's limit, as the prover was asked. The last-claim items count toward
    ///   it, in the proof as on the node. They sort after every release time before `0xC0`
    ///   followed by 7 zero bytes (about 438 million years in milliseconds), so they never take
    ///   a release time's place in a page that ends before them. Release times are not bounded,
    ///   so a token may hold one at or after that point; it sorts after the last-claim items,
    ///   and a page that reaches it can then hold fewer release entries than its limit while
    ///   later ones remain.
    /// - `verify_subset_of_proof`: Whether to verify only a subset of the proof.
    /// - `platform_version`: The current platform version.
    ///
    /// # Returns
    /// - `Ok((RootHash, T))`:
    ///   - `RootHash`: The verified root hash of the database.
    ///   - `T`: A collection implementing `FromIterator<(TimestampMillis, D)>` where `D`
    ///     implements `FromIterator<(Identifier, TokenAmount)>`.
    pub(super) fn verify_token_pre_programmed_distributions_v1<
        T: FromIterator<(TimestampMillis, D)>,
        D: FromIterator<(Identifier, TokenAmount)>,
    >(
        proof: &[u8],
        token_id: [u8; 32],
        start_at: Option<QueryPreProgrammedDistributionStartAt>,
        limit: Option<u16>,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, T), Error> {
        let path_query = Drive::pre_programmed_distributions_query(token_id, start_at, limit);

        let (root_hash, proved_key_values) = if verify_subset_of_proof {
            GroveDb::verify_subset_query(proof, &path_query, &platform_version.drive.grove_version)?
        } else {
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?
        };

        // The proof authenticates these items as the last claims: only an item whose path is
        // exactly the token's last-claim tree is left out.
        let last_claim_path =
            token_pre_programmed_distributions_identity_last_claimed_time_path_vec(token_id);

        // Group values by TimestampMillis first
        let grouped_data = proved_key_values
            .into_iter()
            .filter(|(path, _, _)| path != &last_claim_path)
            .try_fold(
                BTreeMap::<TimestampMillis, Vec<(Identifier, TokenAmount)>>::new(),
                |mut acc, (mut path, key, element)| {
                    let time_bytes = path.pop().ok_or_else(|| {
                        Error::Proof(ProofError::IncorrectElementPath {
                            expected: path_query.path.clone(),
                            actual: path.clone(),
                        })
                    })?;

                    if time_bytes.len() != 8 {
                        return Err(Error::Proof(ProofError::IncorrectValueSize(
                            "time key in pre-programmed distributions is not 8 bytes",
                        )));
                    }

                    let time =
                        TimestampMillis::from_be_bytes(time_bytes.try_into().map_err(|_| {
                            Error::Proof(ProofError::IncorrectValueSize(
                                "failed to convert timestamp bytes",
                            ))
                        })?);

                    let recipient = Identifier::from_bytes(&key).map_err(|_| {
                        Error::Proof(ProofError::IncorrectValueSize(
                            "failed to parse recipient identifier",
                        ))
                    })?;

                    let sum_item = match element {
                        Some(SumItem(value, ..)) if value >= 0 => value as TokenAmount,
                        Some(SumItem(..)) => {
                            return Err(Error::Proof(ProofError::CorruptedProof(
                                "negative token amount in pre-programmed distribution".to_string(),
                            )));
                        }
                        _ => {
                            return Err(Error::Proof(ProofError::CorruptedProof(
                                "proof element was not a sum item".to_string(),
                            )));
                        }
                    };

                    // Push to the vector for this timestamp
                    acc.entry(time).or_default().push((recipient, sum_item));

                    Ok(acc)
                },
            )?;

        // Convert grouped data into the final generic result structure `T`
        let result = grouped_data
            .into_iter()
            .map(|(time, recipients)| {
                let inner = recipients.into_iter().collect::<D>();
                (time, inner)
            })
            .collect::<T>();

        Ok((root_hash, result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::tokens::paths::token_pre_programmed_distributions_path_vec;
    use crate::error::drive::DriveError;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::associated_token::token_pre_programmed_distribution::v0::TokenPreProgrammedDistributionV0;
    use dpp::data_contract::associated_token::token_pre_programmed_distribution::TokenPreProgrammedDistribution;
    use dpp::data_contract::config::v0::DataContractConfigV0;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::prelude::{DataContract, StartAtIncluded};
    use grovedb::Element;

    type Distributions = BTreeMap<TimestampMillis, BTreeMap<Identifier, TokenAmount>>;

    const FIRST_TIME: TimestampMillis = 1_000;
    const SECOND_TIME: TimestampMillis = 2_000;
    const FIRST_RECIPIENT: [u8; 32] = [1; 32];
    const SECOND_RECIPIENT: [u8; 32] = [2; 32];

    /// Two release times with two recipients each.
    fn scheduled_distributions() -> Distributions {
        BTreeMap::from([
            (
                FIRST_TIME,
                BTreeMap::from([
                    (Identifier::new(FIRST_RECIPIENT), 100),
                    (Identifier::new(SECOND_RECIPIENT), 200),
                ]),
            ),
            (
                SECOND_TIME,
                BTreeMap::from([
                    (Identifier::new(FIRST_RECIPIENT), 300),
                    (Identifier::new(SECOND_RECIPIENT), 400),
                ]),
            ),
        ])
    }

    /// A drive holding a token with `scheduled_distributions`, whose recipients have both
    /// claimed the first release, so the token's last-claim tree holds two items.
    fn drive_with_claimed_pre_programmed_distributions(
        platform_version: &PlatformVersion,
    ) -> (Drive, [u8; 32]) {
        let drive = setup_drive_with_initial_state_structure(None);

        let contract = DataContract::V1(DataContractV1 {
            id: Default::default(),
            version: 0,
            owner_id: Default::default(),
            document_types: Default::default(),
            config: DataContractConfig::V0(DataContractConfigV0 {
                can_be_deleted: false,
                readonly: false,
                keeps_history: false,
                documents_keep_history_contract_default: false,
                documents_mutable_contract_default: false,
                documents_can_be_deleted_contract_default: false,
                requires_identity_encryption_bounded_key: None,
                requires_identity_decryption_bounded_key: None,
            }),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: BTreeMap::from([(
                0,
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
            )]),
            keywords: Vec::new(),
            description: None,
        });

        let token_id = contract
            .token_id(0)
            .expect("expected token at position 0")
            .to_buffer();

        drive
            .insert_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert contract");

        let distribution = TokenPreProgrammedDistribution::V0(TokenPreProgrammedDistributionV0 {
            distributions: scheduled_distributions(),
        });

        let mut batch_operations = vec![];
        drive
            .add_pre_programmed_distributions(
                token_id,
                [9; 32],
                &distribution,
                &BlockInfo::default(),
                &mut None,
                &mut batch_operations,
                None,
                platform_version,
            )
            .expect("expected to add pre-programmed distributions");
        drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                batch_operations,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to apply batch operations");

        // What a claim of the first release writes, for each recipient
        for recipient in [FIRST_RECIPIENT, SECOND_RECIPIENT] {
            let operations = drive
                .mark_pre_programmed_release_as_distributed_operations(
                    token_id,
                    recipient,
                    FIRST_TIME,
                    &BlockInfo::default(),
                    &mut None,
                    None,
                    platform_version,
                )
                .expect("expected the claim's operations");
            drive
                .apply_batch_low_level_drive_operations(
                    None,
                    None,
                    operations,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to record the claim");
        }

        (drive, token_id)
    }

    fn start_at(
        time: TimestampMillis,
        recipient: Option<([u8; 32], StartAtIncluded)>,
    ) -> QueryPreProgrammedDistributionStartAt {
        QueryPreProgrammedDistributionStartAt {
            start_at_time: time,
            start_at_recipient: recipient.map(|(id, included)| (Identifier::new(id), included)),
        }
    }

    fn start_at_cloned(
        start: &Option<QueryPreProgrammedDistributionStartAt>,
    ) -> Option<QueryPreProgrammedDistributionStartAt> {
        start
            .as_ref()
            .map(|start| QueryPreProgrammedDistributionStartAt {
                start_at_time: start.start_at_time,
                start_at_recipient: start.start_at_recipient,
            })
    }

    fn prove_and_verify(
        drive: &Drive,
        token_id: [u8; 32],
        start: Option<QueryPreProgrammedDistributionStartAt>,
        limit: Option<u16>,
        platform_version: &PlatformVersion,
    ) -> Result<Distributions, Error> {
        let proof = drive
            .prove_token_pre_programmed_distributions(
                token_id,
                start_at_cloned(&start),
                limit,
                None,
                platform_version,
            )
            .expect("expected to prove pre-programmed distributions");
        Drive::verify_token_pre_programmed_distributions::<Distributions, _>(
            proof.as_slice(),
            token_id,
            start,
            limit,
            false,
            platform_version,
        )
        .map(|(_, distributions)| distributions)
    }

    /// The entries of `scheduled_distributions` in query order, from `skip` on, at most `take`.
    fn expected_page(skip: usize, take: usize) -> Distributions {
        let mut page = Distributions::new();
        for (time, recipient, amount) in scheduled_distributions()
            .into_iter()
            .flat_map(|(time, recipients)| {
                recipients
                    .into_iter()
                    .map(move |(recipient, amount)| (time, recipient, amount))
            })
            .skip(skip)
            .take(take)
        {
            page.entry(time).or_default().insert(recipient, amount);
        }
        page
    }

    /// The reported defect: once a recipient has claimed, the proof of the token's schedule
    /// also carries the last-claim tree, which version 0 refused. The schedule verifies, and the
    /// unproved fetch reads it, with the last claims left out.
    #[test]
    fn should_verify_pre_programmed_distributions_after_a_claim() {
        let platform_version = PlatformVersion::latest();
        let (drive, token_id) = drive_with_claimed_pre_programmed_distributions(platform_version);

        let verified = prove_and_verify(&drive, token_id, None, None, platform_version)
            .expect("expected the proof of a claimed schedule to verify");
        assert_eq!(verified, scheduled_distributions());

        let fetched = drive
            .fetch_token_pre_programmed_distributions(token_id, None, None, None, platform_version)
            .expect("expected to fetch a claimed schedule");
        assert_eq!(fetched, scheduled_distributions());
    }

    /// Pages over a token whose last-claim tree holds items: the items sort after every release
    /// time, so a page of release times is the same as on a token with no claim, and a page past
    /// the last release time is empty. Proved and unproved reads agree.
    ///
    /// A page that starts after the last recipient of a release time is left out: it returns
    /// one entry fewer than its limit with or without last claims (issue #6517).
    #[test]
    fn should_page_pre_programmed_distributions_beside_last_claims() {
        let platform_version = PlatformVersion::latest();
        let (drive, token_id) = drive_with_claimed_pre_programmed_distributions(platform_version);

        let cases: Vec<(
            &str,
            Option<QueryPreProgrammedDistributionStartAt>,
            Option<u16>,
            Distributions,
        )> = vec![
            ("first page", None, Some(2), expected_page(0, 2)),
            ("three entries", None, Some(3), expected_page(0, 3)),
            (
                "every entry and a last claim in the page",
                None,
                Some(5),
                expected_page(0, 4),
            ),
            (
                "after the first time's first recipient",
                Some(start_at(FIRST_TIME, Some((FIRST_RECIPIENT, false)))),
                Some(2),
                expected_page(1, 2),
            ),
            (
                "after the first time's first recipient, to the end",
                Some(start_at(FIRST_TIME, Some((FIRST_RECIPIENT, false)))),
                Some(4),
                expected_page(1, 3),
            ),
            (
                "from the first time's last recipient",
                Some(start_at(FIRST_TIME, Some((SECOND_RECIPIENT, true)))),
                Some(2),
                expected_page(1, 2),
            ),
            (
                "from the second time",
                Some(start_at(SECOND_TIME, None)),
                Some(10),
                expected_page(2, 2),
            ),
            (
                "after the last recipient of the last time",
                Some(start_at(SECOND_TIME, Some((SECOND_RECIPIENT, false)))),
                Some(2),
                Distributions::new(),
            ),
            (
                "after the last time",
                Some(start_at(SECOND_TIME + 1, None)),
                None,
                Distributions::new(),
            ),
        ];

        for (name, start, limit, expected) in cases {
            let verified = prove_and_verify(
                &drive,
                token_id,
                start_at_cloned(&start),
                limit,
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{name}: expected the page to verify: {error:?}"));
            assert_eq!(verified, expected, "{name}: proved page");

            let fetched = drive
                .fetch_token_pre_programmed_distributions(
                    token_id,
                    start,
                    limit,
                    None,
                    platform_version,
                )
                .unwrap_or_else(|error| panic!("{name}: expected to fetch the page: {error:?}"));
            assert_eq!(fetched, expected, "{name}: fetched page");
        }
    }

    /// Only the last-claim key is left out: a tree under any other key that is not 8 bytes
    /// long, even one starting with the last-claim key, is still refused by the verifier and
    /// by the unproved fetch.
    #[test]
    fn should_refuse_a_key_that_is_neither_a_time_nor_the_last_claim_key() {
        let platform_version = PlatformVersion::latest();

        for stray_key in [vec![7u8], vec![191], vec![193], vec![192, 0]] {
            let (drive, token_id) =
                drive_with_claimed_pre_programmed_distributions(platform_version);

            let path = token_pre_programmed_distributions_path_vec(token_id);
            let path_refs: Vec<&[u8]> = path.iter().map(|p| p.as_slice()).collect();
            drive
                .grove
                .insert(
                    path_refs.as_slice(),
                    stray_key.as_slice(),
                    Element::empty_sum_tree(),
                    None,
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected to insert the stray tree");
            let mut stray_path_refs = path_refs.clone();
            stray_path_refs.push(stray_key.as_slice());
            drive
                .grove
                .insert(
                    stray_path_refs.as_slice(),
                    FIRST_RECIPIENT.as_slice(),
                    Element::new_sum_item(5),
                    None,
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected to insert under the stray tree");

            let result = prove_and_verify(&drive, token_id, None, None, platform_version);
            assert!(
                matches!(
                    result,
                    Err(Error::Proof(ProofError::IncorrectValueSize(
                        "time key in pre-programmed distributions is not 8 bytes"
                    )))
                ),
                "key {stray_key:?}: expected the verifier to refuse it, got {result:?}"
            );

            let fetched = drive.fetch_token_pre_programmed_distributions(
                token_id,
                None,
                None,
                None,
                platform_version,
            );
            assert!(
                matches!(
                    fetched,
                    Err(Error::Drive(DriveError::CorruptedDriveState(_)))
                ),
                "key {stray_key:?}: expected the fetch to refuse it, got {fetched:?}"
            );
        }
    }

    /// Leaving out the last claims gives a node no way to leave out a release time: a proof of
    /// a later page, which lacks the first release time, does not verify as the whole schedule.
    #[test]
    fn should_refuse_a_proof_that_leaves_out_a_release_time() {
        let platform_version = PlatformVersion::latest();
        let (drive, token_id) = drive_with_claimed_pre_programmed_distributions(platform_version);

        let later_page_proof = drive
            .prove_token_pre_programmed_distributions(
                token_id,
                Some(start_at(SECOND_TIME, None)),
                None,
                None,
                platform_version,
            )
            .expect("expected to prove the later page");

        let result = Drive::verify_token_pre_programmed_distributions::<Distributions, _>(
            later_page_proof.as_slice(),
            token_id,
            None,
            None,
            false,
            platform_version,
        );
        assert!(
            result.is_err(),
            "expected a proof without the first release time to be refused, got {result:?}"
        );
    }
}
