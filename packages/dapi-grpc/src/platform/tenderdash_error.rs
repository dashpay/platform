use tonic::Code;

/// Decimal commit height hint on a TxAlreadyCommitted response.
pub const COMMITTED_HEIGHT_HEADER: &str = "dash-committed-height";

/// Tenderdash application errors carried in the signed gRPC metadata field
/// `code`. The message and data are in the `drive-error-data-bin` CBOR map, for diagnosis only:
/// when the headers would be too long for clients, the message is shortened and the data left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum TenderdashErrorCode {
    TxAlreadyExists = -32000,
    TxTooLarge = -32001,
    MempoolIsFull = -32002,
    Timeout = -32003,
    TooManyRequests = -32004,
    BroadcastConfirmationNotReceived = -32005,
    TxAlreadyCommitted = -32006,
    TxMalformed = -32007,
    WitnessesForbidden = -32008,
    WitnessNotHeld = -32009,
}

impl TenderdashErrorCode {
    /// gRPC status paired with this application code.
    pub fn grpc_code(self) -> Code {
        match self {
            Self::TxAlreadyExists | Self::TxAlreadyCommitted => Code::AlreadyExists,
            Self::TxTooLarge | Self::TxMalformed => Code::InvalidArgument,
            Self::MempoolIsFull | Self::TooManyRequests => Code::ResourceExhausted,
            Self::Timeout | Self::BroadcastConfirmationNotReceived => Code::DeadlineExceeded,
            Self::WitnessesForbidden => Code::FailedPrecondition,
            Self::WitnessNotHeld => Code::NotFound,
        }
    }
}
