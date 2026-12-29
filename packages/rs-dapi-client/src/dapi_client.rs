//! [DapiClient] definition.

use dapi_grpc::mock::Mockable;
use dapi_grpc::tonic::async_trait;
#[cfg(not(target_arch = "wasm32"))]
use dapi_grpc::tonic::transport::Certificate;
use dapi_grpc::tonic::Status;
use std::collections::HashSet;
use std::fmt::{Debug, Display};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::time::Duration;
use tracing::Instrument;

use crate::address_list::AddressListError;
use crate::connection_pool::{ConnectionPool, DEFAULT_POOL_CAPACITY};
use crate::request_settings::AppliedRequestSettings;
use crate::transport::{self, RequestErrorClassification, TransportError};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::{AttemptDeadlineExceeded, Socks5Proxy};
use crate::{
    transport::{TransportClient, TransportRequest},
    Address, AddressList, CanRetry, DapiRequestExecutor, ExecutionError, ExecutionResponse,
    ExecutionResult, RequestSettings,
};

/// Intended minimum for the Envoy-advertised `RateLimit-Reset` ban duration.
/// Note: the `> 0` filter applied before the clamp already rejects 0 → `None`,
/// so this constant never actively clamps the lower bound — it documents intent
/// (the smallest meaningful reset is 1 s) and acts as the `.clamp(MIN, MAX)`
/// lower argument for clarity.
pub(crate) const MIN_RATE_LIMIT_BAN_SECS: u64 = 1;
/// Ceiling for the Envoy-advertised `RateLimit-Reset` ban duration.
/// Prevents a misconfigured or hostile header from parking a healthy node for
/// an unreasonably long time.
pub(crate) const MAX_RATE_LIMIT_BAN_SECS: u64 = 600;

/// The INVALID_ARGUMENT message a request that lacks its version is refused with, without a
/// node; rs-dapi refuses the requests it serves itself with the same words.
const MISSING_REQUEST_VERSION: &str = "missing request version";

/// General DAPI request error type.
#[derive(Debug, thiserror::Error, Clone)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub enum DapiClientError {
    /// The error happened on transport layer
    #[error("transport error: {0}")]
    Transport(
        #[cfg_attr(feature = "mocks", serde(with = "dapi_grpc::mock::serde_mockable"))]
        TransportError,
    ),
    /// There are no valid DAPI addresses to use.
    #[error("no available addresses to use")]
    NoAvailableAddresses,
    /// All available addresses have been exhausted (banned due to errors).
    /// Contains the last meaningful error that caused addresses to be banned.
    #[error("no available addresses to retry, last error: {0}")]
    NoAvailableAddressesToRetry(
        #[cfg_attr(feature = "mocks", serde(with = "dapi_grpc::mock::serde_mockable"))]
        Box<TransportError>,
    ),
    /// [AddressListError] errors
    #[error("address list error: {0}")]
    AddressList(AddressListError),

    #[cfg(feature = "mocks")]
    #[error("mock error: {0}")]
    /// Error happened in mock client
    Mock(#[from] crate::mock::MockError),
}

impl CanRetry for DapiClientError {
    fn can_retry(&self) -> bool {
        use DapiClientError::*;
        match self {
            NoAvailableAddresses => false,
            NoAvailableAddressesToRetry(_) => false,
            Transport(transport_error) => transport_error.can_retry(),
            AddressList(_) => false,
            #[cfg(feature = "mocks")]
            Mock(_) => false,
        }
    }

    fn is_no_available_addresses(&self) -> bool {
        matches!(
            self,
            DapiClientError::NoAvailableAddresses | DapiClientError::NoAvailableAddressesToRetry(_)
        )
    }

    fn rate_limit_ban_duration(&self) -> Option<Duration> {
        match self {
            DapiClientError::Transport(te) => te.rate_limit_ban_duration(),
            _ => None,
        }
    }

    fn is_node_busy(&self) -> bool {
        match self {
            DapiClientError::Transport(te) => te.is_node_busy(),
            _ => false,
        }
    }

    fn is_unanswered(&self) -> bool {
        match self {
            DapiClientError::Transport(error) => error.is_unanswered(),
            DapiClientError::NoAvailableAddressesToRetry(last_error) => last_error.is_unanswered(),
            DapiClientError::NoAvailableAddresses | DapiClientError::AddressList(_) => false,
            #[cfg(feature = "mocks")]
            DapiClientError::Mock(_) => false,
        }
    }
}

/// Serialization of [DapiClientError].
///
/// We need to do manual serialization because of the generic type parameter which doesn't support serde derive.
impl Mockable for DapiClientError {
    #[cfg(feature = "mocks")]
    fn mock_serialize(&self) -> Option<Vec<u8>> {
        Some(serde_json::to_vec(self).expect("serialize DAPI client error"))
    }

    #[cfg(feature = "mocks")]
    fn mock_deserialize(data: &[u8]) -> Option<Self> {
        Some(serde_json::from_slice(data).expect("deserialize DAPI client error"))
    }
}

/// Access point to DAPI.
#[derive(Debug, Clone)]
pub struct DapiClient {
    address_list: AddressList,
    settings: RequestSettings,
    pool: ConnectionPool,
    #[cfg(not(target_arch = "wasm32"))]
    /// Certificate Authority certificate to use for verifying the server's certificate.
    pub ca_certificate: Option<Certificate>,
    #[cfg(not(target_arch = "wasm32"))]
    /// SOCKS5 proxy every connection is tunnelled through.
    pub proxy: Option<Socks5Proxy>,
    #[cfg(feature = "dump")]
    pub(crate) dump_dir: Option<std::path::PathBuf>,
}

impl DapiClient {
    /// Initialize new [DapiClient] and optionally override default settings.
    ///
    /// `address_list` may be empty; addresses added later to the shared list
    /// (or a clone of it) are used by this client.
    pub fn new(address_list: AddressList, settings: RequestSettings) -> Self {
        // multiply by 3 as we need to store core and platform addresses, and we want some spare capacity just in case;
        // never go below the default, as the list can be empty and addresses can be added later
        let pool_capacity = (3 * address_list.len()).max(DEFAULT_POOL_CAPACITY);

        Self {
            address_list,
            settings,
            pool: ConnectionPool::new(pool_capacity),
            #[cfg(feature = "dump")]
            dump_dir: None,
            #[cfg(not(target_arch = "wasm32"))]
            ca_certificate: None,
            #[cfg(not(target_arch = "wasm32"))]
            proxy: None,
        }
    }

    /// Set CA certificate to use when verifying the server's certificate.
    ///
    /// # Arguments
    ///
    /// * `pem_ca_cert` - CA certificate in PEM format.
    ///
    /// # Returns
    /// [DapiClient] with CA certificate set.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_ca_certificate(mut self, ca_cert: Certificate) -> Self {
        self.ca_certificate = Some(ca_cert);

        self
    }

    /// Tunnel every connection through a SOCKS5 proxy.
    ///
    /// There is no fallback to a direct connection. A request that fails
    /// because the proxy failed is not retried and does not ban the node
    /// (see [TransportError::is_proxy_failure]).
    ///
    /// # Returns
    /// [DapiClient] with the proxy set.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_proxy(mut self, proxy: Socks5Proxy) -> Self {
        self.proxy = Some(proxy);

        self
    }

    /// Return the [DapiClient] address list.
    pub fn address_list(&self) -> &AddressList {
        &self.address_list
    }

    /// A copy of this client that selects its addresses from `address_list`
    /// instead, with the same settings, certificate and proxy. The original
    /// client and its address list are not changed.
    pub fn with_address_list(&self, address_list: AddressList) -> Self {
        Self {
            address_list,
            ..self.clone()
        }
    }

    /// Get all non-banned addresses from the address list.
    ///
    /// Returns a vector of addresses that are not currently banned or whose ban period has expired.
    /// This is useful for diagnostics, monitoring, or when you need to know which DAPI nodes are
    /// currently available for making requests.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use rs_dapi_client::{DapiClient, AddressList, RequestSettings};
    ///
    /// let address_list = "http://127.0.0.1:3000,http://127.0.0.1:3001".parse().unwrap();
    /// let client = DapiClient::new(address_list, RequestSettings::default());
    ///
    /// // Get all currently available (non-banned) addresses
    /// let live_addresses = client.get_live_addresses();
    /// println!("Available DAPI nodes: {}", live_addresses.len());
    /// ```
    pub fn get_live_addresses(&self) -> Vec<crate::Address> {
        self.address_list.get_live_addresses()
    }
}

/// What the attempts of one execution leave open about whether the request was accepted.
#[derive(Default)]
struct DeliveryHistory {
    possibly_accepted: bool,
    /// An attempt was refused on its node's word alone
    /// ([TransportError::check_tx_internal_error])
    refused_on_a_nodes_word: bool,
}

impl DeliveryHistory {
    fn record(&mut self, error: &TransportError, classification: RequestErrorClassification) {
        self.possibly_accepted |= classification.possibly_accepted;
        if !classification.possibly_accepted && error.check_tx_internal_error().is_some() {
            self.refused_on_a_nodes_word = true;
        } else {
            self.record_other_outcome();
        }
    }

    /// An attempt ended in something else than a refusal on a node's word. After such a
    /// refusal, that leaves the request possibly accepted for the rest of the execution: no
    /// later answer takes the node's word for it, as it may be the effect of the request.
    fn record_other_outcome(&mut self) {
        self.possibly_accepted |= self.refused_on_a_nodes_word;
    }
}

/// Ban address in case of retryable error or unban it
/// if it was banned, and the request was successful.
///
/// A retryable error that came without an answer from the node
/// ([CanRetry::is_unanswered]) bans the node on the exponential ladder only when a node has
/// answered since the last such error, on any node. Otherwise the client may have lost its
/// own network, and the node is only set aside for a few seconds; see
/// `AddressList::ban_unanswered`. That a node answered is noted by
/// [DapiClient::execute](DapiRequestExecutor::execute), once for each attempt, and not
/// here: a layer above reports the same attempt here again once it has read the answer.
pub fn update_address_ban_status<R, E>(
    address_list: &AddressList,
    result: &ExecutionResult<R, E>,
    applied_settings: &AppliedRequestSettings,
) where
    E: CanRetry + Display + Debug,
{
    match &result {
        Ok(response) => {
            // Unban the address if it was banned and node responded successfully this time
            if address_list.is_banned(&response.address) {
                if address_list.unban(&response.address) {
                    tracing::debug!(address = ?response.address, "unban successfully responded address {}", response.address);
                } else {
                    // The address might be already removed from the list
                    // by background process (i.e., SML update), and it's fine.
                    tracing::debug!(
                        address = ?response.address,
                        "unable to unban address {} because it's not in the list anymore",
                        response.address
                    );
                }
            }
        }
        Err(error) => {
            if error.can_retry() {
                if let Some(address) = error.address.as_ref() {
                    let unanswered = error.is_unanswered();
                    // A node that says it is busy is working, and a request can ask that it
                    // is not banned for saying so.
                    let ban = applied_settings.ban_failed_address
                        && (applied_settings.ban_busy_address || !error.is_node_busy());
                    if ban {
                        let reason = Some(error.to_string());
                        let period_opt = error.rate_limit_ban_duration();
                        let banned = match period_opt {
                            // Envoy advertised a reset window: ban for exactly that period.
                            // ban_count is set to max(ban_count,1) so diagnostics see the node
                            // as banned, but the exponential ladder is not inflated.
                            Some(period) => address_list.ban_for(address, period, reason),
                            // No answer from the node: the ladder only when a node has
                            // answered since the last attempt without an answer.
                            None if unanswered => address_list.ban_unanswered(address, reason),
                            // No rate-limit hint: normal exponential health-ban ladder.
                            None => address_list.ban_with_reason(address, reason),
                        };
                        if banned {
                            if let Some(period) = period_opt {
                                tracing::debug!(
                                    ?address,
                                    ban_secs = period.as_secs(),
                                    "rate-limited (ResourceExhausted): banning {address} for {}s (from RateLimit-Reset header)",
                                    period.as_secs()
                                );
                            }
                            tracing::warn!(
                                ?address,
                                ?error,
                                "ban address {address} due to error: {error}"
                            );
                        } else {
                            // The address might be already removed from the list
                            // by background process (i.e., SML update), and it's fine.
                            tracing::debug!(
                                ?address,
                                ?error,
                                "unable to ban address {address} because it's not in the list anymore"
                            );
                        }
                    } else {
                        // The request does not ban a node for this failure, but
                        // failover must still move traffic away from the failing node:
                        // drop it from the sticky rotation, ban state untouched.
                        address_list.evict_from_rotation(address);
                        tracing::debug!(
                            ?error,
                            ?address,
                            "not banning for this error; evicted address {address} from rotation"
                        );
                    }
                } else {
                    tracing::debug!(
                        ?error,
                        "we should ban an address due to the error but address is absent"
                    );
                }
            }
        }
    };
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;

    fn mock_address() -> crate::Address {
        "http://127.0.0.1:3000".parse().expect("valid address")
    }

    fn make_applied_settings(ban: bool) -> AppliedRequestSettings {
        AppliedRequestSettings {
            connect_timeout: None,
            timeout: Duration::from_secs(10),
            retries: 5,
            ban_failed_address: ban,
            ban_busy_address: true,
            max_decoding_message_size: None,
            outside_active_set: false,
            #[cfg(not(target_arch = "wasm32"))]
            ca_certificate: None,
            #[cfg(not(target_arch = "wasm32"))]
            proxy: None,
        }
    }

    #[tokio::test]
    async fn test_new_with_empty_address_list() {
        let client = DapiClient::new(AddressList::new(), RequestSettings::default());
        assert!(client.address_list().is_empty());

        let request = dapi_grpc::platform::v0::GetIdentityRequest {
            version: Some(dapi_grpc::platform::v0::get_identity_request::Version::V0(
                Default::default(),
            )),
        };
        let err = client
            .execute(request, RequestSettings::default())
            .await
            .expect_err("no addresses to execute the request on");
        assert!(matches!(err.inner, DapiClientError::NoAvailableAddresses));

        // The address list is shared, so addresses added later are visible to the client.
        let mut address_list = client.address_list().clone();
        assert!(address_list.add(mock_address()));
        assert_eq!(client.get_live_addresses(), vec![mock_address()]);
        // Execution on the added address: tests/empty_address_list.rs.
    }

    #[test]
    fn test_can_retry_no_available_addresses() {
        let err = DapiClientError::NoAvailableAddresses;
        assert!(!err.can_retry());
    }

    #[test]
    fn test_can_retry_no_available_addresses_to_retry() {
        let transport_err = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("gone"));
        let err = DapiClientError::NoAvailableAddressesToRetry(Box::new(transport_err));
        assert!(!err.can_retry());
    }

    #[test]
    fn test_can_retry_transport_retryable() {
        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        let err = DapiClientError::Transport(transport_err);
        assert!(err.can_retry());
    }

    #[test]
    fn test_can_retry_transport_non_retryable() {
        let transport_err = TransportError::Grpc(dapi_grpc::tonic::Status::not_found("permanent"));
        let err = DapiClientError::Transport(transport_err);
        assert!(!err.can_retry());
    }

    #[test]
    fn test_can_retry_address_list_error() {
        let err =
            DapiClientError::AddressList(AddressListError::InvalidAddressUri("bad".to_string()));
        assert!(!err.can_retry());
    }

    /// `rate_limit_ban_duration` returns `Some` only when the `ratelimit-reset`
    /// header is present and positive on a `ResourceExhausted` response, and
    /// the value is clamped to `[MIN_RATE_LIMIT_BAN_SECS, MAX_RATE_LIMIT_BAN_SECS]`.
    #[test]
    fn test_rate_limit_ban_duration_header_parse() {
        use dapi_grpc::tonic::metadata::MetadataValue;

        // Helper: build a ResourceExhausted status with a ratelimit-reset header.
        let make_rl_status = |header: Option<&str>| -> dapi_grpc::tonic::Status {
            let mut status = dapi_grpc::tonic::Status::resource_exhausted("429");
            if let Some(v) = header {
                status
                    .metadata_mut()
                    .insert("ratelimit-reset", MetadataValue::try_from(v).unwrap());
            }
            status
        };

        // Normal header value: returned clamped.
        let s = make_rl_status(Some("45"));
        let dur = TransportError::Grpc(s).rate_limit_ban_duration();
        assert_eq!(dur, Some(Duration::from_secs(45)));

        // Value above MAX → clamped to MAX.
        let s = make_rl_status(Some("9999"));
        let dur = TransportError::Grpc(s).rate_limit_ban_duration();
        assert_eq!(dur, Some(Duration::from_secs(MAX_RATE_LIMIT_BAN_SECS)));

        // Clamp edge: exactly MIN (1) → 1 s (passes through unchanged).
        let s = make_rl_status(Some("1"));
        assert_eq!(
            TransportError::Grpc(s).rate_limit_ban_duration(),
            Some(Duration::from_secs(1))
        );

        // Clamp edge: exactly MAX (600) → 600 s (not clamped).
        let s = make_rl_status(Some("600"));
        assert_eq!(
            TransportError::Grpc(s).rate_limit_ban_duration(),
            Some(Duration::from_secs(600))
        );

        // One above MAX (601) → clamped to 600 s.
        let s = make_rl_status(Some("601"));
        assert_eq!(
            TransportError::Grpc(s).rate_limit_ban_duration(),
            Some(Duration::from_secs(600))
        );

        // Value below MIN (0) → filtered to None before clamp.
        let s = make_rl_status(Some("0"));
        assert!(TransportError::Grpc(s).rate_limit_ban_duration().is_none());

        // Non-numeric → None.
        let s = make_rl_status(Some("garbage"));
        assert!(TransportError::Grpc(s).rate_limit_ban_duration().is_none());

        // Header absent → None.
        let s = make_rl_status(None);
        assert!(TransportError::Grpc(s).rate_limit_ban_duration().is_none());

        // Non-ResourceExhausted code → None regardless of header.
        let mut unavail = dapi_grpc::tonic::Status::unavailable("down");
        unavail
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("30").unwrap());
        assert!(TransportError::Grpc(unavail)
            .rate_limit_ban_duration()
            .is_none());
    }

    /// When `ResourceExhausted` carries a valid `ratelimit-reset` header,
    /// `update_address_ban_status` calls `ban_for` (exact period, no ladder
    /// inflation); when the header is absent it falls through to `ban_with_reason`
    /// (normal exponential ladder).
    #[test]
    fn test_update_address_ban_status_rate_limit_ban_path() {
        use dapi_grpc::tonic::metadata::MetadataValue;

        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        // Build a ResourceExhausted status with ratelimit-reset: 45.
        let mut status = dapi_grpc::tonic::Status::resource_exhausted("429");
        status
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("45").unwrap());

        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            retries: 0,
            address: Some(addr.clone()),
        });
        let before = chrono::Utc::now();
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
        let after = chrono::Utc::now();

        let info = address_list.ban_info();
        let entry = info.iter().find(|i| i.uri == addr.to_string()).unwrap();

        // Node is banned for ~45 s.
        assert!(entry.banned, "rate-limited node must be banned");
        assert_eq!(entry.ban_count, 1, "ban_count must be 1 after ban_for");
        let until = entry.banned_until.expect("banned_until set");
        let lo = (until - before).num_milliseconds() as f64 / 1000.0;
        let hi = (until - after).num_milliseconds() as f64 / 1000.0;
        assert!(
            lo >= 44.9 && hi <= 45.1,
            "ban window must be ~45 s, got lo={lo} hi={hi}"
        );
    }

    #[test]
    fn should_not_ban_on_failed_precondition_and_should_respect_ratelimit_reset_bounds() {
        use dapi_grpc::tonic::metadata::MetadataValue;

        let default_settings = RequestSettings::default().finalize();

        // FailedPrecondition (duplicate sender and cooldown) neither bans nor evicts.
        for message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let mut address_list = AddressList::new();
            let addr = mock_address();
            address_list.add(addr.clone());

            let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Transport(TransportError::Grpc(
                    dapi_grpc::tonic::Status::failed_precondition(message),
                )),
                retries: 0,
                address: Some(addr.clone()),
            });
            update_address_ban_status(&address_list, &result, &default_settings);

            assert!(!address_list.is_banned(&addr));
            assert_eq!(address_list.get_live_addresses(), vec![addr.clone()]);
            let info = address_list.ban_info();
            let entry = info.iter().find(|i| i.uri == addr.to_string()).unwrap();
            assert!(!entry.banned);
            assert_eq!(entry.ban_count, 0);
        }

        // ResourceExhausted + ratelimit-reset: 1 on a clean address bans for ~1 s with ban_count == 1.
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let mut busy = dapi_grpc::tonic::Status::resource_exhausted(
            "state transition verification capacity is temporarily unavailable; retry",
        );
        busy.metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("1").unwrap());
        let busy_result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(busy)),
            retries: 0,
            address: Some(addr.clone()),
        });

        let before = chrono::Utc::now();
        update_address_ban_status(&address_list, &busy_result, &default_settings);
        let after = chrono::Utc::now();

        let info = address_list.ban_info();
        let entry = info.iter().find(|i| i.uri == addr.to_string()).unwrap();
        assert!(entry.banned);
        assert_eq!(entry.ban_count, 1);
        let until = entry.banned_until.expect("banned_until set");
        let tolerance = chrono::Duration::milliseconds(250);
        assert!(
            until >= before + chrono::Duration::seconds(1)
                && until <= after + chrono::Duration::seconds(1) + tolerance,
            "expected ban until ~now + 1 s, got {:?}",
            until - before
        );

        // On an address already banned for longer, a 1 s reset keeps the longer ban.
        let mut longer = dapi_grpc::tonic::Status::resource_exhausted("rate limited");
        longer
            .metadata_mut()
            .insert("ratelimit-reset", MetadataValue::try_from("30").unwrap());
        let longer_result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(longer)),
            retries: 0,
            address: Some(addr.clone()),
        });
        update_address_ban_status(&address_list, &longer_result, &default_settings);
        let long_until = address_list
            .ban_info()
            .into_iter()
            .find(|i| i.uri == addr.to_string())
            .unwrap()
            .banned_until
            .expect("long ban set");

        update_address_ban_status(&address_list, &busy_result, &default_settings);
        let after_short_until = address_list
            .ban_info()
            .into_iter()
            .find(|i| i.uri == addr.to_string())
            .unwrap()
            .banned_until
            .expect("ban preserved");
        assert!(
            after_short_until >= long_until,
            "a shorter ratelimit-reset must never shorten an existing longer ban"
        );
    }

    /// When `ResourceExhausted` has NO `ratelimit-reset` header,
    /// `update_address_ban_status` must fall back to the normal `ban_with_reason`
    /// ladder (not produce a zero-second or panic ban).
    #[test]
    fn test_update_address_ban_status_rate_limit_no_header_uses_ladder() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(
                dapi_grpc::tonic::Status::resource_exhausted("429"),
            )),
            retries: 0,
            address: Some(addr.clone()),
        });
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));

        // The ban ladder is invoked: first ban → ban_count = 1, window = 60 s.
        let info = address_list.ban_info();
        let entry = info.iter().find(|i| i.uri == addr.to_string()).unwrap();
        assert!(
            entry.banned,
            "node must be banned on ResourceExhausted without header"
        );
        assert_eq!(
            entry.ban_count, 1,
            "first health-ladder ban → ban_count = 1"
        );
    }

    /// Record an attempt that ended without an answer from `address`.
    fn record_unanswered(
        address_list: &AddressList,
        address: &Address,
        settings: &AppliedRequestSettings,
    ) {
        let status = Status::from_error(Box::new(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "Software caused connection abort",
        )));
        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            retries: 0,
            address: Some(address.clone()),
        });
        update_address_ban_status(address_list, &result, settings);
    }

    fn ban_of(address_list: &AddressList, address: &Address) -> crate::AddressBanInfo {
        address_list
            .ban_info()
            .into_iter()
            .find(|info| info.uri == address.to_string())
            .expect("the address is listed")
    }

    /// Requests in flight on a node when it stops answering all fail, one after another.
    /// They report one failure, not several.
    #[test]
    fn should_count_unanswered_attempts_in_flight_on_one_node_once() {
        let mut address_list = AddressList::new();
        let failing = mock_address();
        let other: Address = "http://127.0.0.1:3001".parse().unwrap();
        address_list.add(failing.clone());
        address_list.add(other.clone());
        let settings = make_applied_settings(true);

        address_list.note_answer();
        for _ in 0..4 {
            record_unanswered(&address_list, &failing, &settings);
            // Another node answers between the failures, as it does while the network is up.
            address_list.note_answer();
        }

        let ban = ban_of(&address_list, &failing);
        assert_eq!(ban.ban_count, 1, "{ban:?}");
        let left = ban.banned_until.expect("banned") - chrono::Utc::now();
        assert!(
            left > chrono::TimeDelta::seconds(55) && left <= chrono::TimeDelta::seconds(60),
            "the first rung of the ladder is a minute: {left}"
        );
    }

    /// The layers above report an attempt here again once they have read its answer, which
    /// can be after the network was lost. That report is no second answer: it must not make
    /// the next node that gives no answer look as if it failed alone.
    #[test]
    fn should_not_take_a_second_report_of_an_answer_as_a_new_answer() {
        let mut address_list = AddressList::new();
        let answering = mock_address();
        let first: Address = "http://127.0.0.1:3001".parse().unwrap();
        let second: Address = "http://127.0.0.1:3002".parse().unwrap();
        // A fourth address stays live throughout, so the last assertion holds only because
        // the second report noted no answer, and not because no other node was left to ask.
        for address in [&answering, &first, &second] {
            address_list.add(address.clone());
        }
        address_list.add("http://127.0.0.1:3003".parse().unwrap());
        let settings = make_applied_settings(true);

        // The executor notes the answer, then the network goes away.
        address_list.note_answer();
        record_unanswered(&address_list, &first, &settings);
        // The layer above reports the answer it had been reading, and a failure it found
        // in another one.
        let read: ExecutionResult<i32, DapiClientError> = Ok(ExecutionResponse {
            inner: 42,
            retries: 0,
            address: answering.clone(),
        });
        update_address_ban_status(&address_list, &read, &settings);
        let refused: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(Status::internal("failed"))),
            retries: 0,
            address: Some(answering.clone()),
        });
        update_address_ban_status(&address_list, &refused, &settings);
        record_unanswered(&address_list, &second, &settings);

        let left = |address| {
            ban_of(&address_list, address).banned_until.expect("banned") - chrono::Utc::now()
        };
        assert!(
            left(&first) > chrono::TimeDelta::seconds(55),
            "the first is held to account"
        );
        assert!(
            left(&second) <= chrono::TimeDelta::seconds(5),
            "the second only follows an attempt without an answer: {}",
            left(&second)
        );
    }

    /// With banning turned off for the request, an unanswered attempt only moves the
    /// request off the node, as any other retryable failure does.
    #[test]
    fn should_not_ban_for_an_unanswered_attempt_when_banning_is_disabled() {
        let mut address_list = AddressList::new();
        let failing = mock_address();
        address_list.add(failing.clone());

        record_unanswered(&address_list, &failing, &make_applied_settings(false));

        assert!(!address_list.is_banned(&failing));
    }

    #[cfg(feature = "mocks")]
    #[test]
    fn test_can_retry_mock_error() {
        let err = DapiClientError::Mock(crate::mock::MockError::MockExpectationNotFound(
            "test".to_string(),
        ));
        assert!(!err.can_retry());
    }

    #[test]
    fn test_is_no_available_addresses() {
        assert!(DapiClientError::NoAvailableAddresses.is_no_available_addresses());

        let transport_err = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("gone"));
        assert!(
            DapiClientError::NoAvailableAddressesToRetry(Box::new(transport_err))
                .is_no_available_addresses()
        );

        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        assert!(!DapiClientError::Transport(transport_err).is_no_available_addresses());
    }

    #[test]
    fn test_update_address_ban_status_success_unbans() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());
        address_list.ban(&addr);
        assert!(address_list.is_banned(&addr));

        let result: ExecutionResult<i32, DapiClientError> = Ok(ExecutionResponse {
            inner: 42,
            retries: 0,
            address: addr.clone(),
        });

        update_address_ban_status(&address_list, &result, &make_applied_settings(true));

        assert!(!address_list.is_banned(&addr));
    }

    #[test]
    fn test_update_address_ban_status_success_on_unbanned_is_noop() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let result: ExecutionResult<i32, DapiClientError> = Ok(ExecutionResponse {
            inner: 42,
            retries: 0,
            address: addr.clone(),
        });

        // Should not panic or change anything
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
        assert!(!address_list.is_banned(&addr));
    }

    #[test]
    fn test_update_address_ban_status_retryable_error_bans_address() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(transport_err),
            retries: 0,
            address: Some(addr.clone()),
        });

        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
        assert!(address_list.is_banned(&addr));

        // The ban reason must be propagated from the error via this call path,
        // not just the ban itself.
        let info = address_list.ban_info();
        assert_eq!(info.len(), 1);
        let reason = info[0].reason.as_deref().expect("ban reason recorded");
        assert!(
            reason.contains("temporary"),
            "ban reason should carry the underlying error, got: {reason}"
        );
    }

    #[test]
    fn test_update_address_ban_status_retryable_error_ban_disabled() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(transport_err),
            retries: 0,
            address: Some(addr.clone()),
        });

        update_address_ban_status(&address_list, &result, &make_applied_settings(false));
        // With ban disabled, the address should NOT be banned
        assert!(!address_list.is_banned(&addr));
    }

    #[test]
    fn test_update_address_ban_status_non_retryable_error_does_not_ban() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());

        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::NoAvailableAddresses,
            retries: 0,
            address: Some(addr.clone()),
        });

        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
        assert!(!address_list.is_banned(&addr));
    }

    #[test]
    fn test_update_address_ban_status_retryable_error_no_address() {
        let address_list = AddressList::new();

        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(transport_err),
            retries: 0,
            address: None,
        });

        // Should not panic when address is None
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
    }

    #[test]
    fn test_update_address_ban_status_unban_removed_address() {
        let mut address_list = AddressList::new();
        let addr = mock_address();
        address_list.add(addr.clone());
        address_list.ban(&addr);

        // Remove the address
        address_list.remove(&addr);

        let result: ExecutionResult<i32, DapiClientError> = Ok(ExecutionResponse {
            inner: 42,
            retries: 0,
            address: addr.clone(),
        });

        // Should not panic when trying to unban a removed address
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
    }

    #[test]
    fn test_update_address_ban_status_ban_removed_address() {
        let address_list = AddressList::new();
        let addr = mock_address();

        let transport_err =
            TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("temporary"));
        let result: ExecutionResult<i32, DapiClientError> = Err(ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(transport_err),
            retries: 0,
            address: Some(addr),
        });

        // Should not panic when trying to ban an address not in the list
        update_address_ban_status(&address_list, &result, &make_applied_settings(true));
    }

    #[test]
    fn test_dapi_client_new() {
        let address_list: AddressList = "http://127.0.0.1:3000,http://127.0.0.1:3001"
            .parse()
            .unwrap();
        let client = DapiClient::new(address_list, RequestSettings::default());
        assert_eq!(client.address_list().len(), 2);
    }

    #[test]
    fn test_dapi_client_get_live_addresses() {
        let address_list: AddressList = "http://127.0.0.1:3000,http://127.0.0.1:3001"
            .parse()
            .unwrap();
        let client = DapiClient::new(address_list, RequestSettings::default());
        let live = client.get_live_addresses();
        assert_eq!(live.len(), 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_dapi_client_with_ca_certificate() {
        let address_list: AddressList = "http://127.0.0.1:3000".parse().unwrap();
        let client = DapiClient::new(address_list, RequestSettings::default());
        let cert = dapi_grpc::tonic::transport::Certificate::from_pem("fake-pem-data");
        let client = client.with_ca_certificate(cert);
        assert!(client.ca_certificate.is_some());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_dapi_client_with_proxy() {
        use crate::transport::{ProxyEndpoint, Socks5Auth};

        let address_list: AddressList = "http://127.0.0.1:3000".parse().unwrap();
        let proxy = Socks5Proxy {
            endpoint: ProxyEndpoint::Tcp("127.0.0.1:9050".parse().unwrap()),
            auth: Socks5Auth::RandomPerConnection,
        };
        let client =
            DapiClient::new(address_list, RequestSettings::default()).with_proxy(proxy.clone());
        assert_eq!(client.proxy, Some(proxy));
    }

    #[cfg(feature = "mocks")]
    #[test]
    fn test_dapi_client_error_mock_serialize_deserialize() {
        use dapi_grpc::mock::Mockable;

        let err = DapiClientError::NoAvailableAddresses;
        let serialized = err.mock_serialize().expect("should serialize");
        let deserialized =
            DapiClientError::mock_deserialize(&serialized).expect("should deserialize");
        assert!(matches!(
            deserialized,
            DapiClientError::NoAvailableAddresses
        ));
    }

    #[cfg(feature = "mocks")]
    #[test]
    fn test_dapi_client_error_transport_mock_roundtrip() {
        use dapi_grpc::mock::Mockable;

        let transport_err = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("test"));
        let err = DapiClientError::Transport(transport_err);
        let serialized = err.mock_serialize().expect("should serialize");
        let deserialized =
            DapiClientError::mock_deserialize(&serialized).expect("should deserialize");
        assert!(matches!(deserialized, DapiClientError::Transport(_)));
    }

    #[test]
    fn test_dapi_client_error_display() {
        let err = DapiClientError::NoAvailableAddresses;
        let display = format!("{}", err);
        assert!(display.contains("no available addresses"));

        let transport_err = TransportError::Grpc(dapi_grpc::tonic::Status::unavailable("gone"));
        let err = DapiClientError::NoAvailableAddressesToRetry(Box::new(transport_err));
        let display = format!("{}", err);
        assert!(display.contains("no available addresses to retry"));

        let err =
            DapiClientError::AddressList(AddressListError::InvalidAddressUri("bad".to_string()));
        let display = format!("{}", err);
        assert!(display.contains("address list error"));
    }

    /// Executor-level coverage for evicting the pooled connection of a node
    /// whose attempt missed its deadline.
    #[cfg(not(target_arch = "wasm32"))]
    mod deadline_pool_eviction {
        use super::*;
        use crate::connection_pool::{PoolItem, PoolPrefix};
        use crate::transport::{BoxFuture, PlatformGrpcClient};
        use crate::Uri;
        use dapi_grpc::tonic::transport::Channel;
        use dapi_grpc::tonic::Code;
        use std::sync::{Arc, Mutex};

        /// Takes its connection from the executor's pool, as the real gRPC
        /// clients do, so the pool holds an entry for every node dialed.
        struct PooledClient {
            uri: Uri,
        }

        impl PooledClient {
            fn pooled(
                uri: Uri,
                settings: Option<&AppliedRequestSettings>,
                pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                pool.get_or_create(PoolPrefix::Platform, &uri, settings, || {
                    Ok::<_, TransportError>(PoolItem::Platform(PlatformGrpcClient::new(
                        Channel::builder(uri.clone()).connect_lazy(),
                    )))
                })?;
                Ok(Self { uri })
            }
        }

        impl TransportClient for PooledClient {
            fn with_uri(uri: Uri, pool: &ConnectionPool) -> Result<Self, TransportError> {
                Self::pooled(uri, None, pool)
            }

            fn with_uri_and_settings(
                uri: Uri,
                settings: &AppliedRequestSettings,
                pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Self::pooled(uri, Some(settings), pool)
            }
        }

        #[derive(Debug)]
        struct Pong;

        impl Mockable for Pong {}

        /// Never answers on the first node it is sent to; answers at once
        /// everywhere else.
        #[derive(Clone, Debug, Default)]
        struct StallFirstRequest {
            stalled: Arc<Mutex<Option<Uri>>>,
        }

        impl Mockable for StallFirstRequest {}

        impl TransportRequest for StallFirstRequest {
            type Client = PooledClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "stall_first"
            }

            fn execute_transport<'c>(
                self,
                client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                let mut stalled = self.stalled.lock().expect("stall lock");
                let target = stalled.get_or_insert_with(|| client.uri.clone());
                if *target == client.uri {
                    Box::pin(futures::future::pending())
                } else {
                    Box::pin(async { Ok(Pong) })
                }
            }
        }

        #[tokio::test(start_paused = true)]
        async fn should_evict_the_pooled_connection_of_a_node_that_missed_its_deadline() {
            let request = StallFirstRequest::default();
            let client = DapiClient::new(
                "http://127.0.0.1:10001,http://127.0.0.1:10002"
                    .parse()
                    .expect("valid address list"),
                RequestSettings::default(),
            );

            let response = client
                .execute(request.clone(), RequestSettings::default())
                .await
                .expect("the other node must answer");

            let stalled = request
                .stalled
                .lock()
                .expect("stall lock")
                .clone()
                .expect("a node stalled");
            // The executor's applied settings for these defaults (no CA
            // certificate) produce the same pool key.
            let settings = RequestSettings::default().finalize();
            assert!(
                client
                    .pool
                    .get(PoolPrefix::Platform, &stalled, Some(&settings))
                    .is_none(),
                "the stalled node's connection must be evicted"
            );
            assert!(
                client
                    .pool
                    .get(
                        PoolPrefix::Platform,
                        response.address.uri(),
                        Some(&settings)
                    )
                    .is_some(),
                "the healthy node's connection must stay pooled"
            );
        }

        /// Replaces its node's pooled connection, as a concurrent request
        /// that timed out on the node and reconnected would, then never
        /// answers.
        #[derive(Clone, Debug)]
        struct ReplaceConnectionThenStall {
            pool: ConnectionPool,
        }

        impl Mockable for ReplaceConnectionThenStall {}

        impl TransportRequest for ReplaceConnectionThenStall {
            type Client = PooledClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "replace_connection_then_stall"
            }

            fn execute_transport<'c>(
                self,
                client: &'c mut Self::Client,
                settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                self.pool.put(
                    &client.uri,
                    Some(settings),
                    PoolItem::Platform(PlatformGrpcClient::new(
                        Channel::builder(client.uri.clone()).connect_lazy(),
                    )),
                );
                Box::pin(futures::future::pending())
            }
        }

        #[tokio::test(start_paused = true)]
        async fn should_keep_a_connection_pooled_after_the_attempt_took_its_own() {
            let client = DapiClient::new(
                "http://127.0.0.1:10001"
                    .parse()
                    .expect("valid address list"),
                RequestSettings {
                    retries: Some(0),
                    ..RequestSettings::default()
                },
            );
            let request = ReplaceConnectionThenStall {
                pool: client.pool.clone(),
            };

            let error = client
                .execute(request, RequestSettings::default())
                .await
                .expect_err("the only node never answers");

            assert!(
                matches!(
                    &error.inner,
                    DapiClientError::Transport(TransportError::Grpc(status))
                        if status.code() == Code::DeadlineExceeded
                ),
                "expected DeadlineExceeded, got {:?}",
                error.inner
            );
            assert!(
                error.is_unanswered(),
                "an attempt that passed its deadline got no answer"
            );
            let uri = error.address.expect("the attempted node").uri().clone();
            let settings = RequestSettings::default().finalize();
            assert!(
                client
                    .pool
                    .get(PoolPrefix::Platform, &uri, Some(&settings))
                    .is_some(),
                "a connection pooled after the attempt took its own must stay pooled"
            );
        }

        /// Takes its node's pooled connection, which another worker replaces
        /// before the constructor returns.
        struct ReplacedWhileBuildingClient;

        impl ReplacedWhileBuildingClient {
            fn build(
                uri: Uri,
                settings: Option<&AppliedRequestSettings>,
                pool: &ConnectionPool,
            ) -> Result<(Self, u64), TransportError> {
                let connect = || {
                    Ok::<_, TransportError>(PoolItem::Platform(PlatformGrpcClient::new(
                        Channel::builder(uri.clone()).connect_lazy(),
                    )))
                };
                let (_, generation) = pool.get_or_create_with_generation(
                    PoolPrefix::Platform,
                    &uri,
                    settings,
                    connect,
                )?;
                // What a concurrent request that timed out and reconnected
                // would pool.
                pool.put(&uri, settings, connect()?);
                Ok((Self, generation))
            }
        }

        impl TransportClient for ReplacedWhileBuildingClient {
            fn with_uri(uri: Uri, pool: &ConnectionPool) -> Result<Self, TransportError> {
                Self::build(uri, None, pool).map(|(client, _)| client)
            }

            fn with_uri_and_settings(
                uri: Uri,
                settings: &AppliedRequestSettings,
                pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Self::build(uri, Some(settings), pool).map(|(client, _)| client)
            }

            fn with_uri_and_settings_and_generation(
                uri: Uri,
                settings: &AppliedRequestSettings,
                pool: &ConnectionPool,
            ) -> Result<(Self, u64), TransportError> {
                Self::build(uri, Some(settings), pool)
            }
        }

        /// Never answers.
        #[derive(Clone, Debug)]
        struct StallOnReplacedConnection;

        impl Mockable for StallOnReplacedConnection {}

        impl TransportRequest for StallOnReplacedConnection {
            type Client = ReplacedWhileBuildingClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "stall_on_replaced_connection"
            }

            fn execute_transport<'c>(
                self,
                _client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                Box::pin(futures::future::pending())
            }
        }

        #[tokio::test(start_paused = true)]
        async fn should_keep_a_connection_pooled_while_the_client_was_being_built() {
            let client = DapiClient::new(
                "http://127.0.0.1:10001"
                    .parse()
                    .expect("valid address list"),
                RequestSettings {
                    retries: Some(0),
                    ..RequestSettings::default()
                },
            );

            let error = client
                .execute(StallOnReplacedConnection, RequestSettings::default())
                .await
                .expect_err("the only node never answers");

            assert!(
                matches!(
                    &error.inner,
                    DapiClientError::Transport(TransportError::Grpc(status))
                        if status.code() == Code::DeadlineExceeded
                ),
                "expected DeadlineExceeded, got {:?}",
                error.inner
            );
            let uri = error.address.expect("the attempted node").uri().clone();
            let settings = RequestSettings::default().finalize();
            assert!(
                client
                    .pool
                    .get(PoolPrefix::Platform, &uri, Some(&settings))
                    .is_some(),
                "a connection pooled while the attempt's client was being built must stay pooled"
            );
        }
    }

    /// A node's word that it did not take a request is all that says so. Another attempt that
    /// ends differently leaves the request possibly accepted.
    mod refusal_on_a_nodes_word {
        use super::*;
        use crate::transport::{BoxFuture, RequestErrorClassification};
        use crate::Uri;
        use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
        use dapi_grpc::tonic::metadata::MetadataValue;
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        #[derive(Debug)]
        struct Pong;

        impl Mockable for Pong {}

        struct AnyClient;

        impl TransportClient for AnyClient {
            fn with_uri(_uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
                Ok(Self)
            }

            fn with_uri_and_settings(
                _uri: Uri,
                _settings: &AppliedRequestSettings,
                _pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Ok(Self)
            }
        }

        /// A broadcast that fails with the next of its statuses.
        #[derive(Clone, Debug)]
        struct Scripted(Arc<Mutex<VecDeque<Status>>>);

        impl Mockable for Scripted {}

        impl TransportRequest for Scripted {
            type Client = AnyClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "broadcastStateTransition"
            }

            fn classify_error(&self, error: &TransportError) -> RequestErrorClassification {
                BroadcastStateTransitionRequest::default().classify_error(error)
            }

            fn execute_transport<'c>(
                self,
                _client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                let status = self
                    .0
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("a scripted status");
                Box::pin(async { Err(TransportError::Grpc(status)) })
            }
        }

        /// DAPI's answer when Drive failed to evaluate the CheckTx of the bytes just sent.
        fn failed_check_tx() -> Status {
            use base64::Engine;
            let cbor = |entries: Vec<(&str, ciborium::Value)>| {
                let map = ciborium::Value::Map(
                    entries
                        .into_iter()
                        .map(|(key, value)| (ciborium::Value::from(key), value))
                        .collect(),
                );
                let mut bytes = Vec::new();
                ciborium::into_writer(&map, &mut bytes).unwrap();
                bytes
            };
            let info = base64::engine::general_purpose::STANDARD
                .encode(cbor(vec![("message", "drive failed".into())]));
            let mut status = Status::internal("drive failed");
            status.metadata_mut().insert("code", "13".parse().unwrap());
            status.metadata_mut().insert_bin(
                "drive-error-data-bin",
                MetadataValue::from_bytes(&cbor(vec![
                    ("code", 13.into()),
                    ("message", info.into()),
                ])),
            );
            status
        }

        /// A refusal that leaves another node to ask.
        fn mempool_full() -> Status {
            Status::resource_exhausted("mempool is full")
        }

        fn refusal() -> Status {
            let mut status = Status::invalid_argument("refused");
            status.metadata_mut().insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&[1]),
            );
            status
        }

        #[tokio::test(start_paused = true)]
        async fn should_report_what_the_history_leaves_open() {
            for (name, statuses, possibly_accepted) in [
                ("one failed check tx", vec![failed_check_tx()], false),
                (
                    "failed check txs only",
                    vec![failed_check_tx(), failed_check_tx()],
                    false,
                ),
                ("a refusal alone", vec![refusal()], false),
                (
                    "a refusal after a failed check tx",
                    vec![failed_check_tx(), refusal()],
                    true,
                ),
                (
                    "another answer between failed check txs",
                    vec![failed_check_tx(), mempool_full(), failed_check_tx()],
                    true,
                ),
                (
                    "another answer before a failed check tx",
                    vec![mempool_full(), failed_check_tx()],
                    false,
                ),
            ] {
                let client = DapiClient::new(
                    "http://127.0.0.1:10001,http://127.0.0.1:10002,http://127.0.0.1:10003"
                        .parse()
                        .expect("valid address list"),
                    RequestSettings::default(),
                );
                let settings = RequestSettings {
                    retries: Some(statuses.len() - 1),
                    ..Default::default()
                };

                let error = client
                    .execute(Scripted(Arc::new(Mutex::new(statuses.into()))), settings)
                    .await
                    .expect_err("every attempt fails");

                assert_eq!(
                    error.possibly_accepted, possibly_accepted,
                    "{name}: {error:?}"
                );
            }
        }
    }

    /// Which node a request goes to when it asks to be sent outside the active set.
    #[cfg(not(target_arch = "wasm32"))]
    mod outside_active_set {
        use super::*;
        use crate::transport::BoxFuture;
        use crate::Uri;
        use std::sync::{Arc, Mutex};

        #[derive(Debug)]
        struct Pong;

        impl Mockable for Pong {}

        /// Answers at once wherever it is sent.
        #[derive(Clone, Debug)]
        struct Ping;

        impl Mockable for Ping {}

        struct AnyClient;

        impl TransportClient for AnyClient {
            fn with_uri(_uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
                Ok(Self)
            }

            fn with_uri_and_settings(
                _uri: Uri,
                _settings: &AppliedRequestSettings,
                _pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Ok(Self)
            }
        }

        impl TransportRequest for Ping {
            type Client = AnyClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "ping"
            }

            fn execute_transport<'c>(
                self,
                _client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                Box::pin(async { Ok(Pong) })
            }
        }

        const OUTSIDE: RequestSettings = RequestSettings {
            outside_active_set: Some(true),
            ..RequestSettings::default()
        };

        /// A client over `addresses` whose active set holds one of them.
        fn client(addresses: &str) -> DapiClient {
            let list: AddressList = addresses.parse().expect("valid address list");
            DapiClient::new(list.with_active_set_size(1), RequestSettings::default())
        }

        async fn served_by(client: &DapiClient, settings: RequestSettings) -> Address {
            client
                .execute(Ping, settings)
                .await
                .expect("every node answers")
                .address
        }

        #[tokio::test]
        async fn should_send_a_request_outside_the_active_set_to_another_node() {
            let client =
                client("http://127.0.0.1:10001,http://127.0.0.1:10002,http://127.0.0.1:10003");
            let active = served_by(&client, RequestSettings::default()).await;
            for _ in 0..20 {
                assert_ne!(served_by(&client, OUTSIDE).await, active);
                assert_eq!(
                    served_by(&client, RequestSettings::default()).await,
                    active,
                    "the other requests stay on the active set"
                );
            }
        }

        /// A client that knows the node it was made for.
        struct UriClient {
            uri: Uri,
        }

        impl TransportClient for UriClient {
            fn with_uri(uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
                Ok(Self { uri })
            }

            fn with_uri_and_settings(
                uri: Uri,
                _settings: &AppliedRequestSettings,
                _pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Ok(Self { uri })
            }
        }

        /// Answers only at `answers`, failing as an unavailable node everywhere else, and notes
        /// each node it is sent to.
        #[derive(Clone, Debug)]
        struct AnswerOnlyAt {
            answers: Uri,
            sent_to: Arc<Mutex<Vec<Uri>>>,
        }

        impl Mockable for AnswerOnlyAt {}

        impl TransportRequest for AnswerOnlyAt {
            type Client = UriClient;
            type Response = Pong;

            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "answer_only_at"
            }

            fn execute_transport<'c>(
                self,
                client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                self.sent_to
                    .lock()
                    .expect("sent_to lock")
                    .push(client.uri.clone());
                if client.uri == self.answers {
                    Box::pin(async { Ok(Pong) })
                } else {
                    Box::pin(async { Err(TransportError::Grpc(Status::unavailable("down"))) })
                }
            }
        }

        #[tokio::test]
        async fn should_retry_a_request_outside_the_active_set_on_another_standby_then_the_set() {
            let client =
                client("http://127.0.0.1:10001,http://127.0.0.1:10002,http://127.0.0.1:10003");
            let active = served_by(&client, RequestSettings::default()).await;
            let sent_to = Arc::new(Mutex::new(Vec::new()));
            let request = AnswerOnlyAt {
                answers: active.uri().clone(),
                sent_to: Arc::clone(&sent_to),
            };
            // With banning off, a failed standby is neither banned nor, as it is in no
            // rotation, evicted: only the request's own record keeps a retry off it.
            let settings = RequestSettings {
                ban_failed_address: Some(false),
                retries: Some(5),
                ..OUTSIDE
            };

            let response = client
                .execute(request, settings)
                .await
                .expect("the active node answers once both standbys failed");

            assert_eq!(response.address, active);
            let sent_to = sent_to.lock().expect("sent_to lock").clone();
            assert_eq!(sent_to.len(), 3, "{sent_to:?}");
            assert_ne!(sent_to[0], sent_to[1], "each standby is tried once");
            assert!(sent_to[..2].iter().all(|uri| uri != active.uri()));
            assert_eq!(&sent_to[2], active.uri());
        }

        #[tokio::test]
        async fn should_send_the_last_attempt_of_a_request_outside_the_active_set_to_the_set() {
            let client = client(
                "http://127.0.0.1:10001,http://127.0.0.1:10002,http://127.0.0.1:10003,\
                 http://127.0.0.1:10004,http://127.0.0.1:10005",
            );
            let active = served_by(&client, RequestSettings::default()).await;
            let sent_to = Arc::new(Mutex::new(Vec::new()));
            let request = AnswerOnlyAt {
                answers: active.uri().clone(),
                sent_to: Arc::clone(&sent_to),
            };
            // Four standbys and three attempts: only the last can reach the active node.
            let settings = RequestSettings {
                ban_failed_address: Some(false),
                retries: Some(2),
                ..OUTSIDE
            };

            let response = client
                .execute(request, settings)
                .await
                .expect("the last attempt goes to the active node");

            assert_eq!(response.address, active);
            let sent_to = sent_to.lock().expect("sent_to lock").clone();
            assert_eq!(sent_to.len(), 3, "{sent_to:?}");
            assert_ne!(sent_to[0], sent_to[1]);
            assert!(sent_to[..2].iter().all(|uri| uri != active.uri()));
            assert_eq!(&sent_to[2], active.uri());
        }

        #[tokio::test]
        async fn should_keep_the_only_attempt_of_a_request_outside_the_active_set_off_it() {
            let client =
                client("http://127.0.0.1:10001,http://127.0.0.1:10002,http://127.0.0.1:10003");
            let active = served_by(&client, RequestSettings::default()).await;
            let sent_to = Arc::new(Mutex::new(Vec::new()));
            let request = AnswerOnlyAt {
                answers: active.uri().clone(),
                sent_to: Arc::clone(&sent_to),
            };
            let settings = RequestSettings {
                ban_failed_address: Some(false),
                retries: Some(0),
                ..OUTSIDE
            };

            client
                .execute(request, settings)
                .await
                .expect_err("the only attempt goes to a failing standby");

            let sent_to = sent_to.lock().expect("sent_to lock").clone();
            assert_eq!(sent_to.len(), 1, "{sent_to:?}");
            assert_ne!(&sent_to[0], active.uri());
        }

        #[tokio::test]
        async fn should_send_a_request_outside_the_active_set_to_it_when_no_other_node_is_live() {
            let client = client("http://127.0.0.1:10001");
            let active = served_by(&client, RequestSettings::default()).await;
            assert_eq!(served_by(&client, OUTSIDE).await, active);
        }
    }
}

#[async_trait]
impl DapiRequestExecutor for DapiClient {
    /// Execute the [DapiRequest](crate::DapiRequest).
    async fn execute<R>(
        &self,
        request: R,
        settings: RequestSettings,
    ) -> ExecutionResult<R::Response, DapiClientError>
    where
        R: TransportRequest + Mockable,
        R::Response: Mockable,
        TransportError: Mockable,
    {
        // Every node refuses a request that lacks its version, or asks a proof of nothing, so
        // it is refused here, without a node; see `TransportRequest::lacks_version` and
        // `TransportRequest::names_nothing`.
        let refusal = if request.lacks_version() {
            Some(MISSING_REQUEST_VERSION)
        } else {
            request.names_nothing()
        };
        if let Some(refusal) = refusal {
            return Err(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::Transport(TransportError::Grpc(Status::invalid_argument(
                    refusal,
                ))),
                retries: 0,
                address: None,
            });
        }

        // Join settings of different sources to get final version of the settings for this execution:
        let applied_settings = self
            .settings
            .override_by(R::SETTINGS_OVERRIDES)
            .override_by(settings)
            .finalize();
        #[cfg(not(target_arch = "wasm32"))]
        let applied_settings = applied_settings
            .with_ca_certificate(self.ca_certificate.clone())
            .with_proxy(self.proxy.clone());

        // Save dump dir for later use
        #[cfg(feature = "dump")]
        let dump_dir = self.dump_dir.clone();
        #[cfg(feature = "dump")]
        let dump_request = request.clone();

        let max_retries = applied_settings.retries;
        let retry_delay = Duration::from_millis(10);

        let mut retries: usize = 0;
        let mut history = DeliveryHistory::default();
        // Track the last transport error for when all addresses get exhausted
        let mut last_transport_error: Option<TransportError> = None;
        // The standby addresses this execution already sent an attempt to: a retry goes to
        // another, as a failed standby is not in the rotation an eviction would take it out of,
        // and the caller may have turned banning off.
        let mut tried_standbys: HashSet<Address> = HashSet::new();
        // Set once no standby was left to try: the rest of the execution stays on the active
        // set, as the fallback's own selection may retire members a later standby pick would
        // then take.
        let mut on_active_set = !applied_settings.outside_active_set;

        let result: ExecutionResult<R::Response, DapiClientError> = async {
            loop {
                // Try to get an address to initialize transport on: outside the active set for a
                // request that asks for it, while one is live.
                // The request's last permitted attempt goes to the active set when earlier ones
                // went to standbys and failed: the separation is best effort, and does not cost
                // the request its chance on the nodes every other request reaches.
                if !on_active_set && retries > 0 && retries >= max_retries {
                    tracing::debug!(
                        "the standbys tried failed; the request's last attempt takes the active \
                         set's next"
                    );
                    on_active_set = true;
                }
                let standby = if on_active_set {
                    None
                } else {
                    let standby = self
                        .address_list
                        .get_live_standby_address_excluding(&tried_standbys);
                    if standby.is_none() {
                        tracing::debug!(
                            "no live address outside the active set left to try; taking the \
                             active set's next for the rest of the request"
                        );
                        on_active_set = true;
                    }
                    standby
                };
                let address = match standby {
                    Some(standby) => {
                        tried_standbys.insert(standby.clone());
                        Some(standby)
                    }
                    None => self.address_list.get_live_address(),
                };
                let Some(address) = address else {
                    // No available addresses - wrap with last meaningful error if we have one
                    let error = if let Some(transport_error) = last_transport_error.take() {
                        tracing::debug!(
                            "no addresses available, returning last transport error"
                        );
                        DapiClientError::NoAvailableAddressesToRetry(Box::new(
                            transport_error,
                        ))
                    } else {
                        DapiClientError::NoAvailableAddresses
                    };

                    return Err(ExecutionError {
                        possibly_accepted: history.possibly_accepted,
                        inner: error,
                        retries,
                        address: None,
                    });
                };

                // Rec 3 — explicit trace event so the resolved DAPI endpoint
                // appears in flat plain-text log output (not just the span context).
                tracing::trace!(
                    target: "dapi_client::dispatch",
                    ?address,
                    method = request.method_name(),
                    request_type = request.request_name(),
                    "dispatching request to DAPI endpoint"
                );
                tracing::trace!(
                    ?request,
                    "calling {} with {} request",
                    request.method_name(),
                    request.request_name(),
                );

                let transport_request = request.clone();
                let response_name = request.response_name();

                // Try to create transport client
                let transport_client_result = R::Client::with_uri_and_settings_and_generation(
                    address.uri().clone(),
                    &applied_settings,
                    &self.pool,
                );

                // `pool_generation` is the pool generation of the connection
                // this attempt uses. A deadline eviction below keeps
                // connections pooled later: a concurrent request may already
                // have evicted this one and reconnected.
                let (mut transport_client, pool_generation) = match transport_client_result {
                    Ok(client) => client,
                    Err(transport_error) => {
                        let can_retry_error = transport_error.can_retry();

                        // Clone error before moving it
                        let cloned_error = transport_error.clone();

                        history.record_other_outcome();
                        let execution_error = ExecutionError {
                            possibly_accepted: history.possibly_accepted,
                            inner: DapiClientError::Transport(transport_error),
                            retries,
                            address: Some(address.clone()),
                        };

                        update_address_ban_status::<R::Response, DapiClientError>(
                            &self.address_list,
                            &Err(execution_error.clone()),
                            &applied_settings,
                        );

                        if can_retry_error && retries < max_retries {
                            // Store last transport error
                            last_transport_error = Some(cloned_error);

                            retries += 1;
                            tracing::warn!(
                                error = ?execution_error,
                                "retrying error with sleeping {} secs",
                                retry_delay.as_secs_f32()
                            );
                            transport::sleep(retry_delay).await;
                            continue;
                        }

                        return Err(execution_error);
                    }
                };

                // Execute the transport request
                let attempt = transport_request
                    .execute_transport(&mut transport_client, &applied_settings)
                    .instrument(tracing::trace_span!(
                        "execute_request",
                        ?address,
                        settings = ?applied_settings,
                        method = request.method_name(),
                    ));
                // tonic enforces the `grpc-timeout` header only until the
                // response headers arrive; reading the body has no limit, so an
                // attempt over a half-open connection would never return. Bound
                // the whole attempt, and drop the pooled connection it used.
                #[cfg(not(target_arch = "wasm32"))]
                let result = match applied_settings.attempt_deadline() {
                    Some(deadline) => match tokio::time::timeout(deadline, attempt).await {
                        Ok(result) => result,
                        Err(_) => {
                            self.pool.remove_uri(address.uri(), pool_generation);
                            let mut status = Status::deadline_exceeded(format!(
                                "no complete response within {deadline:?}"
                            ));
                            status.set_source(Arc::new(AttemptDeadlineExceeded));
                            Err(TransportError::Grpc(status))
                        }
                    },
                    None => attempt.await,
                };
                #[cfg(target_arch = "wasm32")]
                let result = {
                    let _ = pool_generation;
                    attempt.await
                };

                // A response, and a failure the node answered with, show that the client's
                // network reached a node. Noted here, once for the attempt.
                if result.as_ref().map_or_else(|error| !error.is_unanswered(), |_| true) {
                    self.address_list.note_answer();
                }

                let classification = result.as_ref().err().map(|error| request.classify_error(error));
                if let (Err(error), Some(classification)) = (&result, classification) {
                    history.record(error, classification);
                }
                let execution_result = match result {
                    Ok(response) => {
                        tracing::trace!(response = ?response, "received {} response", response_name);
                        Ok(ExecutionResponse {
                            inner: response,
                            retries,
                            address: address.clone(),
                        })
                    }
                    Err(transport_error) => {
                        tracing::debug!(error = ?transport_error, "received error: {transport_error}");
                        Err(ExecutionError {
                            possibly_accepted: history.possibly_accepted,
                            inner: DapiClientError::Transport(transport_error),
                            retries,
                            address: Some(address.clone()),
                        })
                    }
                };

                update_address_ban_status::<R::Response, DapiClientError>(
                    &self.address_list,
                    &execution_result,
                    &applied_settings,
                );

                match execution_result {
                    Ok(response) => return Ok(response),
                    Err(error) => {
                        if classification.is_some_and(|outcome| outcome.retry) && retries < max_retries {
                            // Store last transport error
                            if let DapiClientError::Transport(ref te) = error.inner {
                                last_transport_error = Some(te.clone());
                            }

                            retries += 1;
                            tracing::warn!(
                                ?error,
                                "retrying error with sleeping {} secs",
                                retry_delay.as_secs_f32()
                            );
                            transport::sleep(retry_delay).await;
                            continue;
                        }

                        return Err(error);
                    }
                }
            }
        }
        .instrument(tracing::info_span!("request routine"))
        .await;

        if let Err(error) = &result {
            if !error.can_retry() {
                tracing::error!(?error, "request failed");
            }
        }

        // Dump request and response to disk if dump_dir is set:
        #[cfg(feature = "dump")]
        Self::dump_request_response(&dump_request, &result, dump_dir);

        result
    }
}
