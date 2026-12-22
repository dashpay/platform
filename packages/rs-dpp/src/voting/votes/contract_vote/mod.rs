#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::voting::votes::contract_vote::v0::ContractVoteV0;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub mod v0;

/// An evonode's vote in a poll about a smart contract (protocol version 17): that a version of
/// it is ready to run on the voter's node, or that the network should act against it. It is
/// paid from no fund.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    Copy,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PartialEq,
    Eq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(limit = 15000, unversioned)]
pub enum ContractVote {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractVoteV0),
}

impl ContractVote {
    /// A vote in the poll `poll_id`: in favour, or withdrawing the voter's earlier vote.
    pub fn new(poll_id: Identifier, in_favour: bool) -> Self {
        ContractVote::V0(ContractVoteV0 { poll_id, in_favour })
    }

    /// The poll, whose id names the contract and the exact version or action voted on.
    pub fn poll_id(&self) -> Identifier {
        match self {
            ContractVote::V0(v0) => v0.poll_id,
        }
    }

    /// Whether the vote is in favour (`true`) or withdraws an earlier one (`false`).
    pub fn in_favour(&self) -> bool {
        match self {
            ContractVote::V0(v0) => v0.in_favour,
        }
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        let original = ContractVote::new(Identifier::new([7; 32]), true);
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "pollId": Identifier::new([7; 32]),
                "inFavour": true,
            })
        );
        let recovered = ContractVote::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }
}
