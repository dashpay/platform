use serde_json::json;

use super::Answer;
use crate::session::{Poll, SessionError, SessionResult, Transaction};

fn failed(error: SessionError) -> (String, String) {
    let answer = Answer::from(SessionResult::<()>::Err(error));
    let code = answer.code.expect("a failure").to_str().expect("a name");
    (code.to_string(), answer.text.to_string())
}

#[test]
fn should_name_the_class_of_a_failure() {
    let reason = || "why".to_string();
    let not_sent = |retryable| SessionError::NotSent {
        reason: reason(),
        retryable,
    };
    for (error, code) in [
        (SessionError::Failed(reason()), "SHIELDED_ERROR"),
        (not_sent(false), "NOT_SENT"),
        (not_sent(true), "NOT_SENT_RETRYABLE"),
        (SessionError::MaybeSent(reason()), "MAYBE_SENT"),
    ] {
        assert_eq!(failed(error), (code.to_string(), reason()));
    }
}

#[test]
fn should_answer_a_poll_in_the_shape_the_react_native_package_reads() {
    let poll = Poll {
        alias: "main".into(),
        status: "SYNCED".into(),
        scan_progress: 100.0,
        network_block_height: 7,
        available_credits: "1".into(),
        total_credits: "2".into(),
        transactions: vec![Transaction {
            txid: "ab".into(),
            block_time_in_seconds: None,
            mined_height: Some(5),
            direction: "IN".into(),
            value: "1".into(),
            fee: None,
            to_address: None,
            memos: vec!["\u{1f600} \"hi\"".into()],
            status: "CONFIRMED".into(),
        }],
    };
    let answer = Answer::from(Ok(poll));
    assert_eq!(answer.code, None);
    let value: serde_json::Value = serde_json::from_str(&answer.text).expect("JSON");
    assert_eq!(
        value,
        json!({
            "alias": "main",
            "status": "SYNCED",
            "scanProgress": 100.0,
            "networkBlockHeight": 7,
            "availableCredits": "1",
            "totalCredits": "2",
            "transactions": [{
                "txid": "ab",
                "blockTimeInSeconds": null,
                "minedHeight": 5,
                "direction": "IN",
                "value": "1",
                "fee": null,
                "toAddress": null,
                "memos": ["\u{1f600} \"hi\""],
                "status": "CONFIRMED",
            }],
        })
    );
}

#[test]
fn should_answer_null_for_a_call_without_a_result() {
    assert_eq!(*Answer::from(Ok(())).text, "null");
}
