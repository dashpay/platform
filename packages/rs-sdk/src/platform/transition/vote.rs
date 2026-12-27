use super::broadcast::{wait_after_broadcast, BroadcastStateTransition, TypedWaitResult};
use super::broadcast_request::TransitionSubmission;
use super::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::platform::query::VoteQuery;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identifier::MasternodeIdentifiers;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::masternode_vote_transition::methods::MasternodeVoteTransitionMethodsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dpp::voting::votes::yes_no_vote::accessors::v0::YesNoVoteGettersV0;
use dpp::voting::votes::Vote;
use rs_dapi_client::RequestSettings;

use super::waitable::Waitable;

#[async_trait::async_trait]
/// A trait for putting a vote on platform
///
/// # `voter_pro_tx_hash` byte order
///
/// Both methods take the masternode's pro_tx_hash in the orientation
/// [`ProTxHash`](dpp::dashcore::ProTxHash) stores — the same bytes Core's RPC
/// hex shows. This is **NOT** interchangeable with [`Txid`](dpp::dashcore::Txid)
/// bytes for the same transaction: `ProTxHash` is declared
/// `#[hash_newtype(forward)]` and `Txid` is not, so the two are exact reverses,
/// and `rpc-json`'s `MasternodeListItem` carries both conventions side by side
/// (`pro_tx_hash: ProTxHash`, `collateral_hash: Txid`).
///
/// The order matters because the voter identity is derived from these bytes
/// (see [`get_voting_identity_id`]) exactly as drive-abci derives it from
/// `masternode.pro_tx_hash.to_byte_array()`. A caller holding wire/`Txid` order
/// — which is what `reg.txid()` yields and what a wallet stores internally —
/// must reverse before calling, or the vote addresses an identity that has
/// never existed and Platform rejects it as having no voter identity.
pub trait PutVote<S: Signer<IdentityPublicKey>>: Waitable {
    /// Puts a vote on platform
    ///
    /// `voter_pro_tx_hash` must be in `ProTxHash` order — see the trait docs.
    async fn put_to_platform(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error>;
    /// Puts a vote on platform and waits for the confirmation proof
    ///
    /// `voter_pro_tx_hash` must be in `ProTxHash` order — see the trait docs.
    async fn put_to_platform_and_wait_for_response(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Vote, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> PutVote<S> for Vote {
    async fn put_to_platform(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        let voting_identity_id = get_voting_identity_id(voter_pro_tx_hash, voting_public_key)?;

        ensure_vote_valid_before_signing(
            self,
            voter_pro_tx_hash,
            voting_public_key,
            sdk,
            signer,
            settings,
        )
        .await?;

        let new_masternode_voting_nonce = sdk
            .get_identity_nonce(voting_identity_id, true, settings)
            .await?;

        let settings = settings.unwrap_or_default();

        let masternode_vote_transition = MasternodeVoteTransition::try_from_vote_with_signer(
            self.clone(),
            signer,
            voter_pro_tx_hash,
            voting_public_key,
            new_masternode_voting_nonce,
            sdk.version(),
            None,
        )
        .await?;
        sdk.ensure_valid_state_transition(&masternode_vote_transition, Some(settings))
            .await?;
        masternode_vote_transition
            .broadcast(sdk, Some(settings))
            .await?;

        Ok(())
    }

    async fn put_to_platform_and_wait_for_response(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Vote, Error> {
        self.put_to_platform_and_wait_for_response_with_wait_result(
            voter_pro_tx_hash,
            voting_public_key,
            sdk,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// Refuses a vote the network would refuse, before its nonce is read or a signature requested.
async fn ensure_vote_valid_before_signing<S: Signer<IdentityPublicKey>>(
    vote: &Vote,
    voter_pro_tx_hash: Identifier,
    voting_public_key: &IdentityPublicKey,
    sdk: &Sdk,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<(), Error> {
    let placeholder = &PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            let build = MasternodeVoteTransition::try_from_vote_with_signer(
                vote.clone(),
                placeholder,
                voter_pro_tx_hash,
                voting_public_key,
                PLACEHOLDER_NONCE,
                version,
                None,
            );
            async move { Ok(build.await?) }
        },
        sdk.version(),
    )
    .await
}

/// The [`PutVote`] write that returns the recorded vote with what its wait established.
#[async_trait::async_trait]
pub trait PutVoteWithWaitResult<S: Signer<IdentityPublicKey>>: PutVote<S> {
    /// [`PutVote::put_to_platform_and_wait_for_response`] that returns the vote with the
    /// guarantee, the metadata, the receipt and the state before the transition's block.
    ///
    /// When the broadcast says a resource vote is already known, the vote is read from its poll
    /// instead of waited for, as the plain method does: the result then carries that read's
    /// metadata, the
    /// [`AffectedState`](dpp::state_transition::proof_result::StateTransitionProofGuarantee::AffectedState)
    /// guarantee, no receipt and
    /// [`NotInResponse`](super::broadcast::StateBeforeBlockVerification::NotInResponse)
    /// ([`TypedWaitResult`]'s caveats).
    ///
    /// `voter_pro_tx_hash` must be in `ProTxHash` order, see [`PutVote`].
    async fn put_to_platform_and_wait_for_response_with_wait_result(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Vote>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> PutVoteWithWaitResult<S> for Vote {
    async fn put_to_platform_and_wait_for_response_with_wait_result(
        &self,
        voter_pro_tx_hash: Identifier,
        voting_public_key: &IdentityPublicKey,
        sdk: &Sdk,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Vote>, Error> {
        let voting_identity_id = get_voting_identity_id(voter_pro_tx_hash, voting_public_key)?;

        ensure_vote_valid_before_signing(
            self,
            voter_pro_tx_hash,
            voting_public_key,
            sdk,
            signer,
            settings,
        )
        .await?;

        let new_masternode_voting_nonce = sdk
            .get_identity_nonce(voting_identity_id, true, settings)
            .await?;

        let settings = settings.unwrap_or_default();

        // Only a resource vote is read back by its poll below; a vote on an emergency switch
        // answers no poll at all.
        let resource_vote_poll_id = match self {
            Vote::ResourceVote(_) => Some(self.vote_poll_unique_id(sdk.version())?),
            Vote::YesNoVote(_) | Vote::EmergencySwitchVote(_) => None,
        };

        let masternode_vote_transition = MasternodeVoteTransition::try_from_vote_with_signer(
            self.clone(),
            signer,
            voter_pro_tx_hash,
            voting_public_key,
            new_masternode_voting_nonce,
            sdk.version(),
            None,
        )
        .await?;
        sdk.ensure_valid_state_transition(&masternode_vote_transition, Some(settings))
            .await?;
        let (submission, broadcast) =
            TransitionSubmission::submit(&masternode_vote_transition, sdk, Some(settings)).await?;
        let duplicate = broadcast
            .as_ref()
            .err()
            .is_some_and(Error::is_already_exists);
        wait_after_broadcast(broadcast, async move {
            if duplicate {
                if let (Vote::ResourceVote(resource_vote), Some(vote_poll_id)) =
                    (self, resource_vote_poll_id)
                {
                    // Read as `Vote::fetch` reads it, keeping the metadata for the result
                    let (vote, metadata) = Vote::fetch_with_metadata(
                        sdk,
                        VoteQuery::new(voter_pro_tx_hash, vote_poll_id),
                        Some(RequestSettings::default()),
                    )
                    .await?;
                    let vote = vote.ok_or(Error::Generic(
                        "vote was proved to not exist but was said to exist".to_string(),
                    ))?;
                    // "Already exists" is only the broadcasting node's word, and a node can
                    // give it for a changed vote that is not recorded. The proof shows the
                    // vote the voter holds on this poll, so it confirms the submission only
                    // when it is the submitted vote: the same equality the regular
                    // confirmation checks.
                    if &vote == self {
                        // Read from its poll, not waited for: the read's proof shows the vote
                        // the voter holds at its block, a snapshot, and there is no receipt
                        // or state before a block
                        return Ok(TypedWaitResult::from_read(vote, metadata));
                    }
                    let proved_choice = match &vote {
                        Vote::ResourceVote(proved) => proved.resource_vote_choice().to_string(),
                        Vote::YesNoVote(proved) => proved.vote_choice().to_string(),
                        Vote::EmergencySwitchVote(proved) => {
                            format!("flipped: {}", proved.flipped())
                        }
                    };
                    return Err(Error::InvalidProvedResponse(format!(
                        "vote was said to exist, but the vote proved on its poll is \
                         {proved_choice}, not the submitted {}: the submitted vote is not \
                         recorded",
                        resource_vote.resource_vote_choice()
                    )));
                }
            }
            // VoteQuery only reads resource votes; yes/no votes and votes on emergency
            // switches retain their own proof wait.
            submission
                .wait_for_execution_with_wait_result(sdk, Some(settings))
                .await
        })
        .await
    }
}

/// The voter identity id for `(voter_pro_tx_hash, voting key)`.
///
/// `voter_pro_tx_hash` is used verbatim, so it must already be in `ProTxHash`
/// order (see [`PutVote`]) — this is the same derivation drive-abci performs in
/// `create_voter_identity_v0`, and passing the reversed `Txid` bytes silently
/// yields an identity that does not exist rather than an error.
fn get_voting_identity_id(
    voter_pro_tx_hash: Identifier,
    voting_public_key: &IdentityPublicKey,
) -> Result<Identifier, Error> {
    let pub_key_hash = voting_public_key.public_key_hash()?;

    Ok(Identifier::create_voter_identifier(
        voter_pro_tx_hash.as_bytes(),
        &pub_key_hash,
    ))
}

#[cfg(all(test, feature = "mocks"))]
mod submission_tests {
    use super::*;
    use crate::platform::transition::broadcast::StateBeforeBlockVerification;
    use crate::platform::transition::masternode_vote_keys::voter_identity_voting_key;
    use crate::sdk::put_test_support::{
        assert_answered_wait, entries_before, expect_executed, verify_receipts_of_test_quorum,
        PutFixture, StateBefore,
    };
    use dapi_grpc::tonic::Status;
    use dpp::platform_value::Value;
    use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
    use dpp::state_transition::proof_result::{
        EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
    use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dpp::voting::vote_polls::VotePoll;
    use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
    use dpp::voting::votes::resource_vote::ResourceVote;
    use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
    use dpp::voting::votes::yes_no_vote::YesNoVote;
    use drive::drive::RootTree;
    use drive_proof_verifier::types::IdentityNonceFetcher;

    #[tokio::test]
    async fn should_wait_for_duplicate_yes_no_vote_without_resource_lookup_or_resubmission() {
        let mut fixture = PutFixture::new().await;
        let key = voter_identity_voting_key(&[3; 20]);
        let pro_tx_hash = Identifier::new([4; 32]);
        let voting_identity_id = get_voting_identity_id(pro_tx_hash, &key).unwrap();
        let vote = Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
            vote_poll_id: Identifier::new([0xc1; 32]),
            vote_choice: YesNoAbstainVoteChoice::Yes,
        }));
        let prepared = MasternodeVoteTransition::try_from_vote_with_signer(
            vote.clone(),
            &fixture.signer,
            pro_tx_hash,
            &key,
            1,
            fixture.sdk.version(),
            None,
        )
        .await
        .unwrap();
        let requests = fixture
            .expect_submission(&prepared, Status::already_exists("vote already exists"))
            .await;
        fixture
            .sdk
            .mock()
            .expect_fetch(voting_identity_id, Some(IdentityNonceFetcher(0)))
            .await
            .unwrap();
        // No resource VoteQuery expectation: that path cannot retrieve yes/no votes.
        let result = vote
            .put_to_platform_and_wait_for_response(
                pro_tx_hash,
                &key,
                &fixture.sdk,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .map(|_| ());
        fixture.assert_calls(&requests, 1, result).await;
    }

    #[tokio::test]
    async fn should_share_broadcast_dispatch_and_nonce_refresh_for_votes() {
        for combined in [false, true] {
            for (status, expected_waits, existing) in [
                (Status::unavailable("acknowledgement lost"), 1, false),
                (
                    Status::resource_exhausted("broadcasting state transition is timed out"),
                    1,
                    false,
                ),
                (Status::resource_exhausted("mempool is full"), 0, false),
                (Status::already_exists("vote already exists"), 0, true),
            ] {
                let mut fixture = PutFixture::new().await;
                let key = voter_identity_voting_key(&[3; 20]);
                let pro_tx_hash = Identifier::new([4; 32]);
                let voting_identity_id = get_voting_identity_id(pro_tx_hash, &key).unwrap();
                let poll = VotePoll::ContestedDocumentResourceVotePoll(
                    ContestedDocumentResourceVotePoll {
                        contract_id: Identifier::new([5; 32]),
                        document_type_name: "domain".into(),
                        index_name: "parentNameAndLabel".into(),
                        index_values: vec![Value::Text("dash".into()), Value::Text("test".into())],
                    },
                );
                let vote = Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
                    vote_poll: poll.clone(),
                    resource_vote_choice: ResourceVoteChoice::Abstain,
                }));
                let prepared = MasternodeVoteTransition::try_from_vote_with_signer(
                    vote.clone(),
                    &fixture.signer,
                    pro_tx_hash,
                    &key,
                    1,
                    fixture.sdk.version(),
                    None,
                )
                .await
                .unwrap();
                let requests = fixture.expect_submission(&prepared, status).await;
                fixture
                    .sdk
                    .mock()
                    .expect_fetch(voting_identity_id, Some(IdentityNonceFetcher(0)))
                    .await
                    .unwrap();
                if existing && combined {
                    let poll_id = poll.unique_id(fixture.sdk.version()).unwrap();
                    fixture
                        .sdk
                        .mock()
                        .expect_fetch(VoteQuery::new(pro_tx_hash, poll_id), None::<Vote>)
                        .await
                        .unwrap();
                }
                let result = if combined {
                    vote.put_to_platform_and_wait_for_response(
                        pro_tx_hash,
                        &key,
                        &fixture.sdk,
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
                } else {
                    vote.put_to_platform(
                        pro_tx_hash,
                        &key,
                        &fixture.sdk,
                        &fixture.signer,
                        PutFixture::settings(),
                    )
                    .await
                };
                if existing && combined {
                    assert!(
                        matches!(&result, Err(Error::StateTransitionResultUnconfirmed(cause)) if matches!(cause.as_ref(), Error::Generic(message) if message.contains("vote was proved to not exist"))),
                        "preserve the legacy fetch fallback: {result:?}"
                    );
                }
                fixture
                    .assert_calls(&requests, if combined { expected_waits } else { 0 }, result)
                    .await;
                // Shared broadcast invalidates the reservation after final send failure.
                // Without the fetch expectation the next nonce read must fail, not use stale cache.
                fixture
                    .sdk
                    .mock()
                    .remove_fetch_expectation::<IdentityNonceFetcher, _>(voting_identity_id)
                    .await;
                assert!(fixture
                    .sdk
                    .get_identity_nonce(voting_identity_id, false, PutFixture::settings())
                    .await
                    .is_err());
            }
        }
    }

    /// What the proof of the state before the vote's block holds, as the reader reads a
    /// vote's keys: the voter's entry under the votes tree, which the reader names `Other`,
    /// absent, as the voter had not voted on the poll; no owner's balance is read beside it.
    fn no_vote_before() -> StateBefore {
        StateBefore::of(StateTransitionProofResult::VerifiedStateEntries(vec![
            StateEntry {
                key: StateKey::Other {
                    path: vec![vec![RootTree::Votes as u8]],
                    key: Identifier::new([0xc1; 32]).to_vec(),
                },
                state: EntryState::Absent,
            },
        ]))
    }

    fn yes_vote() -> Vote {
        Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
            vote_poll_id: Identifier::new([0xc1; 32]),
            vote_choice: YesNoAbstainVoteChoice::Yes,
        }))
    }

    /// A fixture whose yes vote is answered as a node that executed it answers
    /// ([`expect_executed`]), carrying the state before the block when `with_state_before`.
    async fn answered_vote(with_state_before: bool) -> PutFixture {
        let mut fixture = PutFixture::new().await;
        let key = voter_identity_voting_key(&[3; 20]);
        let pro_tx_hash = Identifier::new([4; 32]);
        let prepared = MasternodeVoteTransition::try_from_vote_with_signer(
            yes_vote(),
            &fixture.signer,
            pro_tx_hash,
            &key,
            1,
            fixture.sdk.version(),
            None,
        )
        .await
        .expect("the vote is signed");
        verify_receipts_of_test_quorum(&fixture.sdk);
        fixture
            .sdk
            .mock()
            .expect_fetch(
                get_voting_identity_id(pro_tx_hash, &key).expect("a voter identity"),
                Some(IdentityNonceFetcher(0)),
            )
            .await
            .expect("the nonce is expected");
        expect_executed(
            &mut fixture.sdk,
            &prepared,
            StateTransitionProofOutcome::execution_proved(
                StateTransitionProofResult::VerifiedMasternodeVote(yes_vote()),
            ),
            with_state_before.then(no_vote_before),
        )
        .await;
        fixture
    }

    #[tokio::test]
    async fn should_return_the_recorded_vote_with_the_state_before_its_block() {
        let key = voter_identity_voting_key(&[3; 20]);
        let pro_tx_hash = Identifier::new([4; 32]);
        let fixture = answered_vote(true).await;
        let waited = yes_vote()
            .put_to_platform_and_wait_for_response_with_wait_result(
                pro_tx_hash,
                &key,
                &fixture.sdk,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the vote is recorded");
        let fixture = answered_vote(true).await;
        let plain = yes_vote()
            .put_to_platform_and_wait_for_response(
                pro_tx_hash,
                &key,
                &fixture.sdk,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the vote is recorded");

        assert_eq!(waited.value, plain);
        assert_eq!(waited.value, yes_vote());
        assert_answered_wait(&waited, Some(no_vote_before()));
        // The voter's entry on the poll, absent before the vote's block, read through the
        // typed result
        assert!(
            matches!(
                entries_before(&waited),
                [StateEntry {
                    state: EntryState::Absent,
                    ..
                }]
            ),
            "{:?}",
            entries_before(&waited)
        );
    }

    #[tokio::test]
    async fn should_report_no_state_before_the_block_of_a_vote_when_the_answer_has_none() {
        let fixture = answered_vote(false).await;
        let waited = yes_vote()
            .put_to_platform_and_wait_for_response_with_wait_result(
                Identifier::new([4; 32]),
                &voter_identity_voting_key(&[3; 20]),
                &fixture.sdk,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the vote is recorded");

        assert_eq!(waited.value, yes_vote());
        assert_answered_wait(&waited, None);
    }

    /// A resource vote the broadcast says is already known is read from its poll, not waited
    /// for: its result says so, with no receipt and no state before a block.
    #[tokio::test]
    async fn should_report_a_resource_vote_read_from_its_poll_as_a_snapshot_without_a_receipt() {
        let mut fixture = PutFixture::new().await;
        let key = voter_identity_voting_key(&[3; 20]);
        let pro_tx_hash = Identifier::new([4; 32]);
        let voting_identity_id = get_voting_identity_id(pro_tx_hash, &key).unwrap();
        let poll = VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
            contract_id: Identifier::new([5; 32]),
            document_type_name: "domain".into(),
            index_name: "parentNameAndLabel".into(),
            index_values: vec![Value::Text("dash".into()), Value::Text("test".into())],
        });
        let vote = Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
            vote_poll: poll.clone(),
            resource_vote_choice: ResourceVoteChoice::Abstain,
        }));
        let prepared = MasternodeVoteTransition::try_from_vote_with_signer(
            vote.clone(),
            &fixture.signer,
            pro_tx_hash,
            &key,
            1,
            fixture.sdk.version(),
            None,
        )
        .await
        .unwrap();
        let requests = fixture
            .expect_submission(&prepared, Status::already_exists("vote already exists"))
            .await;
        fixture
            .sdk
            .mock()
            .expect_fetch(voting_identity_id, Some(IdentityNonceFetcher(0)))
            .await
            .unwrap();
        let poll_id = poll.unique_id(fixture.sdk.version()).unwrap();
        fixture
            .sdk
            .mock()
            .expect_fetch(VoteQuery::new(pro_tx_hash, poll_id), Some(vote.clone()))
            .await
            .unwrap();

        let waited = vote
            .put_to_platform_and_wait_for_response_with_wait_result(
                pro_tx_hash,
                &key,
                &fixture.sdk,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .expect("the vote is read from its poll");

        assert_eq!(waited.value, vote);
        assert_eq!(
            waited.guarantee,
            StateTransitionProofGuarantee::AffectedState
        );
        assert_eq!(waited.receipt, None);
        assert_eq!(
            waited.state_before_block,
            StateBeforeBlockVerification::NotInResponse
        );
        assert!(!waited.is_execution_proved());
        let dapi = fixture.sdk.mock_dapi().lock().await;
        assert_eq!(dapi.request_count(&requests.0), 1);
        assert_eq!(dapi.request_count(&requests.1), 0, "no wait was polled");
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::platform::transition::broadcast_request::checked_broadcast_request;
    use crate::platform::transition::masternode_vote_keys::voter_identity_voting_key;
    use dapi_grpc::tonic::Status;
    use dpp::address_funds::AddressWitness;
    use dpp::platform_value::{BinaryData, Value};
    use dpp::state_transition::StateTransition;
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dpp::voting::vote_polls::VotePoll;
    use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
    use dpp::voting::votes::resource_vote::ResourceVote;
    use dpp::ProtocolError;
    use drive_proof_verifier::types::IdentityNonceFetcher;
    use rs_dapi_client::transport::TransportError;
    use rs_dapi_client::{CanRetry, DapiClientError, ExecutionError};

    /// Signs with fixed bytes, so the test can rebuild the exact transition the SDK broadcasts.
    #[derive(Debug)]
    struct FixedSigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for FixedSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![7; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic(
                "a vote has no address witness".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    fn pro_tx_hash() -> Identifier {
        Identifier::new([1; 32])
    }

    fn voting_key() -> IdentityPublicKey {
        voter_identity_voting_key(&[2; 20])
    }

    fn vote_poll() -> VotePoll {
        VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
            contract_id: Identifier::new([3; 32]),
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec![
                Value::Text("dash".to_string()),
                Value::Text("alice".to_string()),
            ],
        })
    }

    fn vote(choice: ResourceVoteChoice) -> Vote {
        Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
            vote_poll: vote_poll(),
            resource_vote_choice: choice,
        }))
    }

    fn towards(contender: u8) -> ResourceVoteChoice {
        ResourceVoteChoice::TowardsIdentity(Identifier::new([contender; 32]))
    }

    /// Submits `submitted` to a node that answers the broadcast with "already exists" and proves
    /// `recorded` as the voter's vote on the submitted vote's poll.
    async fn submit_answered_already_exists(
        submitted: &Vote,
        recorded: Option<Vote>,
    ) -> Result<Vote, Error> {
        let mut sdk = Sdk::new_mock();
        let voter_identity_id = get_voting_identity_id(pro_tx_hash(), &voting_key()).unwrap();
        let vote_poll_id = submitted.vote_poll_unique_id(sdk.version()).unwrap();
        sdk.mock()
            .expect_fetch(voter_identity_id, Some(IdentityNonceFetcher(10)))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(VoteQuery::new(pro_tx_hash(), vote_poll_id), recorded)
            .await
            .unwrap();

        // The SDK bumps the fetched nonce once before signing.
        let transition: StateTransition = MasternodeVoteTransition::try_from_vote_with_signer(
            submitted.clone(),
            &FixedSigner,
            pro_tx_hash(),
            &voting_key(),
            11,
            sdk.version(),
            None,
        )
        .await
        .unwrap();
        let broadcast = checked_broadcast_request(&transition, sdk.version()).unwrap();
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &broadcast,
                &Err(ExecutionError {
                    inner: DapiClientError::Transport(TransportError::Grpc(
                        Status::already_exists("state transition already in chain"),
                    )),
                    address: None,
                    retries: 0,
                    possibly_accepted: true,
                }),
            )
            .unwrap();

        submitted
            .put_to_platform_and_wait_for_response(
                pro_tx_hash(),
                &voting_key(),
                &sdk,
                &FixedSigner,
                None,
            )
            .await
    }

    /// A node that answers "already exists" to a changed vote must not make the SDK report the
    /// change as cast: the vote proved on the poll is still the previous choice.
    #[tokio::test]
    async fn should_fail_a_vote_change_answered_already_exists_while_the_previous_choice_is_proved()
    {
        let recorded = towards(4);

        let result = submit_answered_already_exists(&vote(towards(5)), Some(vote(recorded))).await;

        let error = result.expect_err("the submitted vote is not the one recorded");
        assert!(
            matches!(&error, Error::StateTransitionResultUnconfirmed(cause)
                if matches!(cause.as_ref(), Error::InvalidProvedResponse(message)
                    if message.contains(&recorded.to_string()))),
            "expected a mismatch naming the recorded choice, got {error:?}"
        );
        assert!(
            !error.can_retry(),
            "the proof is sound, so the mismatch is no node failure to retry past"
        );
    }

    /// The duplicate re-broadcast of a vote that was recorded is still confirmed by the proved vote.
    #[tokio::test]
    async fn should_confirm_a_vote_answered_already_exists_when_the_same_vote_is_proved() {
        let submitted = vote(towards(5));

        let confirmed = submit_answered_already_exists(&submitted, Some(submitted.clone()))
            .await
            .expect("the recorded vote is the submitted one");

        assert_eq!(confirmed, submitted);
    }

    /// A vote answered "already exists" whose poll has no proved vote was not recorded.
    #[tokio::test]
    async fn should_fail_a_vote_answered_already_exists_when_no_vote_is_proved() {
        let result = submit_answered_already_exists(&vote(towards(5)), None).await;

        assert!(
            matches!(&result, Err(Error::StateTransitionResultUnconfirmed(cause))
                if matches!(cause.as_ref(), Error::Generic(_))),
            "expected the missing vote to be reported, got {result:?}"
        );
    }
}
