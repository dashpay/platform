//! Emergency switches (protocol version 16): code-defined off switches for single Platform
//! features, flipped by the evonodes with a masternode vote. A share of the evonodes pauses
//! the feature a switch gates; three quarters turn it off for good. Thin bindings over
//! `dash_sdk::platform::emergency_switches`: rs-sdk and Platform decide everything (which
//! switches exist, who may flip, how often, what a flip does); these functions read C
//! arguments, call rs-sdk, and write the result.
//!
//! # Naming a switch
//!
//! A switch is named by its camelCase name, the serde name of `EmergencySwitch` (for example
//! `"stopTransfersToCore"` or `"keyTypeBls12381"`), and read with serde, so a name this
//! binding accepts is exactly one rs-dpp knows. The reads write the same names.
//!
//! # Reading
//!
//! [`dash_sdk_emergency_switches_get`] returns where every switch stands, as a JSON object
//! naming the block that answered, and [`dash_sdk_emergency_switch_flips_get`] which evonodes
//! flipped one switch, as a JSON array.
//!
//! # Voting
//!
//! [`dash_sdk_emergency_switch_vote`] flips a switch, or withdraws a flip, for an evonode
//! from its voting private key and pro_tx_hash, exactly as
//! `dash_sdk_decision_proposal_cast_vote` answers a proposal (see
//! `crate::voting::masternode_vote`), and [`dash_sdk_emergency_switch_vote_with_signer`]
//! does the same with the host's signer.

mod json;
mod queries;
mod transitions;

pub use queries::*;
pub use transitions::*;

use crate::decision_proposal::required_str;
use crate::FFIError;
use dash_sdk::platform::emergency_switches::EmergencySwitch;
use serde_json::Value as JsonValue;
use std::ffi::c_char;

/// The switch the camelCase name at `switch_name` names, read with serde.
///
/// # Safety
/// `switch_name` must be null or point to a NUL-terminated string.
pub(crate) unsafe fn required_switch(
    switch_name: *const c_char,
) -> Result<EmergencySwitch, FFIError> {
    let name = required_str(switch_name, "switch_name")?;
    serde_json::from_value(JsonValue::String(name.to_string())).map_err(|e| {
        FFIError::InvalidParameter(format!("switch_name is not an emergency switch: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn should_read_a_switch_by_its_camel_case_name_and_refuse_anything_else() {
        let stop = CString::new("stopTransfersToCore").expect("no NUL");
        let bls = CString::new("keyTypeBls12381").expect("no NUL");
        let pascal = CString::new("StopTransfersToCore").expect("no NUL");
        let unknown = CString::new("stopEverything").expect("no NUL");
        unsafe {
            assert_eq!(
                required_switch(stop.as_ptr()).expect("reads"),
                EmergencySwitch::StopTransfersToCore
            );
            assert_eq!(
                required_switch(bls.as_ptr()).expect("reads"),
                EmergencySwitch::KeyTypeBls12381
            );
            for refused in [
                required_switch(std::ptr::null()),
                required_switch(pascal.as_ptr()),
                required_switch(unknown.as_ptr()),
            ] {
                assert!(
                    matches!(refused, Err(FFIError::InvalidParameter(_))),
                    "{refused:?}"
                );
            }
        }
    }
}
