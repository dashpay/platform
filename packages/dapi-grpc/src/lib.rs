pub use prost::Message;

/// The most bytes a DAPI response takes, as DAPI encodes it (32 MiB). DAPI holds its responses
/// and its reads of Drive to it, and a client that may receive a response this large sets its
/// receive limit from it, so the two cannot drift apart.
pub const MAX_DAPI_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Start of the message of the `INVALID_ARGUMENT` a node answers with when a request that is
/// answered with every key of an identity names one that holds more keys than one answer does.
///
/// A client recognizes the refusal by it and reads the identity page by page. Nodes and clients
/// are released apart, so it is part of the interface: the text after it may change, this may
/// not.
pub const WHOLE_IDENTITY_TOO_LARGE: &str = "whole identity too large for one answer: ";

#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
mod request_codec;

#[cfg(feature = "core")]
pub mod core {
    #![allow(non_camel_case_types)]
    pub mod v0 {
        // Note: only one of the features can be analyzed at a time
        #[cfg(all(feature = "server", not(target_arch = "wasm32")))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/core/server/org.dash.platform.dapi.v0.rs"
        ));

        #[cfg(all(
            feature = "client",
            not(feature = "server"),
            not(target_arch = "wasm32")
        ))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/core/client/org.dash.platform.dapi.v0.rs"
        ));

        #[cfg(target_arch = "wasm32")]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/core/wasm/org.dash.platform.dapi.v0.rs"
        ));

        /// Serialized `FileDescriptorSet` for the Core proto — lets consumers
        /// enumerate the served rpcs (e.g. to assert metrics allowlists).
        #[cfg(all(feature = "server", not(target_arch = "wasm32")))]
        pub const FILE_DESCRIPTOR_SET: &[u8] = include_bytes!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/core/server/descriptor.bin"
        ));

        /// Serialized `FileDescriptorSet` for the Core proto — lets consumers
        /// enumerate the served rpcs (e.g. to assert metrics allowlists).
        #[cfg(all(
            feature = "client",
            not(feature = "server"),
            not(target_arch = "wasm32")
        ))]
        pub const FILE_DESCRIPTOR_SET: &[u8] = include_bytes!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/core/client/descriptor.bin"
        ));
    }
}

#[cfg(feature = "platform")]
pub mod platform {
    #![allow(non_camel_case_types)]
    mod tenderdash_error;
    pub use tenderdash_error::{TenderdashErrorCode, COMMITTED_HEIGHT_HEADER};
    pub mod v0 {
        #[cfg(all(feature = "server", not(target_arch = "wasm32")))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/platform/server/org.dash.platform.dapi.v0.rs"
        ));

        #[cfg(all(
            feature = "client",
            not(feature = "server"),
            not(target_arch = "wasm32")
        ))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/platform/client/org.dash.platform.dapi.v0.rs"
        ));

        #[cfg(target_arch = "wasm32")]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/platform/wasm/org.dash.platform.dapi.v0.rs"
        ));

        /// Serialized `FileDescriptorSet` for the Platform proto — lets
        /// consumers enumerate the served rpcs (e.g. to assert metrics
        /// allowlists).
        #[cfg(all(feature = "server", not(target_arch = "wasm32")))]
        pub const FILE_DESCRIPTOR_SET: &[u8] = include_bytes!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/platform/server/descriptor.bin"
        ));

        /// Serialized `FileDescriptorSet` for the Platform proto — lets
        /// consumers enumerate the served rpcs (e.g. to assert metrics
        /// allowlists).
        #[cfg(all(
            feature = "client",
            not(feature = "server"),
            not(target_arch = "wasm32")
        ))]
        pub const FILE_DESCRIPTOR_SET: &[u8] = include_bytes!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/platform/client/descriptor.bin"
        ));
    }

    #[cfg(feature = "tenderdash-proto")]
    pub use tenderdash_proto as proto;

    #[cfg(any(feature = "server", feature = "client", target_arch = "wasm32"))]
    mod versioning;
    #[cfg(any(feature = "server", feature = "client", target_arch = "wasm32"))]
    pub use versioning::{
        MerkProofVersionedGrpcResponse, VersionedGrpcMessage, VersionedGrpcResponse,
    };
}

#[cfg(all(feature = "drive", feature = "platform"))]
pub(crate) mod dapi {
    pub(crate) use crate::platform::*;
}

#[cfg(feature = "drive")]
pub mod drive {
    pub mod v0 {
        #[cfg(all(feature = "server", not(target_arch = "wasm32")))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/drive/server/org.dash.platform.drive.v0.rs"
        ));

        #[cfg(all(
            feature = "client",
            not(feature = "server"),
            not(target_arch = "wasm32")
        ))]
        include!(concat!(
            env!("DAPI_GRPC_OUT_DIR"),
            "/drive/client/org.dash.platform.drive.v0.rs"
        ));
    }

    #[cfg(feature = "tenderdash-proto")]
    pub use tenderdash_proto as proto;
}

#[cfg(feature = "serde")]
// Serde deserialization logic
pub mod deserialization;

// We need mock module even if the feature is disabled
pub mod mock;

// Re-export tonic to ensure everyone uses the same version
pub use tonic;
// Ensure the prost codec crate is linked and available to generated code
pub use tonic_prost;
