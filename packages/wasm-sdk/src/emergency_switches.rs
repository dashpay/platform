//! Emergency switches, served from protocol version 16: off switches for single Platform
//! features, each defined in code and flipped by the evonodes. Where each switch stands
//! (`getEmergencySwitches`), which evonodes voted on one (`getEmergencySwitchFlips`), and the
//! vote an evonode casts (`emergencySwitchVote`).

use crate::queries::voting::yes_no::set;
use crate::sdk::WasmSdk;
use crate::state_transitions::identity::MasternodeVoteSigning;
use crate::{ProofMetadataResponseWasm, WasmSdkError};
use dash_sdk::dpp::identifier::Identifier;
use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchEffect, EmergencySwitchFlips, EmergencySwitchFlipsQuery,
    EmergencySwitchSnapshot, EmergencySwitchSnapshotEntry, EmergencySwitchStatuses,
    EmergencySwitchStatusesQuery,
};
use dash_sdk::platform::Fetch;
use dash_sdk::Sdk;
use js_sys::{Array, BigInt, Object};
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::error::WasmDppError;
use wasm_dpp2::identifier::{IdentifierLikeJs, IdentifierWasm};
use wasm_dpp2::utils::{try_from_options_with, try_to_string};
use wasm_dpp2::VoteWasm;

#[wasm_bindgen(typescript_custom_section)]
const EMERGENCY_SWITCHES_TS: &'static str = r#"
/** Where an emergency switch stands. */
export interface EmergencySwitchStatus {
  /** The switch. */
  emergencySwitch: EmergencySwitchName;
  /** The evonodes that were not banned and had the switch flipped when a block last advanced it. */
  flippedEvonodes: number;
  /** The evonodes that were not banned at that block. */
  totalEvonodes: number;
  /**
   * How many of the pause tiers are spent: fired, or all of them once the switch turned off,
   * which starts no pause. A spent tier never fires again.
   */
  pauseTiersFired: number;
  /**
   * The block time, in milliseconds, the current or last pause ends at. It stays set after
   * the pause ended: read `paused` for whether the feature is paused.
   */
  pausedUntilMs?: bigint;
  /**
   * Whether the feature is paused, and so resumes at `pausedUntilMs`, at the time of the block
   * that answered the read. Decided by Platform's rules, not the caller's clock; false once
   * the switch is off.
   */
  paused: boolean;
  /** The time, in milliseconds, of the block that turned the feature off. */
  offSinceMs?: bigint;
  /** Whether the feature is off. Off is latched: only a later protocol version undoes it. */
  off: boolean;
}

/** An evonode's stored flip of an emergency switch. */
export interface EmergencySwitchFlip {
  /**
   * The evonode's pro tx hash, in ProTxHash order: the order `masternodeProTxHash` of a vote
   * and `startAfterProTxHash` of the flips read take.
   */
  proTxHash: Identifier;
  /** Whether the evonode has the switch flipped; false once it withdrew its flip. */
  flipped: boolean;
  /** How many times the evonode changed its flip, its first flip included. */
  changes: number;
}

/** Options for an evonode's vote on an emergency switch. */
export interface EmergencySwitchVoteOptions {
  /** The evonode's ProTxHash, in ProTxHash order. */
  masternodeProTxHash: IdentifierLike;
  /** The switch voted on. */
  emergencySwitch: EmergencySwitchName;
  /** true flips the switch, false withdraws the evonode's flip. */
  flipped: boolean;
  /** The evonode's voting public key. */
  votingKey: IdentityPublicKey;
  /** Signer containing the private key of the voting key. */
  signer: IdentitySigner;
  /** Optional settings for the broadcast operation. */
  settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "EmergencySwitchVoteOptions")]
    pub type EmergencySwitchVoteOptionsJs;
}

/// The switch a name stands for: the name its serde reads and writes, so it always matches
/// the JSON form of a vote.
fn switch_from_name(name: &str) -> Result<EmergencySwitch, WasmSdkError> {
    serde_json::from_value(serde_json::Value::String(name.to_owned()))
        .map_err(|_| WasmSdkError::invalid_argument(format!("'{name}' is not an emergency switch")))
}

fn switch_name(switch: EmergencySwitch) -> Result<String, WasmSdkError> {
    serde_json::to_value(switch)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| WasmSdkError::generic("an emergency switch without a name"))
}

fn status_to_js(entry: &EmergencySwitchSnapshotEntry) -> Result<JsValue, WasmSdkError> {
    let switch = entry.switch();
    let status = entry.status();
    let object = Object::new();
    set(
        &object,
        "emergencySwitch",
        JsValue::from_str(&switch_name(switch)?),
    )?;
    set(
        &object,
        "flippedEvonodes",
        JsValue::from(status.flipped_evonodes()),
    )?;
    set(
        &object,
        "totalEvonodes",
        JsValue::from(status.total_evonodes()),
    )?;
    set(
        &object,
        "pauseTiersFired",
        JsValue::from(status.pause_tiers_fired()),
    )?;
    if let Some(paused_until_ms) = status.paused_until_ms() {
        set(
            &object,
            "pausedUntilMs",
            BigInt::from(paused_until_ms).into(),
        )?;
    }
    if let Some(off_since_ms) = status.off_since_ms() {
        set(&object, "offSinceMs", BigInt::from(off_since_ms).into())?;
    }
    // Read from the effect rs-dpp decides at the time of the block that answered.
    set(
        &object,
        "paused",
        JsValue::from(matches!(
            entry.effect(),
            EmergencySwitchEffect::Paused { .. }
        )),
    )?;
    set(
        &object,
        "off",
        JsValue::from(matches!(entry.effect(), EmergencySwitchEffect::Off { .. })),
    )?;
    Ok(object.into())
}

/// Every switch of `snapshot`, in its order: the switches that exist at the protocol version
/// of the block that answered, each with where it stands. A switch nobody has voted on has no
/// stored status and stands at the default.
fn snapshot_to_js(snapshot: &EmergencySwitchSnapshot) -> Result<JsValue, WasmSdkError> {
    let array = Array::new();
    for entry in snapshot.switches() {
        array.push(&status_to_js(entry)?);
    }
    Ok(array.into())
}

fn flips_to_js(flips: Option<EmergencySwitchFlips>) -> Result<JsValue, WasmSdkError> {
    let array = Array::new();
    for (pro_tx_hash, flip) in flips.unwrap_or_default().0 {
        let object = Object::new();
        set(
            &object,
            "proTxHash",
            IdentifierWasm::from(Identifier::new(pro_tx_hash)).into(),
        )?;
        set(&object, "flipped", JsValue::from(flip.flipped()))?;
        set(&object, "changes", JsValue::from(flip.changes()))?;
        array.push(&object.into());
    }
    Ok(array.into())
}

fn flips_query(
    emergency_switch: &str,
    start_after_pro_tx_hash: Option<IdentifierLikeJs>,
    limit: Option<u16>,
) -> Result<EmergencySwitchFlipsQuery, WasmSdkError> {
    let mut query = EmergencySwitchFlipsQuery::new(switch_from_name(emergency_switch)?);
    if let Some(pro_tx_hash) = start_after_pro_tx_hash {
        let pro_tx_hash: Identifier = pro_tx_hash.try_into()?;
        query = query.after(pro_tx_hash.to_buffer());
    }
    if let Some(limit) = limit {
        query = query.with_limit(limit);
    }
    Ok(query)
}

#[wasm_bindgen]
impl WasmSdk {
    /// Where each emergency switch stands: how many evonodes have it flipped, until when the
    /// feature it gates is paused, and whether the feature is off. Lists every switch that
    /// exists at the protocol version of the block that answered, in id order. Networks serve
    /// it from protocol version 16.
    ///
    /// # Example
    /// ```javascript
    /// const switches = await sdk.getEmergencySwitches();
    /// const core = switches.find((s) => s.emergencySwitch === 'stopTransfersToCore');
    /// if (core.off) console.log('withdrawals to Core are off');
    /// ```
    #[wasm_bindgen(
        js_name = "getEmergencySwitches",
        unchecked_return_type = "EmergencySwitchStatus[]"
    )]
    pub async fn get_emergency_switches(&self) -> Result<JsValue, WasmSdkError> {
        let sdk: &Sdk = self.as_ref();
        snapshot_to_js(&sdk.emergency_switch_snapshot().await?)
    }

    /// Where each emergency switch stands, together with the proof and metadata.
    #[wasm_bindgen(
        js_name = "getEmergencySwitchesWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<EmergencySwitchStatus[]>"
    )]
    pub async fn get_emergency_switches_with_proof_info(
        &self,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let (statuses, metadata, proof) = EmergencySwitchStatuses::fetch_with_metadata_and_proof(
            self.as_ref(),
            EmergencySwitchStatusesQuery,
            None,
        )
        .await?;
        let snapshot = EmergencySwitchSnapshot::new(statuses, &metadata)?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            snapshot_to_js(&snapshot)?,
            metadata,
            proof,
        ))
    }

    /// The evonodes' stored flips of one emergency switch, in pro tx hash order. An evonode
    /// that withdrew its flip is still listed, with `flipped` false. Networks serve it from
    /// protocol version 16.
    ///
    /// @param emergencySwitch - The switch.
    /// @param startAfterProTxHash - The `proTxHash` of the last flip of the page before, for
    /// the next page. Like `masternodeProTxHash` of a vote it is in ProTxHash order, the order
    /// the flips are listed in and `proTxHash` is returned in, so a returned `proTxHash` can be
    /// passed back as it is.
    /// @param limit - The most flips to return; 100 when not given.
    #[wasm_bindgen(
        js_name = "getEmergencySwitchFlips",
        unchecked_return_type = "EmergencySwitchFlip[]"
    )]
    pub async fn get_emergency_switch_flips(
        &self,
        #[wasm_bindgen(
            js_name = "emergencySwitch",
            unchecked_param_type = "EmergencySwitchName"
        )]
        emergency_switch: String,
        #[wasm_bindgen(js_name = "startAfterProTxHash")] start_after_pro_tx_hash: Option<
            IdentifierLikeJs,
        >,
        limit: Option<u16>,
    ) -> Result<JsValue, WasmSdkError> {
        let query = flips_query(&emergency_switch, start_after_pro_tx_hash, limit)?;
        let flips = EmergencySwitchFlips::fetch(self.as_ref(), query).await?;
        flips_to_js(flips)
    }

    /// The evonodes' stored flips of one emergency switch, together with the proof and
    /// metadata.
    #[wasm_bindgen(
        js_name = "getEmergencySwitchFlipsWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<EmergencySwitchFlip[]>"
    )]
    pub async fn get_emergency_switch_flips_with_proof_info(
        &self,
        #[wasm_bindgen(
            js_name = "emergencySwitch",
            unchecked_param_type = "EmergencySwitchName"
        )]
        emergency_switch: String,
        #[wasm_bindgen(js_name = "startAfterProTxHash")] start_after_pro_tx_hash: Option<
            IdentifierLikeJs,
        >,
        limit: Option<u16>,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = flips_query(&emergency_switch, start_after_pro_tx_hash, limit)?;
        let (flips, metadata, proof) =
            EmergencySwitchFlips::fetch_with_metadata_and_proof(self.as_ref(), query, None).await?;
        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            flips_to_js(flips)?,
            metadata,
            proof,
        ))
    }

    /// Casts an evonode's vote on an emergency switch: it flips the switch, or withdraws the
    /// evonode's flip. The vote is free. The network accepts it from an evonode only, a
    /// limited number of times per switch, and does not let a flip be withdrawn while the
    /// feature is paused.
    ///
    /// @param options - The evonode's ProTxHash, the switch, whether it is flipped, and the
    /// voting key with its signer.
    /// @returns The vote as Platform recorded it
    #[wasm_bindgen(js_name = "emergencySwitchVote")]
    pub async fn emergency_switch_vote(
        &self,
        options: EmergencySwitchVoteOptionsJs,
    ) -> Result<VoteWasm, WasmSdkError> {
        let pro_tx_hash: Identifier =
            IdentifierWasm::try_from_options(&options, "masternodeProTxHash")?.into();
        let emergency_switch = try_from_options_with(&options, "emergencySwitch", |value| {
            try_to_string(value, "emergencySwitch")
        })?;
        let switch = switch_from_name(&emergency_switch)?;
        let flipped = try_from_options_with(&options, "flipped", |value| {
            value.as_bool().ok_or_else(|| {
                WasmDppError::invalid_argument("flipped must be a boolean".to_string())
            })
        })?;
        let signing = MasternodeVoteSigning::from_options(&options)?;
        let sdk: &Sdk = self.as_ref();
        let vote = sdk.emergency_switch_vote(switch, flipped).await?;
        self.put_masternode_vote(pro_tx_hash, vote, signing).await
    }
}
