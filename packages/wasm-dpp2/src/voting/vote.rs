use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::voting::resource_vote_choice::ResourceVoteChoiceWasm;
use crate::voting::vote_poll::VotePollWasm;
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::voting::votes::Vote;
use dpp::voting::votes::contract_vote::ContractVote;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::yes_no_vote::YesNoVote;
use dpp::voting::votes::yes_no_vote::accessors::v0::YesNoVoteGettersV0;
use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
use wasm_bindgen::prelude::wasm_bindgen;

// The custom section is a wasm-target artifact, so only the attribute is gated on it. The
// constant itself stays visible to Rust, which lets the switch names this type lists be
// checked against the ones rs-dpp has.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen(typescript_custom_section))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const TS_TYPES: &str = r#"
/**
 * A yes/no vote's answer, the same as a plain object and as JSON.
 */
export type YesNoAbstainVoteChoiceName = "yes" | "no" | "abstain";

/**
 * An emergency switch, the same as a plain object and as JSON: a feature the
 * evonodes can pause and turn off.
 */
export type EmergencySwitchName =
    | "stopTransfersToCore"
    | "platformAddressSpends"
    | "keyTypeEcdsaSecp256k1"
    | "keyTypeBls12381"
    | "keyTypeEcdsaHash160"
    | "keyTypeBip13ScriptHash"
    | "keyTypeEddsa25519Hash160"
    | "shieldedPools"
    | "assetLockFunding"
    | "keyTypeMlDsa65"
    | "keyTypeMlKem768"
    | "keyTypeMlKem1024"
    | "keyTypeSlhDsaSha2128s"
    | "keyTypeMlDsa65Hash256"
    | "keyTypeEcdsaP384"
    | "keyTypeMlDsa65EcdsaP384"
    | "keyTypeMlDsa44"
    | "keyTypeMlKem768EcdhP384"
    | "keyTypeMlDsa65EcdsaP384Hash256"
    | "smartContracts";

/**
 * Vote serialized as a plain object.
 *
 * Internally tagged with `$type` ($-prefix because the level also carries
 * the inner vote's `$formatVersion`). Each variant flattens its V0 body — no
 * `data` wrapper. A yes/no vote names its poll by id only. A vote on an
 * emergency switch answers no poll: it flips the switch or withdraws the
 * voter's flip. A vote about a contract names its poll by id and is in favour,
 * or withdraws the voter's earlier vote.
 */
export type VoteObject =
    | {
          $type: "resourceVote";
          $formatVersion: string;
          votePoll: VotePollObject;
          resourceVoteChoice: ResourceVoteChoiceObject;
      }
    | {
          $type: "yesNoVote";
          $formatVersion: string;
          votePollId: Uint8Array;
          voteChoice: YesNoAbstainVoteChoiceName;
      }
    | {
          $type: "contractVote";
          $formatVersion: string;
          pollId: Uint8Array;
          inFavour: boolean;
      }
    | {
          $type: "emergencySwitchVote";
          $formatVersion: string;
          switch: EmergencySwitchName;
          flipped: boolean;
      };

/**
 * Vote serialized as JSON.
 */
export type VoteJSON =
    | {
          $type: "resourceVote";
          $formatVersion: string;
          votePoll: VotePollJSON;
          resourceVoteChoice: ResourceVoteChoiceJSON;
      }
    | {
          $type: "yesNoVote";
          $formatVersion: string;
          votePollId: string;
          voteChoice: YesNoAbstainVoteChoiceName;
      }
    | {
          $type: "contractVote";
          $formatVersion: string;
          pollId: string;
          inFavour: boolean;
      }
    | {
          $type: "emergencySwitchVote";
          $formatVersion: string;
          switch: EmergencySwitchName;
          flipped: boolean;
      };
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "VoteObject")]
    pub type VoteObjectJs;

    #[wasm_bindgen(typescript_type = "VoteJSON")]
    pub type VoteJSONJs;
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[wasm_bindgen(js_name = "Vote")]
pub struct VoteWasm(Vote);

impl From<Vote> for VoteWasm {
    fn from(vote: Vote) -> Self {
        Self(vote)
    }
}

impl From<VoteWasm> for Vote {
    fn from(vote: VoteWasm) -> Self {
        vote.0
    }
}

#[wasm_bindgen(js_class = Vote)]
impl VoteWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        #[wasm_bindgen(js_name = "votePoll")] vote_poll: &VotePollWasm,
        #[wasm_bindgen(js_name = "resourceVoteChoice")]
        resource_vote_choice: &ResourceVoteChoiceWasm,
    ) -> WasmDppResult<Self> {
        Ok(VoteWasm(Vote::ResourceVote(ResourceVote::V0(
            ResourceVoteV0::try_new(
                vote_poll.clone().into(),
                resource_vote_choice.clone().into(),
            )?,
        ))))
    }

    /// The poll a resource vote answers. A yes/no vote and a vote about a contract name their
    /// poll by id only: they have `pollId` instead.
    #[wasm_bindgen(getter = poll)]
    pub fn poll(&self) -> WasmDppResult<VotePollWasm> {
        match &self.0 {
            Vote::ResourceVote(vote) => Ok(vote.vote_poll().clone().into()),
            Vote::YesNoVote(_) | Vote::ContractVote(_) => Err(names_its_poll_by_id()),
            Vote::EmergencySwitchVote(_) => Err(answers_no_poll()),
        }
    }

    /// The id of the poll a yes/no vote or a vote about a contract answers.
    #[wasm_bindgen(getter = "pollId")]
    pub fn poll_id(&self) -> WasmDppResult<IdentifierWasm> {
        match &self.0 {
            Vote::ResourceVote(_) => Err(not_a_yes_no_vote()),
            Vote::YesNoVote(vote) => Ok(vote.vote_poll_id().into()),
            Vote::ContractVote(vote) => Ok(vote.poll_id().into()),
            Vote::EmergencySwitchVote(_) => Err(answers_no_poll()),
        }
    }

    /// The resource vote choice of a resource vote. A yes/no vote has `yesNoChoice` instead.
    #[wasm_bindgen(getter = choice)]
    pub fn choice(&self) -> WasmDppResult<ResourceVoteChoiceWasm> {
        match &self.0 {
            Vote::ResourceVote(vote) => Ok(vote.resource_vote_choice().into()),
            Vote::YesNoVote(_) => Err(not_a_resource_vote()),
            Vote::ContractVote(_) => Err(is_about_a_contract()),
            Vote::EmergencySwitchVote(_) => Err(answers_no_poll()),
        }
    }

    /// The answer of a yes/no vote: `yes`, `no` or `abstain`.
    #[wasm_bindgen(getter = "yesNoChoice")]
    pub fn yes_no_choice(&self) -> WasmDppResult<String> {
        match &self.0 {
            Vote::ResourceVote(_) => Err(not_a_yes_no_vote()),
            // The name the choice's serde writes, so it always matches `toJSON()`.
            Vote::YesNoVote(vote) => serde_json::to_value(vote.vote_choice())
                .map_err(|e| WasmDppError::serialization(e.to_string()))?
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| {
                    WasmDppError::serialization("a yes/no vote choice without a name".to_string())
                }),
            Vote::ContractVote(_) => Err(is_about_a_contract()),
            Vote::EmergencySwitchVote(_) => Err(answers_no_poll()),
        }
    }

    /// A vote on an emergency switch: it flips `emergencySwitch`, or withdraws the voter's
    /// flip of it when `flipped` is false. Only an evonode's vote is accepted, and the vote
    /// is free.
    #[wasm_bindgen(js_name = "emergencySwitch")]
    pub fn emergency_switch_vote(
        #[wasm_bindgen(
            js_name = "emergencySwitch",
            unchecked_param_type = "EmergencySwitchName"
        )]
        emergency_switch: String,
        flipped: bool,
    ) -> WasmDppResult<VoteWasm> {
        // The name the switch's serde reads, so it always matches `toJSON()`.
        let switch: EmergencySwitch = serde_json::from_value(serde_json::Value::String(
            emergency_switch.clone(),
        ))
        .map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{emergency_switch}' is not an emergency switch"
            ))
        })?;
        Ok(VoteWasm(Vote::EmergencySwitchVote(
            EmergencySwitchVote::new(switch, flipped),
        )))
    }

    /// The switch a vote on an emergency switch names; `undefined` for a vote on a poll.
    #[wasm_bindgen(
        getter = "emergencySwitchName",
        unchecked_return_type = "EmergencySwitchName | undefined"
    )]
    pub fn emergency_switch_name(&self) -> WasmDppResult<Option<String>> {
        match &self.0 {
            Vote::ResourceVote(_) | Vote::YesNoVote(_) | Vote::ContractVote(_) => Ok(None),
            // The name the switch's serde writes, so it always matches `toJSON()`.
            Vote::EmergencySwitchVote(vote) => serde_json::to_value(vote.switch())
                .map_err(|e| WasmDppError::serialization(e.to_string()))?
                .as_str()
                .map(|name| Some(name.to_owned()))
                .ok_or_else(|| {
                    WasmDppError::serialization("an emergency switch without a name".to_string())
                }),
        }
    }

    /// Whether a vote on an emergency switch flips it (`true`) or withdraws the voter's flip
    /// (`false`); `undefined` for a vote on a poll.
    #[wasm_bindgen(getter = flipped)]
    pub fn flipped(&self) -> Option<bool> {
        match &self.0 {
            Vote::ResourceVote(_) | Vote::YesNoVote(_) | Vote::ContractVote(_) => None,
            Vote::EmergencySwitchVote(vote) => Some(vote.flipped()),
        }
    }

    /// A vote in a poll about a contract with code: in favour of it, or withdrawing the
    /// voter's earlier vote when `inFavour` is false. Only an evonode's vote is accepted, and
    /// the vote is free.
    #[wasm_bindgen(js_name = "contractVote")]
    pub fn contract_vote(
        #[wasm_bindgen(js_name = "pollId")] poll_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "inFavour")] in_favour: bool,
    ) -> WasmDppResult<VoteWasm> {
        let vote = ContractVote::new(poll_id.try_into()?, in_favour);
        Ok(VoteWasm(Vote::ContractVote(vote)))
    }

    /// Whether a vote about a contract is in favour (`true`) or withdraws the voter's earlier
    /// vote (`false`); `undefined` for any other vote.
    #[wasm_bindgen(getter = "inFavour")]
    pub fn in_favour(&self) -> Option<bool> {
        match &self.0 {
            Vote::ContractVote(vote) => Some(vote.in_favour()),
            Vote::ResourceVote(_) | Vote::YesNoVote(_) | Vote::EmergencySwitchVote(_) => None,
        }
    }

    #[wasm_bindgen(setter = poll)]
    pub fn set_poll(&mut self, poll: &VotePollWasm) -> WasmDppResult<()> {
        self.0 = match self.0.clone() {
            Vote::ResourceVote(vote) => Vote::ResourceVote(ResourceVote::V0(
                ResourceVoteV0::try_new(poll.clone().into(), vote.resource_vote_choice())?,
            )),
            Vote::YesNoVote(_) | Vote::ContractVote(_) => return Err(names_its_poll_by_id()),
            Vote::EmergencySwitchVote(_) => return Err(answers_no_poll()),
        };

        Ok(())
    }

    #[wasm_bindgen(setter = "pollId")]
    pub fn set_poll_id(
        &mut self,
        #[wasm_bindgen(js_name = "pollId")] poll_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        let vote_poll_id = poll_id.try_into()?;
        self.0 = match self.0.clone() {
            Vote::ResourceVote(_) => return Err(not_a_yes_no_vote()),
            Vote::YesNoVote(vote) => Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
                vote_poll_id,
                vote_choice: vote.vote_choice(),
            })),
            Vote::ContractVote(vote) => {
                Vote::ContractVote(ContractVote::new(vote_poll_id, vote.in_favour()))
            }
            Vote::EmergencySwitchVote(_) => return Err(answers_no_poll()),
        };

        Ok(())
    }

    #[wasm_bindgen(setter = choice)]
    pub fn set_choice(&mut self, choice: &ResourceVoteChoiceWasm) -> WasmDppResult<()> {
        self.0 = match self.0.clone() {
            Vote::ResourceVote(vote) => Vote::ResourceVote(ResourceVote::V0(
                ResourceVoteV0::try_new(vote.vote_poll().clone(), choice.clone().into())?,
            )),
            Vote::YesNoVote(_) => return Err(not_a_resource_vote()),
            Vote::ContractVote(_) => return Err(is_about_a_contract()),
            Vote::EmergencySwitchVote(_) => return Err(answers_no_poll()),
        };

        Ok(())
    }
}

/// The resource vote choice exists on a resource vote only.
fn not_a_resource_vote() -> WasmDppError {
    WasmDppError::invalid_argument("this vote is a yes/no vote, not a resource vote".to_string())
}

/// The poll id and the yes/no answer exist on a yes/no vote only.
fn not_a_yes_no_vote() -> WasmDppError {
    WasmDppError::invalid_argument("this vote is a resource vote, not a yes/no vote".to_string())
}

/// A vote on an emergency switch answers no poll and carries no choice.
fn answers_no_poll() -> WasmDppError {
    WasmDppError::invalid_argument(
        "this vote is on an emergency switch: it answers no poll and has no choice".to_string(),
    )
}

/// A vote about a contract is in favour or not, and has no other choice.
fn is_about_a_contract() -> WasmDppError {
    WasmDppError::invalid_argument("this vote is about a contract: use inFavour".to_string())
}

/// A yes/no vote and a vote about a contract carry their poll's id, not the poll.
fn names_its_poll_by_id() -> WasmDppError {
    WasmDppError::invalid_argument("this vote names its poll by id only: use pollId".to_string())
}

impl_try_from_js_value!(VoteWasm, "Vote");
impl_wasm_conversions_inner!(
    VoteWasm,
    Vote,
    Vote,
    VoteObjectJs,
    VoteJSONJs;
    holds property values
);
impl_wasm_type_info!(VoteWasm, Vote);

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::version::PlatformVersion;

    /// `EmergencySwitchName` is written by hand, so a switch added to rs-dpp must be added to
    /// it too: TypeScript callers could not name the new switch otherwise.
    #[test]
    fn should_name_every_emergency_switch_in_the_typescript_type() {
        let existing =
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version");
        assert!(!existing.is_empty());
        for switch in existing {
            let name = serde_json::to_string(switch).expect("a switch serializes to its name");
            assert!(
                TS_TYPES.contains(&format!("| {name}")),
                "EmergencySwitchName lacks {name}"
            );
        }
    }
}
