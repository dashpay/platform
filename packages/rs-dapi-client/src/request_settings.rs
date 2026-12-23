//! DAPI client request settings processing.

#[cfg(not(target_arch = "wasm32"))]
use crate::transport::Socks5Proxy;
#[cfg(not(target_arch = "wasm32"))]
use dapi_grpc::tonic::transport::Certificate;
use std::time::Duration;

/// Default low-level client timeout
const DEFAULT_CONNECT_TIMEOUT: Option<Duration> = None;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RETRIES: usize = 5;
const DEFAULT_BAN_FAILED_ADDRESS: bool = true;
const DEFAULT_BAN_BUSY_ADDRESS: bool = true;
const DEFAULT_OUTSIDE_ACTIVE_SET: bool = false;

/// DAPI request settings.
///
/// There are four levels of settings where each next level can override all previous ones:
/// 1. Defaults for this library;
/// 2. [crate::DapiClient] settings;
/// 3. [crate::DapiRequest]-specific settings;
/// 4. settings for an exact request execution call.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestSettings {
    /// Timeout for establishing a connection.
    pub connect_timeout: Option<Duration>,
    /// Timeout for a single request attempt.
    ///
    /// It is sent to the server as the `grpc-timeout` header. On native targets
    /// it also bounds the whole attempt on the client: an attempt still running
    /// after `timeout + connect_timeout` fails with `DeadlineExceeded` and is
    /// retried like any other retryable error (through a proxy without a
    /// `connect_timeout`, the proxy's 20-second connect default counts as the
    /// `connect_timeout` here). For unary RPCs the attempt runs
    /// from dispatch through the response body and trailers; for streaming
    /// RPCs it ends when the response headers arrive, so consuming the
    /// returned stream is not bounded by it. Zero disables both limits.
    ///
    /// Note that the total maximum time of execution can exceed `(timeout + connect_timeout) * retries`
    /// as it accounts for internal processing time between retries.
    pub timeout: Option<Duration>,
    /// Number of retries in case of failed requests. If max retries reached, the last error is returned.
    /// 1 means one request and one retry in case of error, etc.
    pub retries: Option<usize>,
    /// Ban DAPI address if node not responded or responded with error.
    pub ban_failed_address: Option<bool>,
    /// Ban a DAPI address whose node answered that it is busy or rate limited (gRPC
    /// `ResourceExhausted`), or that what was asked is not ready yet (gRPC `Unavailable`
    /// with a `retry-after` header).
    ///
    /// Such a node is working. A request to a method with a tight limit of its own sets this
    /// to `false`: the request then moves to another node, and this one stays available to
    /// every other request. Every other failure is still banned as
    /// [ban_failed_address](Self::ban_failed_address) says, which also turns this off when
    /// it is `false`.
    pub ban_busy_address: Option<bool>,
    /// Maximum gRPC response size in bytes (decoding limit).
    pub max_decoding_message_size: Option<usize>,
    /// Send each attempt of the request to a live address outside the client's active set, picked
    /// at random ([AddressList::get_live_standby_address](crate::AddressList::get_live_standby_address)),
    /// instead of the next one in the rotation that every other request takes
    /// ([AddressList::get_live_address](crate::AddressList::get_live_address)).
    ///
    /// For a request that would tell the nodes answering the client's other requests something
    /// they should not learn together, such as the identity a payment just sent to. Best effort:
    /// each attempt goes to a node that is outside the active set when it is picked, but that
    /// node sees the request, nothing stops operators from sharing what they log, and the set
    /// changes, even between the pick and the send, so that node may take the client's other
    /// requests before or after.
    ///
    /// The request opens a connection to a node the client may not have one to, and advances no
    /// rotation. Each attempt to a standby goes to an address none of the request's earlier
    /// attempts went to. Once no live address outside the active set is left untried, as with a
    /// list of no more addresses than the set holds, or once the request reaches its last
    /// permitted attempt after earlier ones to standbys failed, that attempt and the rest of the
    /// request's take the active set's next address, as without this setting, and may repeat
    /// one an earlier attempt used. A request with no retries keeps its one attempt on a
    /// standby. Defaults to `false`.
    pub outside_active_set: Option<bool>,
}

impl RequestSettings {
    /// Create empty [RequestSettings], which means no overrides will be applied.
    /// Actually does the same as [Default], but it's `const`.
    pub const fn default() -> Self {
        RequestSettings {
            connect_timeout: None,
            timeout: None,
            retries: None,
            ban_failed_address: None,
            ban_busy_address: None,
            max_decoding_message_size: None,
            outside_active_set: None,
        }
    }

    /// Combines two instances of [RequestSettings] with following rules:
    /// 1. in case of [Some] and [None] for one field the [Some] variant will remain,
    /// 2. in case of two [Some] variants, right hand side argument will overwrite the value.
    pub fn override_by(self, rhs: RequestSettings) -> Self {
        RequestSettings {
            connect_timeout: rhs.connect_timeout.or(self.connect_timeout),
            timeout: rhs.timeout.or(self.timeout),
            retries: rhs.retries.or(self.retries),
            ban_failed_address: rhs.ban_failed_address.or(self.ban_failed_address),
            ban_busy_address: rhs.ban_busy_address.or(self.ban_busy_address),
            max_decoding_message_size: rhs
                .max_decoding_message_size
                .or(self.max_decoding_message_size),
            outside_active_set: rhs.outside_active_set.or(self.outside_active_set),
        }
    }

    /// Fill in settings defaults.
    pub fn finalize(self) -> AppliedRequestSettings {
        AppliedRequestSettings {
            connect_timeout: self.connect_timeout.or(DEFAULT_CONNECT_TIMEOUT),
            timeout: self.timeout.unwrap_or(DEFAULT_TIMEOUT),
            retries: self.retries.unwrap_or(DEFAULT_RETRIES),
            ban_failed_address: self
                .ban_failed_address
                .unwrap_or(DEFAULT_BAN_FAILED_ADDRESS),
            ban_busy_address: self.ban_busy_address.unwrap_or(DEFAULT_BAN_BUSY_ADDRESS),
            max_decoding_message_size: self.max_decoding_message_size,
            outside_active_set: self
                .outside_active_set
                .unwrap_or(DEFAULT_OUTSIDE_ACTIVE_SET),
            #[cfg(not(target_arch = "wasm32"))]
            ca_certificate: None,
            #[cfg(not(target_arch = "wasm32"))]
            proxy: None,
        }
    }
}

/// DAPI settings ready to use.
///
/// When adding a field, decide whether it affects the constructed transport
/// client and update `connection_key` accordingly (its exhaustive
/// destructuring will not compile until you do).
#[derive(Debug, Clone)]
pub struct AppliedRequestSettings {
    /// Timeout for establishing a connection.
    pub connect_timeout: Option<Duration>,
    /// Timeout for a single request attempt; see [RequestSettings::timeout].
    pub timeout: Duration,
    /// Number of retries until returning the last error.
    pub retries: usize,
    /// Ban DAPI address if node not responded or responded with error.
    pub ban_failed_address: bool,
    /// Ban a DAPI address whose node answered that it is busy or rate limited; see
    /// [RequestSettings::ban_busy_address].
    pub ban_busy_address: bool,
    /// Maximum gRPC response size in bytes (decoding limit).
    pub max_decoding_message_size: Option<usize>,
    /// Send each attempt to a live address outside the active set; see
    /// [RequestSettings::outside_active_set].
    pub outside_active_set: bool,
    /// Certificate Authority certificate to use for verifying the server's certificate.
    #[cfg(not(target_arch = "wasm32"))]
    pub ca_certificate: Option<Certificate>,
    /// SOCKS5 proxy every connection is tunnelled through.
    #[cfg(not(target_arch = "wasm32"))]
    pub proxy: Option<Socks5Proxy>,
}
impl AppliedRequestSettings {
    /// Use provided CA certificate for verifying the server's certificate.
    ///
    /// If set to None, the system's default CA certificates will be used.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_ca_certificate(mut self, ca_cert: Option<Certificate>) -> Self {
        self.ca_certificate = ca_cert;
        self
    }

    /// Upper bound for one request attempt: `timeout` plus `connect_timeout`,
    /// the bound documented on [RequestSettings::timeout]. A unary attempt
    /// covers dispatch through the response body and trailers; a streaming
    /// attempt ends when the response headers arrive. `None` when `timeout`
    /// is zero, which means "no limit" (the transport then omits the
    /// `grpc-timeout` header as well).
    pub fn attempt_deadline(&self) -> Option<Duration> {
        if self.timeout.is_zero() {
            return None;
        }
        Some(
            self.timeout
                .saturating_add(self.effective_connect_timeout().unwrap_or_default()),
        )
    }

    /// The connect budget the transport applies: `connect_timeout`, or,
    /// through a proxy without one, the proxy default (a proxy that accepts
    /// the connection and never answers would otherwise hang the request).
    pub(crate) fn effective_connect_timeout(&self) -> Option<Duration> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.connect_timeout.is_none() && self.proxy.is_some() {
            return Some(crate::transport::PROXY_CONNECT_TIMEOUT);
        }
        self.connect_timeout
    }

    /// Tunnel every connection through the given SOCKS5 proxy.
    ///
    /// If set to None, connections are made directly.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_proxy(mut self, proxy: Option<Socks5Proxy>) -> Self {
        self.proxy = proxy;
        self
    }

    /// Cache key fragment for the [ConnectionPool](crate::ConnectionPool),
    /// covering only the fields that affect the constructed transport client:
    /// connect timeout, response decoding limit, CA certificate and proxy.
    /// Per-request knobs (request timeout, retries, address banning) are
    /// deliberately excluded so requests that differ only in those reuse the
    /// same pooled connection.
    pub(crate) fn connection_key(&self) -> String {
        // Exhaustive destructuring: adding a settings field breaks this
        // binding, forcing an explicit connection-affecting-or-not decision.
        let Self {
            #[cfg(not(target_arch = "wasm32"))]
            connect_timeout,
            #[cfg(target_arch = "wasm32")]
                connect_timeout: _,
            timeout: _,
            retries: _,
            ban_failed_address: _,
            ban_busy_address: _,
            max_decoding_message_size,
            // Which node a request goes to, not how its channel is built.
            outside_active_set: _,
            #[cfg(not(target_arch = "wasm32"))]
            ca_certificate,
            #[cfg(not(target_arch = "wasm32"))]
            proxy,
        } = self;

        // The wasm channel builder ignores `connect_timeout`, so it does not
        // split the key there. The decoding limit still participates because
        // `grpc.rs` applies it to the client after channel construction.
        #[cfg(target_arch = "wasm32")]
        let connect_timeout = None::<Duration>;

        // The full certificate bytes (hex), not a short hash: two trust
        // anchors must never share a pool key, or a request pinned to one CA
        // silently reuses a channel built against the other.
        #[cfg(not(target_arch = "wasm32"))]
        let ca_certificate = ca_certificate.as_ref().map(|cert| {
            use std::fmt::Write;
            let bytes = cert.as_ref();
            let mut hex = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
            }
            hex
        });
        #[cfg(target_arch = "wasm32")]
        let ca_certificate: Option<String> = None;

        // A proxied and a direct channel to one node never share a key.
        #[cfg(not(target_arch = "wasm32"))]
        let proxy = proxy.as_ref().map(Socks5Proxy::connection_key);
        #[cfg(target_arch = "wasm32")]
        let proxy: Option<String> = None;

        format!(
            "connect_timeout={:?},max_decoding_message_size={:?},ca_certificate={:?},proxy={:?}",
            connect_timeout, max_decoding_message_size, ca_certificate, proxy
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_request_settings_override_by() {
        let base = RequestSettings {
            timeout: Some(Duration::from_secs(5)),
            retries: Some(3),
            connect_timeout: Some(Duration::from_secs(2)),
            ban_failed_address: Some(true),
            ban_busy_address: Some(false),
            max_decoding_message_size: Some(1024),
            outside_active_set: None,
        };

        // Override with partial settings
        let override_settings = RequestSettings {
            timeout: Some(Duration::from_secs(10)),
            retries: None,
            connect_timeout: None,
            ban_failed_address: None,
            ban_busy_address: None,
            max_decoding_message_size: None,
            outside_active_set: None,
        };

        let result = base.override_by(override_settings);
        assert_eq!(result.timeout, Some(Duration::from_secs(10))); // overridden
        assert_eq!(result.retries, Some(3)); // preserved from base
        assert_eq!(result.connect_timeout, Some(Duration::from_secs(2))); // preserved
        assert_eq!(result.ban_failed_address, Some(true)); // preserved
        assert_eq!(result.ban_busy_address, Some(false)); // preserved
        assert_eq!(result.max_decoding_message_size, Some(1024)); // preserved
    }

    #[test]
    fn test_request_settings_override_by_empty() {
        let base = RequestSettings {
            timeout: Some(Duration::from_secs(5)),
            retries: Some(3),
            connect_timeout: None,
            ban_failed_address: None,
            ban_busy_address: None,
            max_decoding_message_size: None,
            outside_active_set: None,
        };

        let result = base.override_by(RequestSettings::default());
        assert_eq!(result.timeout, Some(Duration::from_secs(5)));
        assert_eq!(result.retries, Some(3));
    }

    #[test]
    fn test_request_settings_finalize_defaults() {
        let settings = RequestSettings::default();
        let applied = settings.finalize();

        assert_eq!(applied.connect_timeout, None);
        assert_eq!(applied.timeout, Duration::from_secs(10));
        assert_eq!(applied.retries, 5);
        assert!(applied.ban_failed_address);
        assert!(applied.ban_busy_address);
        assert!(applied.max_decoding_message_size.is_none());
        assert!(!applied.outside_active_set);
    }

    #[test]
    fn should_keep_a_request_outside_the_active_set_unless_overridden() {
        let outside = RequestSettings {
            outside_active_set: Some(true),
            ..RequestSettings::default()
        };
        assert!(
            RequestSettings::default()
                .override_by(outside)
                .finalize()
                .outside_active_set
        );
        assert!(
            outside
                .override_by(RequestSettings::default())
                .finalize()
                .outside_active_set
        );
        assert!(
            !outside
                .override_by(RequestSettings {
                    outside_active_set: Some(false),
                    ..RequestSettings::default()
                })
                .finalize()
                .outside_active_set
        );
    }

    #[test]
    fn test_request_settings_finalize_custom() {
        let settings = RequestSettings {
            connect_timeout: Some(Duration::from_secs(3)),
            timeout: Some(Duration::from_secs(30)),
            retries: Some(10),
            ban_failed_address: Some(false),
            ban_busy_address: Some(false),
            max_decoding_message_size: Some(4096),
            outside_active_set: None,
        };

        let applied = settings.finalize();
        assert_eq!(applied.connect_timeout, Some(Duration::from_secs(3)));
        assert_eq!(applied.timeout, Duration::from_secs(30));
        assert_eq!(applied.retries, 10);
        assert!(!applied.ban_failed_address);
        assert!(!applied.ban_busy_address);
        assert_eq!(applied.max_decoding_message_size, Some(4096));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_applied_settings_with_ca_certificate_none() {
        let applied = RequestSettings::default().finalize();
        let result = applied.with_ca_certificate(None);
        assert!(result.ca_certificate.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_applied_settings_with_ca_certificate_some() {
        let applied = RequestSettings::default().finalize();
        let cert = Certificate::from_pem("fake-pem-data");
        let result = applied.with_ca_certificate(Some(cert));
        assert!(result.ca_certificate.is_some());
    }

    #[test]
    fn should_bound_attempt_by_timeout_plus_connect_timeout() {
        let applied = RequestSettings {
            timeout: Some(Duration::from_secs(10)),
            connect_timeout: Some(Duration::from_secs(3)),
            ..RequestSettings::default()
        }
        .finalize();
        assert_eq!(applied.attempt_deadline(), Some(Duration::from_secs(13)));

        let default = RequestSettings::default().finalize();
        assert_eq!(default.attempt_deadline(), Some(Duration::from_secs(10)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn should_count_the_proxy_connect_default_in_the_attempt_deadline() {
        use crate::transport::{ProxyEndpoint, Socks5Auth};

        let proxied = RequestSettings::default()
            .finalize()
            .with_proxy(Some(Socks5Proxy {
                endpoint: ProxyEndpoint::Tcp("127.0.0.1:9050".parse().expect("address")),
                auth: Socks5Auth::None,
            }));
        assert_eq!(
            proxied.effective_connect_timeout(),
            Some(crate::transport::PROXY_CONNECT_TIMEOUT)
        );
        assert_eq!(
            proxied.attempt_deadline(),
            Some(DEFAULT_TIMEOUT + crate::transport::PROXY_CONNECT_TIMEOUT)
        );

        let explicit = RequestSettings {
            connect_timeout: Some(Duration::from_secs(3)),
            ..RequestSettings::default()
        }
        .finalize()
        .with_proxy(proxied.proxy.clone());
        assert_eq!(
            explicit.effective_connect_timeout(),
            Some(Duration::from_secs(3))
        );

        let direct = RequestSettings::default().finalize();
        assert_eq!(direct.effective_connect_timeout(), None);
    }

    #[test]
    fn should_not_bound_attempt_when_timeout_is_zero() {
        let applied = RequestSettings {
            timeout: Some(Duration::ZERO),
            connect_timeout: Some(Duration::from_secs(3)),
            ..RequestSettings::default()
        }
        .finalize();
        assert_eq!(applied.attempt_deadline(), None);
    }

    #[test]
    fn should_saturate_attempt_deadline_instead_of_overflowing() {
        let applied = RequestSettings {
            timeout: Some(Duration::MAX),
            connect_timeout: Some(Duration::from_secs(1)),
            ..RequestSettings::default()
        }
        .finalize();
        assert_eq!(applied.attempt_deadline(), Some(Duration::MAX));
    }

    #[test]
    fn test_connection_key_ignores_per_request_settings() {
        let custom = RequestSettings {
            timeout: Some(Duration::from_secs(30)),
            retries: Some(1),
            ban_failed_address: Some(false),
            ban_busy_address: Some(false),
            outside_active_set: Some(true),
            ..RequestSettings::default()
        }
        .finalize();
        let default = RequestSettings::default().finalize();

        assert_eq!(
            custom.connection_key(),
            default.connection_key(),
            "timeout/retries/banning/node choice must not split pooled connections"
        );
    }

    #[test]
    fn test_connection_key_differs_on_connection_settings() {
        let default = RequestSettings::default().finalize();

        let connect_timeout = RequestSettings {
            connect_timeout: Some(Duration::from_secs(3)),
            ..RequestSettings::default()
        }
        .finalize();
        assert_ne!(default.connection_key(), connect_timeout.connection_key());

        let decode_limit = RequestSettings {
            max_decoding_message_size: Some(16 * 1024 * 1024),
            ..RequestSettings::default()
        }
        .finalize();
        assert_ne!(default.connection_key(), decode_limit.connection_key());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_connection_key_differs_on_ca_certificate() {
        let default = RequestSettings::default().finalize();
        let with_ca = RequestSettings::default()
            .finalize()
            .with_ca_certificate(Some(Certificate::from_pem("fake-pem-data")));

        assert_ne!(default.connection_key(), with_ca.connection_key());

        let with_other_ca = RequestSettings::default()
            .finalize()
            .with_ca_certificate(Some(Certificate::from_pem("other-pem-data")));
        assert_ne!(with_ca.connection_key(), with_other_ca.connection_key());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_connection_key_differs_on_proxy() {
        use crate::transport::{ProxyEndpoint, Socks5Auth};

        let with_proxy = |auth| {
            RequestSettings::default()
                .finalize()
                .with_proxy(Some(Socks5Proxy {
                    endpoint: ProxyEndpoint::Tcp("127.0.0.1:9050".parse().expect("address")),
                    auth,
                }))
                .connection_key()
        };
        let password = |password: &str| Socks5Auth::Password {
            username: "alice".to_string(),
            password: password.to_string(),
        };
        let direct = RequestSettings::default().finalize().connection_key();

        assert_ne!(direct, with_proxy(Socks5Auth::None));
        assert_ne!(
            with_proxy(Socks5Auth::None),
            with_proxy(Socks5Auth::RandomPerConnection)
        );
        assert_eq!(with_proxy(password("one")), with_proxy(password("one")));
        assert_ne!(with_proxy(password("one")), with_proxy(password("two")));
        assert!(!with_proxy(password("secret")).contains("secret"));
    }
}
