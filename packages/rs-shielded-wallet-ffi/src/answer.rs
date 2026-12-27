//! What a call answers a host of either platform.

use std::ffi::CStr;

use serde::Serialize;

use crate::session::{SessionError, SessionResult};

/// A call's result as JSON, or why it failed.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// The class of the failure, `None` when the call succeeded. The names are the ones the React
    /// Native package gives its hosts, so nothing on the way translates them.
    pub code: Option<&'static CStr>,
    /// The result as JSON (`null` when there is none), or the reason of the failure in words.
    pub text: String,
}

impl<T: Serialize> From<SessionResult<T>> for Answer {
    fn from(result: SessionResult<T>) -> Self {
        let error = match result {
            Ok(value) => {
                // Every result is strings, numbers and lists of them, which JSON always holds.
                let text = serde_json::json!(value).to_string();
                return Self { code: None, text };
            }
            Err(error) => error,
        };
        let code = match &error {
            SessionError::Failed(_) => c"SHIELDED_ERROR",
            SessionError::NotSent {
                retryable: true, ..
            } => c"NOT_SENT_RETRYABLE",
            SessionError::NotSent { .. } => c"NOT_SENT",
            SessionError::MaybeSent(_) => c"MAYBE_SENT",
        };
        Self {
            code: Some(code),
            text: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests;
