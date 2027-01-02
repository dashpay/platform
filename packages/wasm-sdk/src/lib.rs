use wasm_bindgen::prelude::wasm_bindgen;

mod browser_storage;
pub mod context_provider;
mod contract_store;
pub mod decision_proposals;
pub mod document_create_cost;
pub mod document_type_layout;
pub mod dpns;
pub mod emergency_switches;
pub mod encrypted_for;
pub mod error;
pub mod logging;
pub mod moderation_charters;
pub mod private_contact_requests;
mod protocol_version_store;
pub mod queries;
pub mod sdk;
pub mod serialization;
pub mod settings;
pub mod smart_contracts;
pub mod state_transitions;
pub mod verified_context;
pub mod wallet;

// Re-export commonly used items
pub use dpns::*;
pub use error::{WasmSdkError, WasmSdkErrorKind};
pub use queries::{
    shielded::{ShieldedEncryptedNoteWasm, ShieldedNullifierStatusWasm},
    PlatformAddressInfoWasm, PlatformAddressPublicKeyWasm, ProofInfoWasm,
    ProofMetadataResponseWasm, ResponseMetadataWasm,
};
pub use state_transitions::fallback_persistence::BeforeFallbackSendJs;
pub use state_transitions::identity as state_transition_identity;
pub use state_transitions::identity_intent::IdentityTransitionIntentWasm;
pub use wallet::*;
pub use wasm_dpp2::*;

#[wasm_bindgen(start)]
pub async fn start() -> Result<(), WasmSdkError> {
    console_error_panic_hook::set_once();

    Ok(())
}
