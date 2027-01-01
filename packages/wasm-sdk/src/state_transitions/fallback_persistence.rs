use crate::error::WasmSdkError;
use dash_sdk::Error;
use js_sys::{Function, Promise};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_dpp2::RawStateTransitionWasm;

#[wasm_bindgen(typescript_custom_section)]
const BEFORE_FALLBACK_SEND_TS: &str = r#"
export type BeforeFallbackSend = (attempt: RawStateTransition) => void | Promise<void>;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "BeforeFallbackSend")]
    pub type BeforeFallbackSendJs;
}

pub(super) async fn persist_fallback(
    callback: Function,
    attempt: RawStateTransitionWasm,
    failure: &mut Option<WasmSdkError>,
) -> Result<(), Box<Error>> {
    let persisted = async {
        let pending = callback.call1(&JsValue::UNDEFINED, &attempt.into())?;
        JsFuture::from(Promise::resolve(&pending)).await
    }
    .await;
    persisted.map(|_| ()).map_err(|error| {
        let detail = error
            .dyn_ref::<js_sys::Error>()
            .map(|error| String::from(error.message()))
            .or_else(|| error.as_string());
        let message = match detail {
            Some(detail) => format!("Failed to persist fallback attempt: {detail}"),
            None => "Failed to persist fallback attempt".into(),
        };
        *failure = Some(WasmSdkError::fallback_persistence(message.clone()));
        Box::new(Error::Generic(message))
    })
}
