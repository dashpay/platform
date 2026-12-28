use std::ffi::{c_char, CStr};
use std::ptr;

use super::{
    dash_shielded_answer_free, dash_shielded_host_new, dash_shielded_is_valid_address,
    dash_shielded_stop, dash_shielded_unshield, DashShieldedAnswer,
};

/// Read and free an answer, as Swift does.
fn taken(answer: DashShieldedAnswer) -> (Option<String>, String) {
    let read = |text: *const c_char| {
        unsafe { CStr::from_ptr(text) }
            .to_str()
            .unwrap()
            .to_string()
    };
    let code = (!answer.code.is_null()).then(|| read(answer.code));
    let text = read(answer.text);
    unsafe { dash_shielded_answer_free(answer) };
    (code, text)
}

#[test]
fn should_hand_over_a_result_as_json() {
    let host = dash_shielded_host_new();
    let stopped = unsafe { dash_shielded_stop(host, c"nobody".as_ptr()) };
    assert_eq!(taken(stopped), (None, "\"STOPPED\"".into()));
    let valid = unsafe { dash_shielded_is_valid_address(c"x".as_ptr(), c"testnet".as_ptr()) };
    assert_eq!(taken(valid), (None, "false".into()));
}

#[test]
fn should_class_a_payment_with_an_argument_that_is_no_text_as_not_sent() {
    let host = dash_shielded_host_new();
    let (word, broken) = (c"1".as_ptr(), c"\xff".as_ptr());
    for argument in [ptr::null(), broken] {
        let answer = unsafe { dash_shielded_unshield(host, word, word, word, argument) };
        let (code, reason) = taken(answer);
        assert!(code.is_some_and(|code| code.starts_with("NOT_SENT")));
        assert!(reason.starts_with("an argument is"), "{reason}");
    }
}
