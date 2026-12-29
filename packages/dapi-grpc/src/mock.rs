//! Mocking support for messages.
//!
//! Contains [Mockable] trait that should be implemented by any object that can be used in the DAPI.
//!
//! Note that this trait is defined even if mocks are not supported, but it should always return `None` on serialization.

#[cfg(feature = "mocks")]
pub mod serde_mockable;

#[cfg(feature = "mocks")]
use tonic::metadata::MetadataValue;
use tonic::Streaming;

/// Mocking support for messages.
///
/// This trait should be implemented by any object that can be used in the DAPI.
///
/// We use serde_json to serialize/deserialize messages.
//  TODO: Move to a different crate where it can be easily shared by dapi-grpc, dash-platform-sdk, and rs-dapi-client.
pub trait Mockable
where
    Self: std::marker::Sized,
{
    /// Serialize the message to bytes for mocking purposes.
    ///
    /// Returns None if the message is not serializable or mocking is disabled.
    ///
    /// # Panics
    ///
    /// Panics on any error.
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        None
    }
    /// Deserialize the message serialized with [mock_serialize()].
    ///
    /// Returns None if the message is not serializable or mocking is disabled.
    ///
    /// # Panics
    ///
    /// Panics on any error.
    fn mock_deserialize(_data: &[u8]) -> Option<Self> {
        None
    }
}
#[cfg(feature = "mocks")]
#[derive(serde::Serialize, serde::Deserialize)]
enum SerializableResult {
    Ok(Vec<u8>),
    Err(Vec<u8>),
}
impl<T, E> Mockable for Result<T, E>
where
    T: Mockable,
    E: Mockable,
{
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        let serializable = match self {
            Ok(value) => SerializableResult::Ok(value.mock_serialize()?),
            Err(error) => SerializableResult::Err(error.mock_serialize()?),
        };
        serde_json::to_vec(&serializable).ok()
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        if data.is_empty() {
            return None;
        }
        let deser: SerializableResult =
            serde_json::from_slice(data).expect("unable to deserialize mock data");
        Some(match deser {
            SerializableResult::Ok(data) => Ok(T::mock_deserialize(&data)?),
            SerializableResult::Err(data) => Err(E::mock_deserialize(&data)?),
        })
    }
}

impl<T: Mockable> Mockable for Option<T> {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        self.as_ref().and_then(|value| value.mock_serialize())
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        T::mock_deserialize(data).map(Some)
    }
}

impl Mockable for Vec<u8> {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self).ok()
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        serde_json::from_slice(data).ok()
    }
}
#[cfg(feature = "mocks")]
#[derive(serde::Serialize, serde::Deserialize)]
struct MockableStatus {
    code: i32,
    message: Vec<u8>,
    // Record only the application headers needed to replay broadcast refusals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    application_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item_index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed_height: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consensus_error: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drive_error_data: Option<Vec<u8>>,
}
impl Mockable for crate::tonic::Status {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        let header = |key: &'static str| self.metadata().get(key)?.to_str().ok().map(str::to_owned);
        let binary = |key: &'static str| {
            let value = self.metadata().get_bin(key)?.to_bytes().ok()?;
            Some(value.to_vec())
        };
        let mockable = MockableStatus {
            application_code: header("code"),
            item_index: header("dash-batch-item-index"),
            committed_height: header("dash-committed-height"),
            consensus_error: binary("dash-serialized-consensus-error-bin"),
            drive_error_data: binary("drive-error-data-bin"),
            code: self.code().into(),
            message: self.message().as_bytes().to_vec(),
        };

        Some(serde_json::to_vec(&mockable).expect("unable to serialize tonic::Status"))
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        let recorded: MockableStatus = serde_json::from_slice(data).ok()?;
        let mut status = Self::new(
            recorded.code.into(),
            String::from_utf8(recorded.message).ok()?,
        );
        for (name, value) in [
            ("code", recorded.application_code),
            ("dash-batch-item-index", recorded.item_index),
            ("dash-committed-height", recorded.committed_height),
        ] {
            if let Some(value) = value {
                status.metadata_mut().insert(name, value.parse().ok()?);
            }
        }
        for (name, bytes) in [
            (
                "dash-serialized-consensus-error-bin",
                recorded.consensus_error,
            ),
            ("drive-error-data-bin", recorded.drive_error_data),
        ] {
            if let Some(bytes) = bytes {
                status
                    .metadata_mut()
                    .insert_bin(name, MetadataValue::from_bytes(&bytes));
            }
        }
        Some(status)
    }
}

/// Mocking of gRPC streaming responses is not supported.
///
/// This will return `None` on serialization,
/// effectively disabling mocking of streaming responses.
impl<T: Mockable> Mockable for Streaming<T> {}
