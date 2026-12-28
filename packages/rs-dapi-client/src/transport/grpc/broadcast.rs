//! Classification belongs to the broadcast transport, never to generic reads.
use crate::transport::{RequestErrorClassification, TransportError};
use crate::{CanRetry, TenderdashErrorCode};
use dapi_grpc::platform::COMMITTED_HEIGHT_HEADER;
use dapi_grpc::tonic::{Code, ConnectError};
use std::error::Error;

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
}
