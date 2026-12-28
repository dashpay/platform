//! What a call answers a host of either platform.

use std::ffi::CStr;

use serde::Serialize;
use zeroize::Zeroizing;

use crate::session::{SessionError, SessionResult};

/// A call's result as JSON, or why it failed.
pub struct Answer {
    /// The class of the failure, `None` when the call succeeded. The names are the ones the React
    /// Native package gives its hosts, so nothing on the way translates them.
    pub code: Option<&'static CStr>,
    /// The result as JSON (`null` when there is none), or the reason of the failure in words. Wiped
    /// when dropped, because a result may be a viewing key.
    pub text: Zeroizing<String>,
}

impl<T: Serialize> From<SessionResult<T>> for Answer {
    fn from(result: SessionResult<T>) -> Self {
        let error = match result {
            Ok(value) => match serde_json::to_string(&value) {
                Ok(text) => {
                    return Self {
                        code: None,
                        text: Zeroizing::new(text),
                    }
                }
                // Not reached: a result is strings, numbers and lists of them. If it were, the call
                // had been carried out, a payment included.
                Err(error) => SessionError::MaybeSent(error.to_string()),
            },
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
            text: Zeroizing::new(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
