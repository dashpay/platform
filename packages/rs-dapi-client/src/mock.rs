//! Mock implementation of rs-dapi-client for testing
//!
//! rs-dapi-client provides `mocks` feature that makes it possible to mock the transport layer.
//! Core concept of the mocks is a [MockDapiClient] that mimics [DapiClient](crate::DapiClient) behavior and allows
//! to define expectations for requests and responses using [`MockDapiClient::expect`] function.
//!
//! In order to use the mocking feature, you need to:
//!
//! 1. Define your requests and responses.
//! 2. Create a [MockDapiClient] and use it instead of [DapiClient](crate::DapiClient) in your tests.
//!
//! See `tests/mock_dapi_client.rs` for an example.

#[cfg(feature = "dump")]
use crate::DumpData;
use crate::{
    transport::TransportRequest, DapiClientError, DapiRequestExecutor, ExecutionError,
    ExecutionResponse, ExecutionResult, RequestSettings,
};
// Re-exported so `rs_dapi_client::mock::MockError` keeps working.
pub use crate::MockError;
use dapi_grpc::mock::Mockable;
use dapi_grpc::tonic::async_trait;
use hex::ToHex;
use sha2::Digest;
use std::{
    any::type_name,
    collections::HashMap,
    fmt::{Debug, Display},
    sync::Mutex,
};

const EXECUTION_ERROR_PREFIX: &[u8] = b"execution-error-v1\0";

/// Mock DAPI client.
///
/// This is a mock implmeneation of [DapiRequestExecutor] that can be used for testing.
///
/// See `tests/mock_dapi_client.rs` for an example.
#[derive(Default, Debug)]
pub struct MockDapiClient {
    expectations: Expectations,
    request_counts: Mutex<HashMap<Key, usize>>,
    last_settings: Mutex<HashMap<Key, RequestSettings>>,
}
/// Result of executing a mock request
pub type MockResult<T> = ExecutionResult<<T as TransportRequest>::Response, DapiClientError>;

impl MockDapiClient {
    /// Create a new mock client
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of transport executions of this exact request, including failures.
    pub fn request_count<R: Mockable>(&self, request: &R) -> usize {
        self.request_counts
            .lock()
            .expect("request counter lock")
            .get(&Key::new(request))
            .copied()
            .unwrap_or_default()
    }

    /// Settings passed to the last execution of this exact request.
    pub fn last_request_settings<R: Mockable>(&self, request: &R) -> Option<RequestSettings> {
        self.last_settings
            .lock()
            .expect("request settings lock")
            .get(&Key::new(request))
            .copied()
    }

    /// Add a new expectation for a request
    pub fn expect<R>(&mut self, request: &R, result: &MockResult<R>) -> Result<&mut Self, MockError>
    where
        R: TransportRequest + Mockable,
        R::Response: Mockable,
    {
        // Classify hand-built expectations while typed sources and metadata still exist.
        let key = if let Err(error) = result {
            let mut error = error.clone();
            if let DapiClientError::Transport(transport) = &error.inner {
                error.possibly_accepted |= request.classify_error(transport).possibly_accepted;
            }
            self.expectations
                .add::<_, MockResult<R>>(request, &Err(error))?
        } else {
            self.expectations.add(request, result)?
        };

        tracing::trace!(
            %key,
            request_type = std::any::type_name::<R>(),
            response_type = std::any::type_name::<R::Response>(),
            "mock added expectation"
        );

        Ok(self)
    }

    /// Remove an existing expectation for a request.
    ///
    /// Returns `true` if the expectation was present.
    pub fn remove<R>(&mut self, request: &R) -> bool
    where
        R: TransportRequest + Mockable,
        R::Response: Mockable,
    {
        let key = Key::new(request);
        let removed = self.expectations.remove(&key);

        if removed {
            tracing::trace!(
                %key,
                request_type = std::any::type_name::<R>(),
                "mock removed expectation"
            );
        }

        removed
    }

    /// Load expectation from file.
    ///
    /// The file must contain JSON structure.
    /// See [DumpData](crate::DumpData) and [DapiClient::dump_dir()](crate::DapiClient::dump_dir()) more for details.
    ///
    /// # Panics
    ///
    /// Panics if the file can't be read or the data can't be parsed.
    #[cfg(feature = "dump")]
    pub fn load<T, P: AsRef<std::path::Path>>(
        &mut self,
        file: P,
    ) -> Result<(T, MockResult<T>), std::io::Error>
    where
        T: TransportRequest + Mockable,
        T::Response: Mockable,
    {
        let buf = std::fs::read(file)?;
        let data = DumpData::<T>::mock_deserialize(&buf).ok_or({
            std::io::Error::new(std::io::ErrorKind::InvalidData, "unable to parse json")
        })?;

        let (request, response) = data.deserialize();
        // Versioned recordings already carry the production classification. Reclassifying
        // after decoding would lose connector sources and consensus-error metadata.
        let classified = matches!(
            serde_json::from_slice::<Result<Vec<u8>, Vec<u8>>>(&data.serialized_response),
            Ok(Err(bytes)) if bytes.starts_with(EXECUTION_ERROR_PREFIX)
        );
        let added = if classified {
            self.expectations.add(&request, &response).map(|_| ())
        } else {
            self.expect(&request, &response).map(|_| ())
        };
        added.map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("unable to add expectation: {}", e),
            )
        })?;
        Ok((request, response))
    }
}

#[async_trait]
impl DapiRequestExecutor for MockDapiClient {
    async fn execute<R: TransportRequest>(
        &self,
        request: R,
        settings: RequestSettings,
    ) -> MockResult<R>
    where
        R: Mockable,
        R::Response: Mockable,
    {
        let (key, response) = self.expectations.get::<R, MockResult<R>>(&request);
        self.last_settings
            .lock()
            .expect("request settings lock")
            .insert(key.clone(), settings);
        *self
            .request_counts
            .lock()
            .expect("request counter lock")
            .entry(key.clone())
            .or_default() += 1;

        tracing::trace!(
            %key,
            request_type = std::any::type_name::<R>(),
            response_type = std::any::type_name::<R::Response>(),
            response = ?response,
            "mock execute"
        );

        if let Some(response) = response {
            response
        } else {
            let error = MockError::MockExpectationNotFound(format!(
                "unexpected mock request with key {}, use MockDapiClient::expect(): {:?}",
                key, request
            ));

            Err(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Mock(error),
                retries: 0,
                address: None,
            })
        }
    }
}

#[derive(Eq, Hash, PartialEq, PartialOrd, Ord, Clone, Debug)]
/// Unique identifier of some serializable object (e.g. request) that can be used as a key in a hashmap.
pub struct Key([u8; 32]);

impl Key {
    /// Create a new expectation key from a serializable object (e.g. request).
    ///
    /// # Panics
    ///
    /// Panics if the object can't be serialized.
    pub fn new<S: Mockable>(request: &S) -> Self {
        Self::try_new(request).expect("unable to create a key")
    }

    /// Generate unique identifier of some serializable object (e.g. request).
    pub fn try_new<S: Mockable>(request: &S) -> Result<Self, std::io::Error> {
        // we append type name to the encoded value to make sure that different types
        // will have different keys
        let typ = type_name::<S>().replace('&', ""); //remove & from type name

        let mut encoded = S::mock_serialize(request).ok_or(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("mocking not supported for object of type {}", typ),
        ))?;
        encoded.append(&mut typ.as_bytes().to_vec());

        let mut e = sha2::Sha256::new();
        e.update(encoded);
        let key = e.finalize().into();

        Ok(Self(key))
    }
}

impl ToHex for Key {
    fn encode_hex<T: std::iter::FromIterator<char>>(&self) -> T {
        self.0.encode_hex()
    }

    fn encode_hex_upper<T: std::iter::FromIterator<char>>(&self) -> T {
        self.0.encode_hex_upper()
    }
}
impl Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.encode_hex::<String>(), f)
    }
}

#[derive(Debug)]
/// Wrapper that encapsulated serialized form of expected response for a request
struct ExpectedResult(Vec<u8>);

impl ExpectedResult {
    fn serialize<I: Mockable>(request: &I) -> Self {
        // We use json because bincode sometimes fail to deserialize
        Self(request.mock_serialize().expect("encode value"))
    }

    fn deserialize<O: Mockable>(&self) -> O {
        // We use json because bincode sometimes fail to deserialize
        O::mock_deserialize(&self.0).expect("deserialize value")
    }
}

#[derive(Default, Debug)]
/// Requests expected by a mock and their responses.
struct Expectations {
    expectations: HashMap<Key, ExpectedResult>,
}

impl Expectations {
    /// Add expected request and provide given response.
    ///
    /// If the expectation already exists, error is returned.
    pub fn add<I: Mockable + Debug, O: Mockable>(
        &mut self,
        request: &I,
        result: &O,
    ) -> Result<Key, MockError> {
        let key = Key::new(request);
        let value = ExpectedResult::serialize(result);

        if self.expectations.contains_key(&key) {
            return Err(MockError::MockExpectationConflict(format!(
                "expectation with key {} already defined for {} request",
                key,
                std::any::type_name::<I>(),
            )));
        }

        self.expectations.insert(key.clone(), value);

        Ok(key)
    }

    /// Get the response for a given request.
    ///
    /// Returns `None` if the request has not been expected.
    pub fn get<I: Mockable, O: Mockable>(&self, request: &I) -> (Key, Option<O>) {
        let key = Key::new(request);

        let response = self.expectations.get(&key).and_then(|v| v.deserialize());

        (key, response)
    }

    /// Remove expectation associated with the given key.
    pub fn remove(&mut self, key: &Key) -> bool {
        self.expectations.remove(key).is_some()
    }
}

impl<R: Mockable> Mockable for ExecutionResponse<R> {
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        R::mock_serialize(&self.inner)
    }

    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        // TODO: We need serialize retries and address too
        R::mock_deserialize(data).map(|inner| ExecutionResponse {
            inner,
            retries: 0,
            address: "http://127.0.0.1:9000"
                .parse()
                .expect("failed to parse address"),
        })
    }
}

impl<E: Mockable> Mockable for ExecutionError<E> {
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        let mut data = EXECUTION_ERROR_PREFIX.to_vec();
        data.push(u8::from(self.possibly_accepted));
        data.extend(E::mock_serialize(&self.inner)?);
        Some(data)
    }

    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        // Old recordings contain only the inner error. Request classification handles those.
        let (possibly_accepted, data) =
            if let Some(data) = data.strip_prefix(EXECUTION_ERROR_PREFIX) {
                let (flag, data) = data.split_first()?;
                (*flag != 0, data)
            } else {
                (false, data)
            };
        E::mock_deserialize(data).map(|inner| ExecutionError {
            possibly_accepted,
            inner,
            retries: 0,
            address: None,
        })
    }
}

/// Create full wrapping object from inner type, using defaults for
/// fields that cannot be derived from the inner type.
pub trait FromInner<R>
where
    Self: Default,
{
    /// Create full wrapping object from inner type, using defaults for
    /// fields that cannot be derived from the inner type.
    ///
    /// Note this is imprecise conversion and should be avoided outside of tests.
    fn from_inner(inner: R) -> Self;
}

impl<R> FromInner<R> for ExecutionResponse<R>
where
    Self: Default,
{
    fn from_inner(inner: R) -> Self {
        Self {
            inner,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod submission_history_tests {
    use super::*;

    use crate::transport::TransportError;
    use dapi_grpc::platform::v0::{BroadcastStateTransitionRequest, GetIdentityRequest};
    use dapi_grpc::tonic::metadata::MetadataValue;
    use dapi_grpc::tonic::{ConnectError, Status};
    use std::io;

    #[tokio::test]
    async fn should_classify_expectations_before_losing_transport_evidence() {
        let connector = Status::from_error(Box::new(ConnectError(Box::new(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "connection refused",
        )))));
        let mut refusal = Status::unavailable("application refusal");
        refusal.metadata_mut().insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(&[1]),
        );
        for (status, prior, expected) in [
            (connector, false, false),
            (refusal.clone(), false, false),
            (refusal, true, true),
            (Status::unavailable("acknowledgement lost"), false, true),
        ] {
            let mut client = MockDapiClient::new();
            let request = BroadcastStateTransitionRequest::default();
            client
                .expect(
                    &request,
                    &Err(ExecutionError {
                        inner: DapiClientError::Transport(TransportError::Grpc(status)),
                        possibly_accepted: prior,
                        address: None,
                        retries: 0,
                    }),
                )
                .unwrap();
            let result = client.execute(request, RequestSettings::default()).await;
            assert_eq!(result.unwrap_err().possibly_accepted, expected);
        }
        let mut client = MockDapiClient::new();
        let request = GetIdentityRequest::default();
        client
            .expect(
                &request,
                &Err(ExecutionError {
                    inner: DapiClientError::Transport(TransportError::Grpc(Status::unavailable(
                        "read failed",
                    ))),
                    possibly_accepted: false,
                    address: None,
                    retries: 0,
                }),
            )
            .unwrap();
        assert!(
            !client
                .execute(request, RequestSettings::default())
                .await
                .unwrap_err()
                .possibly_accepted
        );
    }

    #[cfg(feature = "dump")]
    #[tokio::test]
    async fn should_preserve_classified_recordings_and_classify_legacy_replay() {
        for (legacy, recorded_flag, expected) in [
            (false, false, false),
            (false, true, true),
            (true, false, true),
        ] {
            let request = BroadcastStateTransitionRequest::default();
            let error = ExecutionError {
                inner: DapiClientError::Transport(TransportError::Grpc(Status::from_error(
                    Box::new(ConnectError(Box::new(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "recorded connector failure",
                    )))),
                ))),
                possibly_accepted: recorded_flag,
                address: None,
                retries: 0,
            };
            let mut dump = DumpData::new(&request, &Err(error.clone()));
            if legacy {
                let raw: Result<Vec<u8>, Vec<u8>> = Err(error.inner.mock_serialize().unwrap());
                dump.serialized_response = serde_json::to_vec(&raw).unwrap();
            }
            let path = std::env::temp_dir().join(format!(
                "dapi-replay-{}-{legacy}-{recorded_flag}.json",
                std::process::id()
            ));
            std::fs::write(&path, dump.mock_serialize().unwrap()).unwrap();
            let mut client = MockDapiClient::new();
            let loaded = client.load::<BroadcastStateTransitionRequest, _>(&path);
            std::fs::remove_file(&path).unwrap();
            let (_, recorded) = loaded.unwrap();
            assert_eq!(recorded.unwrap_err().possibly_accepted, recorded_flag);
            assert_eq!(
                client
                    .execute(request, RequestSettings::default())
                    .await
                    .unwrap_err()
                    .possibly_accepted,
                expected
            );
        }
    }

    #[test]
    fn should_preserve_uncertainty_in_recordings_and_read_legacy_errors() {
        for possibly_accepted in [false, true] {
            let error = ExecutionError {
                possibly_accepted,
                inner: DapiClientError::NoAvailableAddresses,
                retries: 0,
                address: None,
            };
            let bytes = error.mock_serialize().expect("serialize recording");
            let restored = ExecutionError::<DapiClientError>::mock_deserialize(&bytes)
                .expect("read recording");
            assert_eq!(restored.is_possibly_accepted(), possibly_accepted);
            assert!(matches!(
                restored.inner,
                DapiClientError::NoAvailableAddresses
            ));
        }
        let legacy = DapiClientError::NoAvailableAddresses
            .mock_serialize()
            .expect("serialize legacy recording");
        let restored = ExecutionError::<DapiClientError>::mock_deserialize(&legacy)
            .expect("read legacy recording");
        assert!(!restored.is_possibly_accepted());
        assert!(matches!(
            restored.inner,
            DapiClientError::NoAvailableAddresses
        ));
    }
}
