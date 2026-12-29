//! Classification belongs to the broadcast transport, never to generic reads.
use crate::transport::{RequestErrorClassification, TransportError};
use crate::{CanRetry, TenderdashErrorCode};
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{alphabet, Engine};
use ciborium::Value;
use dapi_grpc::platform::COMMITTED_HEIGHT_HEADER;
use dapi_grpc::tonic::{Code, ConnectError};
use std::error::Error;

/// The largest CBOR map read out of a status.
const MAX_ENVELOPE_SIZE: usize = 65_536;

/// The code of Drive's own failure in a CheckTx response.
const DRIVE_INTERNAL_ERROR: u8 = 13;

/// Drive pads the base64 of its error info. The padding can be lost where the text is copied,
/// so it is not required.
const INFO_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

const PROCESSING_REJECTION: &str = "State Transition processing error. Please report faulty state transition and try to create a new state transition with different hash as a workaround.";

impl TransportError {
    /// Typed Tenderdash refusal. Require both fields so unrelated statuses
    /// cannot trigger a change of transaction form.
    ///
    /// For MempoolIsFull (-32002), rs-dapi omits the application code so
    /// legacy js-dapi-client can fail over. Its ResourceExhausted status
    /// with ratelimit-reset is still a definite, retriable refusal.
    pub fn tenderdash_code(&self) -> Option<TenderdashErrorCode> {
        let Self::Grpc(status) = self;
        let code: i32 = status.metadata().get("code")?.to_str().ok()?.parse().ok()?;
        let kind = TenderdashErrorCode::try_from(code).ok()?;
        (kind.grpc_code() == status.code()).then_some(kind)
    }

    /// Drive's error text when this is DAPI's answer that Drive failed to evaluate the CheckTx
    /// of the bytes just sent, and nothing else.
    ///
    /// Tenderdash adds no transaction the application answered with a code, so such a node did
    /// not accept this delivery. That is the node's word alone: it can end the wait for a
    /// result, not show that the transition will not execute. DAPI passes Drive's error info
    /// on still encoded only there.
    /// After a cache hit or a JSON-RPC error, which say nothing about admission, it decodes the
    /// text or sends none, even under the same status and code. Anything but the encoded info
    /// is therefore `None`, and so is an answer that could be read two ways, such as one with
    /// a repeated header.
    pub fn check_tx_internal_error(&self) -> Option<String> {
        let Self::Grpc(status) = self;
        let header = only(status.metadata().get_all("code").iter())?
            .to_str()
            .ok()?;
        if status.code() != Code::Internal || header != DRIVE_INTERNAL_ERROR.to_string() {
            return None;
        }
        let data = only(status.metadata().get_all_bin("drive-error-data-bin").iter())?
            .to_bytes()
            .ok()?;
        let (code, info) = read_error_map(&data)?;
        if code != Some(Value::from(DRIVE_INTERNAL_ERROR)) {
            return None;
        }
        let (_, message) = read_error_map(&INFO_BASE64.decode(info).ok()?)?;
        (!message.is_empty()).then_some(message)
    }

    /// Commit height reported by the node. This is a hint, not an inclusion proof.
    pub fn committed_height(&self) -> Option<u64> {
        if self.tenderdash_code()? != TenderdashErrorCode::TxAlreadyCommitted {
            return None;
        }
        let Self::Grpc(status) = self;
        status
            .metadata()
            .get(COMMITTED_HEIGHT_HEADER)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }
}

/// The value `values` yields, when it yields exactly one.
fn only<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

/// The `code` and the text `message` of the CBOR map that is the whole of `bytes`. `None` when
/// `bytes` are longer than [MAX_ENVELOPE_SIZE], something follows the map, or either key occurs
/// twice.
fn read_error_map(bytes: &[u8]) -> Option<(Option<Value>, String)> {
    if bytes.len() > MAX_ENVELOPE_SIZE {
        return None;
    }
    // ciborium reads one value and leaves what follows it. It bounds the nesting itself.
    let mut rest = bytes;
    let map = ciborium::from_reader::<Value, _>(&mut rest)
        .ok()?
        .into_map()
        .ok()?;
    if !rest.is_empty() {
        return None;
    }
    let (mut code, mut message) = (None, None);
    for (key, value) in map {
        let field = match key.as_text() {
            Some("code") => &mut code,
            Some("message") => &mut message,
            _ => continue,
        };
        if field.replace(value).is_some() {
            return None;
        }
    }
    Some((code, message?.into_text().ok()?))
}

pub(super) fn classify_error(error: &TransportError) -> RequestErrorClassification {
    let TransportError::Grpc(status) = error;
    let definite = |retry| RequestErrorClassification {
        possibly_accepted: false,
        retry,
    };
    let uncertain = |retry| RequestErrorClassification {
        possibly_accepted: true,
        retry,
    };
    let mut source = status.source();
    while let Some(cause) = source {
        if cause.is::<ConnectError>() {
            return definite(error.can_retry());
        }
        source = cause.source();
    }
    // An application refusal ends sending, even under an unusual gRPC code.
    // It says nothing about earlier attempts, whose history the executor retains.
    if status
        .metadata()
        .contains_key("dash-serialized-consensus-error-bin")
    {
        return definite(false);
    }
    if let Some(code) = error.tenderdash_code() {
        return match code {
            TenderdashErrorCode::TxAlreadyCommitted => uncertain(false),
            // A cache hit can outlive a transaction dropped after CheckTx.
            TenderdashErrorCode::TxAlreadyExists
            | TenderdashErrorCode::Timeout
            | TenderdashErrorCode::BroadcastConfirmationNotReceived => uncertain(true),
            TenderdashErrorCode::MempoolIsFull | TenderdashErrorCode::TooManyRequests => {
                definite(true)
            }
            TenderdashErrorCode::TxTooLarge
            | TenderdashErrorCode::TxMalformed
            | TenderdashErrorCode::WitnessesForbidden
            | TenderdashErrorCode::WitnessNotHeld => definite(false),
        };
    }
    let message = status
        .message()
        .strip_prefix("Internal error: ")
        .unwrap_or(status.message());
    if status.code() == Code::Internal && message == PROCESSING_REJECTION {
        // A cache hit can precede mempool insertion; successful standalone CheckTx
        // does not rule out the original submission. Stop sending, but check its result.
        return uncertain(false);
    }
    // This node says it did not take the bytes, so it leaves nothing to wait for, and another
    // may take them.
    if error.check_tx_internal_error().is_some() {
        return definite(error.can_retry());
    }
    if status.code() == Code::AlreadyExists {
        return uncertain(!matches!(
            message,
            "state transition already in mempool" | "state transition already in chain"
        ));
    }
    if status.code() == Code::ResourceExhausted
        && message == "broadcasting state transition is timed out"
    {
        return uncertain(error.can_retry());
    }
    if matches!(
        status.code(),
        Code::DeadlineExceeded
            | Code::Cancelled
            | Code::Unknown
            | Code::Internal
            | Code::Aborted
            | Code::DataLoss
            | Code::Unavailable
    ) {
        return uncertain(error.can_retry());
    }
    definite(error.can_retry())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use ciborium::Value;
    use dapi_grpc::tonic::metadata::MetadataValue;
    use dapi_grpc::tonic::Status;

    #[test]
    fn should_classify_admission_refusals_without_marking_them_possibly_accepted() {
        for message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let outcome =
                classify_error(&TransportError::Grpc(Status::failed_precondition(message)));
            assert!(!outcome.possibly_accepted);
            assert!(!outcome.retry);
        }

        let mut status = Status::resource_exhausted(
            "state transition verification capacity is temporarily unavailable; retry",
        );
        status
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::from_static("1"));
        let outcome = classify_error(&TransportError::Grpc(status));
        assert!(!outcome.possibly_accepted);
        assert!(outcome.retry);
    }

    #[test]
    fn should_retry_a_full_mempool_without_application_metadata() {
        let mut status = Status::resource_exhausted("mempool is full");
        status
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::from_static("5"));
        let error = TransportError::Grpc(status);
        assert_eq!(error.tenderdash_code(), None);
        let outcome = classify_error(&error);
        assert!(!outcome.possibly_accepted);
        assert!(outcome.retry);
    }

    #[test]
    fn should_distinguish_broadcast_outcomes_without_matching_prose() {
        for (code, kind, grpc, accepted, retry) in [
            (
                "-32000",
                TenderdashErrorCode::TxAlreadyExists,
                Code::AlreadyExists,
                true,
                true,
            ),
            (
                "-32001",
                TenderdashErrorCode::TxTooLarge,
                Code::InvalidArgument,
                false,
                false,
            ),
            (
                "-32002",
                TenderdashErrorCode::MempoolIsFull,
                Code::ResourceExhausted,
                false,
                true,
            ),
            (
                "-32003",
                TenderdashErrorCode::Timeout,
                Code::DeadlineExceeded,
                true,
                true,
            ),
            (
                "-32004",
                TenderdashErrorCode::TooManyRequests,
                Code::ResourceExhausted,
                false,
                true,
            ),
            (
                "-32005",
                TenderdashErrorCode::BroadcastConfirmationNotReceived,
                Code::DeadlineExceeded,
                true,
                true,
            ),
            (
                "-32006",
                TenderdashErrorCode::TxAlreadyCommitted,
                Code::AlreadyExists,
                true,
                false,
            ),
            (
                "-32007",
                TenderdashErrorCode::TxMalformed,
                Code::InvalidArgument,
                false,
                false,
            ),
            (
                "-32008",
                TenderdashErrorCode::WitnessesForbidden,
                Code::FailedPrecondition,
                false,
                false,
            ),
            (
                "-32009",
                TenderdashErrorCode::WitnessNotHeld,
                Code::NotFound,
                false,
                false,
            ),
        ] {
            assert_eq!(kind.grpc_code(), grpc);
            let mut status = Status::new(grpc, "opaque");
            status
                .metadata_mut()
                .insert("code", MetadataValue::from_static(code));
            status
                .metadata_mut()
                .insert("dash-committed-height", 12345u64.into());
            let error = TransportError::Grpc(status);
            assert_eq!(error.tenderdash_code(), Some(kind));
            assert_eq!(
                error.committed_height(),
                (code == "-32006").then_some(12345)
            );
            let outcome = classify_error(&error);
            assert_eq!(outcome.possibly_accepted, accepted);
            assert_eq!(outcome.retry, retry);
        }
        assert_eq!(
            TransportError::Grpc(Status::failed_precondition("Witnesses forbidden"))
                .tenderdash_code(),
            None
        );
    }

    /// The CheckTx `info` of the report this classification exists for, without its final `=`.
    const UNPADDED_INFO: &str = "oWdtZXNzYWdleG9zdG9yYWdlOiBpZGVudGl0eTogY3JpdGljYWwgYmFsYW5jZSBvdmVyZmxvdyBlcnJvcjogdHJ5aW5nIHRvIHNldCBiYWxhbmNlIHRvIG92ZXIgbWF4IGNyZWRpdHMgYW1vdW50IChpNjQ6Ok1BWCk";
    const BALANCE_OVERFLOW: &str = "storage: identity: critical balance overflow error: trying to set balance to over max credits amount (i64::MAX)";

    fn cbor(value: &Value) -> Vec<u8> {
        let mut bytes = Vec::new();
        ciborium::into_writer(value, &mut bytes).unwrap();
        bytes
    }

    fn map(entries: &[(&str, Value)]) -> Vec<u8> {
        cbor(&Value::Map(
            entries
                .iter()
                .map(|(key, value)| (Value::from(*key), value.clone()))
                .collect(),
        ))
    }

    /// Drive's `info`: base64 of the CBOR map holding its error text.
    fn info(message: &str) -> String {
        STANDARD.encode(map(&[("message", Value::from(message))]))
    }

    /// DAPI's `drive-error-data-bin`.
    fn drive_data(code: i64, message: &str) -> Vec<u8> {
        map(&[
            ("code", Value::from(code)),
            ("message", Value::from(message)),
            ("consensus_error", Value::Null),
        ])
    }

    fn status(grpc: Code, header: Option<&str>, data: Option<&[u8]>) -> TransportError {
        let mut status = Status::new(grpc, "opaque");
        if let Some(header) = header {
            status
                .metadata_mut()
                .insert("code", header.parse().unwrap());
        }
        if let Some(data) = data {
            status
                .metadata_mut()
                .insert_bin("drive-error-data-bin", MetadataValue::from_bytes(data));
        }
        TransportError::Grpc(status)
    }

    /// The answer DAPI gives when Tenderdash returns CheckTx code 13 to a broadcast.
    fn failed_check_tx(message: &str) -> TransportError {
        status(Code::Internal, Some("13"), Some(&drive_data(13, message)))
    }

    #[test]
    fn should_leave_nothing_to_wait_for_after_a_check_tx_drive_failed_to_evaluate() {
        let outcome = classify_error(&failed_check_tx(&info(BALANCE_OVERFLOW)));
        assert!(!outcome.possibly_accepted);
        assert!(outcome.retry);
    }

    #[test]
    fn should_read_drives_text_with_and_without_base64_padding() {
        assert_eq!(UNPADDED_INFO.len(), 163);
        let padded = format!("{UNPADDED_INFO}=");
        assert_eq!(padded, info(BALANCE_OVERFLOW));
        for encoded in [UNPADDED_INFO, padded.as_str()] {
            assert_eq!(
                failed_check_tx(encoded)
                    .check_tx_internal_error()
                    .as_deref(),
                Some(BALANCE_OVERFLOW)
            );
        }

        // Only one envelope is opened.
        let nested = info("inner");
        assert_eq!(
            failed_check_tx(&info(&nested)).check_tx_internal_error(),
            Some(nested)
        );
    }

    #[test]
    fn should_keep_every_other_internal_status_possibly_accepted() {
        let envelope = info(BALANCE_OVERFLOW);
        let text = |message: &str| Value::from(message);
        let encoded_map = |entries: &[(&str, Value)]| STANDARD.encode(map(entries));
        let trailing = |mut bytes: Vec<u8>| {
            bytes.push(0);
            bytes
        };
        // The text DAPI reads out of a CheckTx `data` field after a cache hit.
        let decoded = "storage: identity: a unique key with that hash already exists: the key already exists in the non unique set [135, 202]";

        let mut cases = vec![
            (
                "JSON-RPC error",
                status(
                    Code::Internal,
                    Some("-32603"),
                    Some(&drive_data(-32603, &envelope)),
                ),
            ),
            (
                "another application code",
                status(Code::Internal, Some("1"), Some(&drive_data(1, &envelope))),
            ),
            (
                "malformed Tenderdash code",
                status(
                    Code::Internal,
                    Some("4294967295"),
                    Some(&drive_data(4294967295, &envelope)),
                ),
            ),
            (
                "processing rejection",
                TransportError::Grpc(Status::internal(PROCESSING_REJECTION)),
            ),
            (
                "no metadata",
                TransportError::Grpc(Status::internal("opaque")),
            ),
            (
                "no header",
                status(Code::Internal, None, Some(&drive_data(13, &envelope))),
            ),
            ("no data", status(Code::Internal, Some("13"), None)),
            (
                "header and map disagree",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&drive_data(-32603, &envelope)),
                ),
            ),
            (
                "map without a code",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&map(&[("message", text(&envelope))])),
                ),
            ),
            (
                "map that is not CBOR",
                status(Code::Internal, Some("13"), Some(&[0xff, 0x00])),
            ),
            (
                "data that is not a map",
                status(Code::Internal, Some("13"), Some(&cbor(&text(&envelope)))),
            ),
            (
                "data with bytes after the map",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&trailing(drive_data(13, &envelope))),
                ),
            ),
            (
                "data with a second code",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&map(&[
                        ("code", Value::from(13)),
                        ("message", text(&envelope)),
                        ("code", Value::from(-32603)),
                    ])),
                ),
            ),
            (
                "data with a second message",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&map(&[
                        ("code", Value::from(13)),
                        ("message", text(&envelope)),
                        ("message", text("another")),
                    ])),
                ),
            ),
            (
                "data over the size limit",
                status(
                    Code::Internal,
                    Some("13"),
                    Some(&map(&[
                        ("code", Value::from(13)),
                        ("message", text(&envelope)),
                        ("padding", Value::Bytes(vec![0; MAX_ENVELOPE_SIZE])),
                    ])),
                ),
            ),
            ("empty text", failed_check_tx("")),
            (
                "plain text",
                failed_check_tx("storage: identity: balance overflow"),
            ),
            ("decoded text", failed_check_tx(decoded)),
        ];
        for (name, info) in [
            ("envelope that is not base64", "not base64!".to_string()),
            ("envelope that is not CBOR", STANDARD.encode([0xff, 0x00])),
            (
                "envelope that is not a map",
                STANDARD.encode(cbor(&text("error"))),
            ),
            (
                "envelope without a message",
                encoded_map(&[("code", Value::from(13))]),
            ),
            ("envelope with an empty message", info("")),
            (
                "envelope whose message is not text",
                encoded_map(&[("message", Value::from(13))]),
            ),
            (
                "envelope with bytes after the map",
                STANDARD.encode(trailing(map(&[("message", text("error"))]))),
            ),
            (
                "envelope with a second message",
                encoded_map(&[("message", text("error")), ("message", text("another"))]),
            ),
            (
                "envelope with a second code",
                encoded_map(&[
                    ("code", Value::from(13)),
                    ("message", text("error")),
                    ("code", Value::from(-32603)),
                ]),
            ),
            (
                "envelope over the size limit",
                info_of_length_over_the_limit(),
            ),
        ] {
            cases.push((name, failed_check_tx(&info)));
        }
        cases.push((
            "another gRPC code",
            status(
                Code::Unavailable,
                Some("13"),
                Some(&drive_data(13, &envelope)),
            ),
        ));

        for (name, error) in cases {
            assert_eq!(error.check_tx_internal_error(), None, "{name}");
            assert!(classify_error(&error).possibly_accepted, "{name}");
        }
    }

    fn info_of_length_over_the_limit() -> String {
        info(&"e".repeat(MAX_ENVELOPE_SIZE))
    }

    #[test]
    fn should_keep_a_status_with_a_repeated_header_possibly_accepted() {
        let data = drive_data(13, &info(BALANCE_OVERFLOW));
        let other_data = drive_data(-32603, &info("another error"));
        let repeated = |codes: &[&str], datas: &[&Vec<u8>]| {
            let mut status = Status::internal("opaque");
            for code in codes {
                status.metadata_mut().append("code", code.parse().unwrap());
            }
            for data in datas {
                status
                    .metadata_mut()
                    .append_bin("drive-error-data-bin", MetadataValue::from_bytes(data));
            }
            TransportError::Grpc(status)
        };

        // One value of each is the answer that is read, so only the repetition makes the
        // cases below ambiguous.
        assert!(repeated(&["13"], &[&data])
            .check_tx_internal_error()
            .is_some());

        let cases = [
            ("conflicting code after", vec!["13", "-32603"], vec![&data]),
            ("conflicting code before", vec!["-32603", "13"], vec![&data]),
            ("the same code twice", vec!["13", "13"], vec![&data]),
            (
                "conflicting data after",
                vec!["13"],
                vec![&data, &other_data],
            ),
            (
                "conflicting data before",
                vec!["13"],
                vec![&other_data, &data],
            ),
            ("the same data twice", vec!["13"], vec![&data, &data]),
        ];
        for (name, codes, datas) in cases {
            let error = repeated(&codes, &datas);
            assert_eq!(error.check_tx_internal_error(), None, "{name}");
            assert!(classify_error(&error).possibly_accepted, "{name}");
        }
    }
}
