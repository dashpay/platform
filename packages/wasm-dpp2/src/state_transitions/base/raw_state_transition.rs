use crate::impl_wasm_type_info;
use dpp::state_transition::split_form::RawStateTransition;
use wasm_bindgen::prelude::wasm_bindgen;

/// The exact transaction and optional witness bytes. The witness is opaque.
#[wasm_bindgen(js_name = RawStateTransition)]
#[derive(Clone)]
pub struct RawStateTransitionWasm(RawStateTransition);

impl From<RawStateTransition> for RawStateTransitionWasm {
    fn from(raw: RawStateTransition) -> Self {
        Self(raw)
    }
}

impl AsRef<RawStateTransition> for RawStateTransitionWasm {
    fn as_ref(&self) -> &RawStateTransition {
        &self.0
    }
}

#[wasm_bindgen(js_class = RawStateTransition)]
impl RawStateTransitionWasm {
    /// Supply the witness for split broadcasts. Legacy transactions can omit it.
    #[wasm_bindgen(constructor)]
    pub fn new(transaction: Vec<u8>, witness: Option<Vec<u8>>) -> Self {
        RawStateTransition {
            transaction,
            witness,
        }
        .into()
    }

    #[wasm_bindgen(getter)]
    pub fn transaction(&self) -> Vec<u8> {
        self.0.transaction.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn witness(&self) -> Option<Vec<u8>> {
        self.0.witness.clone()
    }

    /// The id the network knows the transition by, computed by Rust: the SHA-256 of
    /// `transaction`, never of the witness. `waitForStateTransitionResult` takes it as hex.
    pub fn id(&self) -> Vec<u8> {
        self.0.id().to_vec()
    }
}

impl_wasm_type_info!(RawStateTransitionWasm, RawStateTransition);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_preserve_both_arrays_and_compute_the_id_from_transaction_bytes() {
        let transaction = b"abc".to_vec();
        let expected_id =
            hex::decode("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
                .unwrap();
        for witness in [None, Some(vec![]), Some(vec![3, 4]), Some(vec![5])] {
            let raw = RawStateTransitionWasm::new(transaction.clone(), witness.clone());
            assert_eq!(raw.transaction(), transaction);
            assert_eq!(raw.witness(), witness);
            assert_eq!(raw.id(), expected_id);
        }
    }
}
