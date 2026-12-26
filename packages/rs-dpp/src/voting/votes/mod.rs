pub mod contract_vote;
pub mod emergency_switch_vote;
pub mod resource_vote;
pub mod yes_no_vote;

#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::voting::votes::contract_vote::ContractVote;
use crate::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use crate::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use crate::voting::votes::resource_vote::ResourceVote;
use crate::voting::votes::yes_no_vote::accessors::v0::YesNoVoteGettersV0;
use crate::voting::votes::yes_no_vote::YesNoVote;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PartialEq,
    From,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    // Internal tagging with `$type` — system-field convention. Drops the
    // `data` wrapper. Inner `ResourceVote` is `tag = "$formatVersion"`
    // (different key, no collision).
    serde(tag = "$type", rename_all = "camelCase")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(limit = 15000, unversioned)]
pub enum Vote {
    ResourceVote(ResourceVote),
    /// A vote on a yes/no poll (protocol version 15). Appended: the bincode discriminant is
    /// the variant position.
    YesNoVote(YesNoVote),
    /// An evonode's flip of an emergency switch, or its withdrawal (protocol version 16).
    /// Appended: the bincode discriminant is the variant position.
    EmergencySwitchVote(EmergencySwitchVote),
    /// An evonode's vote in a poll about a smart contract (protocol version 17). Appended: the
    /// bincode discriminant is the variant position.
    ContractVote(ContractVote),
}

// Manual impl because Vote is a flat enum (not versioned V0/V1).
#[cfg(feature = "json-conversion")]
impl JsonConvertible for Vote {}

impl Default for Vote {
    fn default() -> Self {
        Vote::ResourceVote(ResourceVote::default())
    }
}

impl Vote {
    /// The prefunded balance the votes on this vote's poll are paid from. A yes/no vote names
    /// its poll by id, and a yes/no poll's balance has the poll's id
    /// (`YesNoVotePoll::specialized_balance_id`). A vote on an emergency switch or about a
    /// smart contract is paid from no fund: it is free.
    pub fn specialized_balance_id(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Identifier>, ProtocolError> {
        match self {
            Vote::ResourceVote(resource_vote) => resource_vote
                .vote_poll()
                .specialized_balance_id(platform_version),
            Vote::YesNoVote(yes_no_vote) => Ok(Some(yes_no_vote.vote_poll_id())),
            Vote::EmergencySwitchVote(_) | Vote::ContractVote(_) => Ok(None),
        }
    }

    /// The id of the poll this vote answers. A yes/no vote carries it. A vote on an emergency
    /// switch answers no poll, and asking for one is an error.
    pub fn vote_poll_unique_id(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Identifier, ProtocolError> {
        match self {
            Vote::ResourceVote(resource_vote) => {
                resource_vote.vote_poll().unique_id(platform_version)
            }
            Vote::YesNoVote(yes_no_vote) => Ok(yes_no_vote.vote_poll_id()),
            Vote::ContractVote(contract_vote) => Ok(contract_vote.poll_id()),
            Vote::EmergencySwitchVote(_) => Err(ProtocolError::VoteError(
                "a vote on an emergency switch answers no vote poll".to_string(),
            )),
        }
    }
}

#[cfg(all(test, feature = "json-conversion"))]
mod tests {
    use super::*;
    use crate::serialization::JsonConvertible;
    use crate::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use crate::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use crate::voting::vote_polls::VotePoll;
    use crate::voting::votes::resource_vote::v0::ResourceVoteV0;
    use crate::voting::votes::resource_vote::ResourceVote;

    #[test]
    fn vote_json_round_trip() {
        let contract_id = Identifier::from([0x11u8; 32]);
        let towards_id = Identifier::from([0x22u8; 32]);

        let vote = Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
            vote_poll: VotePoll::ContestedDocumentResourceVotePoll(
                ContestedDocumentResourceVotePoll {
                    contract_id,
                    document_type_name: "domain".to_string(),
                    index_name: "parentNameAndLabel".to_string(),
                    index_values: vec![platform_value::Value::Text("dash".to_string())],
                },
            ),
            resource_vote_choice: ResourceVoteChoice::TowardsIdentity(towards_id),
        }));

        let json = vote.to_json().expect("to_json should succeed");

        // Verify it's a valid JSON object
        assert!(json.is_object(), "Vote JSON should be an object");

        // round-trip
        let restored = Vote::from_json(json).expect("from_json should succeed");
        assert_eq!(vote, restored);
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests_vote {
    use super::*;

    #[test]
    fn json_round_trip_vote() {
        use crate::serialization::JsonConvertible;
        let original = Vote::default();
        let json = original.to_json().expect("to_json");
        let recovered = Vote::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_vote() {
        use crate::serialization::ValueConvertible;
        let original = Vote::default();
        let value = original.to_object().expect("to_object");
        let recovered = Vote::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}
