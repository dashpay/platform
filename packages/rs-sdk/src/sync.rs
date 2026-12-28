pub use dash_async::{block_on, AsyncError};

use crate::error::Error;
use dash_context_provider::ContextProviderError;
use rs_dapi_client::{
    transport::sleep, update_address_ban_status, Address, AddressList, CanRetry, DapiClientError,
    ExecutionResult, RequestSettings,
};
use std::future::Future;
use std::time::Duration;

impl From<AsyncError> for crate::Error {
    fn from(error: AsyncError) -> Self {
        Self::ContextProviderError(error.into())
    }
}

/// Retry the provided closure.
///
/// This function is used to retry async code. It takes into account number of retries already executed by lower
/// layers and stops retrying once the maximum number of retries is reached.
///
/// The `settings` should contain maximum number of retries that should be executed. In case of failure, total number of
/// requests sent is expected to be at least `settings.retries + 1` (initial request + `retries` configured in settings).
/// The actual number of requests sent can be higher, as the lower layers can retry the request multiple times.
///
/// `future_factory_fn` should be a `FnMut()` closure that returns a future that should be retried.
/// It takes [`RequestSettings`] as an argument and returns [`ExecutionResult`].
/// Retry mechanism can change [`RequestSettings`] between invocations of the `future_factory_fn` closure
/// to limit the number of retries for lower layers.
///
/// A retryable failure bans the node that caused it when banning is enabled, except:
/// * a [`StaleNodeError::ProtocolVersion`](crate::error::StaleNodeError::ProtocolVersion):
///   that node leaves the rotation without a ban, and a request whose every attempt ends
///   with it fails with [`Error::Config`];
/// * an answer signed by a quorum this client has no key for, once a second node names the
///   same quorum ([`ban_unless_quorum_is_shared`]): the client's quorum source is behind the
///   network, the nodes leave the rotation without a ban, and a request whose every attempt
///   ends this way fails with
///   [`ContextProviderError::QuorumSourceUnavailable`].
///
/// ## Parameters
///
/// - `address_list` - list of addresses to be used for the requests.
/// - `settings` - global settings with any request-specific settings overrides applied.
/// - `future_factory_fn` - closure that returns a future that should be retried. It should take [`RequestSettings`] as
///   an argument and return [`ExecutionResult`].
///
/// ## Returns
///
/// Returns future that resolves to [`ExecutionResult`].
///
/// ## Example
///
/// ```rust
/// # use dash_sdk::RequestSettings;
/// # use dash_sdk::error::{Error,StaleNodeError};
/// # use rs_dapi_client::{ExecutionResult, ExecutionError};
/// async fn retry_test_function(settings: RequestSettings) -> ExecutionResult<(), dash_sdk::Error> {
/// // do something
///     Err(ExecutionError {
///         possibly_accepted: false,
///         inner: Error::StaleNode(StaleNodeError::Height{
///             expected_height: 10,
///             received_height: 3,
///             tolerance_blocks: 1,
///         }),
///        retries: 0,
///       address: None,
///    })
/// }
/// #[tokio::main]
///     async fn main() {
///     let address_list = rs_dapi_client::AddressList::default();
///     let global_settings = RequestSettings::default();
///     dash_sdk::sync::retry(&address_list, global_settings, retry_test_function).await.expect_err("should fail");
/// }
/// ```
///
/// ## Troubleshooting
///
/// Compiler error: `no method named retry found for closure`:
/// - ensure returned value is [`ExecutionResult`].
/// - consider adding `.await` at the end of the closure.
pub async fn retry<Fut, FutureFactoryFn, R>(
    address_list: &AddressList,
    settings: RequestSettings,
    future_factory_fn: FutureFactoryFn,
) -> ExecutionResult<R, Error>
where
    Fut: Future<Output = ExecutionResult<R, Error>>,
    FutureFactoryFn: FnMut(RequestSettings) -> Fut,
    R: Send,
{
    retry_with_additional_error(
        address_list,
        settings,
        future_factory_fn,
        attempt_has_quorum_source_failure,
    )
    .await
}

/// Whether the response could not be checked because the context provider's
/// trusted quorum source gave no answer about the quorum that signed it. That
/// says nothing about the node, so it is not banned through the health ladder;
/// it is stepped over briefly, because another node may be signed by a quorum
/// the provider already holds.
/// This checks one attempt's error; retry-exhaustion wrappers describe the
/// completed retry loop and must not trigger another attempt here.
fn attempt_has_quorum_source_failure(error: &Error) -> bool {
    matches!(
        error,
        Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(_))
    )
}

/// Ban the node at `address` for `error`, an answer signed by a quorum this client has no key
/// for ([`Error::quorum_without_key`]), unless another node has named the same quorum.
///
/// The first node that names such a quorum is banned as for any other proof that does not
/// verify: a node that makes a quorum up must not go free. When a second node names the same
/// quorum, the nodes agree with each other and the client's quorum source is the one that is
/// behind, as it is for some minutes when Platform moves to a new quorum. Then neither node
/// is banned, the first one's ban is taken back, and the node only leaves the rotation so
/// that the request asks another one. The answer is refused either way.
///
/// `reason` is recorded with the ban. Returns whether the node was spared the ban, or `None`
/// when `error` is no such answer: the caller then bans as usual.
pub(crate) fn ban_unless_quorum_is_shared(
    address_list: &AddressList,
    address: &Address,
    error: &Error,
    reason: String,
) -> Option<bool> {
    let quorum = error.quorum_without_key()?;
    let spared = address_list.ban_unless_corroborated(address, quorum, Some(reason));
    if spared {
        address_list.evict_from_rotation(address);
        tracing::debug!(
            ?address,
            %error,
            "not banning {address}: more than one node names a quorum this client has no key for"
        );
    } else {
        tracing::warn!(
            ?address,
            %error,
            "ban address {address}: it names a quorum this client has no key for, and no other node has named it"
        );
    }
    Some(spared)
}

/// Retry a failure that is not retryable on its own, such as an
/// operation-specific rejection or a response the client could not check,
/// only when its responding node can be excluded. This does not change the
/// error's global retry classification. Callers must restrict the predicate to
/// failures that are safe to repeat on another node.
pub(crate) async fn retry_with_additional_error<Fut, FutureFactoryFn, R, AdditionalError>(
    address_list: &AddressList,
    settings: RequestSettings,
    mut future_factory_fn: FutureFactoryFn,
    additional_error: AdditionalError,
) -> ExecutionResult<R, Error>
where
    Fut: Future<Output = ExecutionResult<R, Error>>,
    FutureFactoryFn: FnMut(RequestSettings) -> Fut,
    R: Send,
    AdditionalError: Fn(&Error) -> bool,
{
    let max_retries = settings.retries.unwrap_or_default();
    let mut total_retries: usize = 0;
    let mut possibly_accepted = false;
    let mut current_settings = settings;

    // Store the last meaningful error (not "no available addresses")
    // so we can return it if we exhaust all addresses
    let mut last_meaningful_error: Option<rs_dapi_client::ExecutionError<Error>> = None;

    // Whether every attempt so far failed with an answer that spares its node. Only then
    // does the request report the error such answers end in (`Error::into_exhausted_error`),
    // bare whether its retries or its nodes ran out, so that callers and bindings classify it
    // by that error rather than as a lack of nodes.
    let mut every_attempt_spared = true;

    // Whether every attempt so far was answered with a proof signed by a quorum this client
    // has no key for. When the last of them names a quorum another node named too, the
    // request reports that the client's quorum source is behind, not a failed proof.
    let mut every_attempt_lacked_a_quorum_key = true;
    // Whether the last attempt that reached a node named a quorum another node named too.
    let mut last_quorum_shared = false;

    loop {
        let mut result = future_factory_fn(current_settings).await;
        if let Err(error) = &mut result {
            possibly_accepted |= error.possibly_accepted;
            error.possibly_accepted = possibly_accepted;
        }

        // Ban or unban the address based on the result. A retryable failure that does not
        // show the node at fault moves the request off the node without banning it, as
        // every retryable failure does when banning is disabled. Unlike the brief exclusion
        // below, this leaves the node's ban state untouched: when the SDK is set ahead of its
        // network every node answers this way, and none of them is to be marked as banned.
        let mut applied_settings = current_settings.finalize();
        if result
            .as_ref()
            .is_err_and(|error| error.inner.spares_responder())
        {
            applied_settings.ban_failed_address = false;
        }
        // An answer signed by a quorum this client has no key for bans its node only while
        // no other node names the same quorum. `Some` for such an answer, with whether
        // another node has named the quorum.
        let quorum_shared = match &result {
            Err(error) if applied_settings.ban_failed_address => {
                error.address.as_ref().and_then(|address| {
                    let reason = error.to_string();
                    ban_unless_quorum_is_shared(address_list, address, &error.inner, reason)
                })
            }
            _ => None,
        };
        if quorum_shared.is_none() {
            update_address_ban_status(address_list, &result, &applied_settings);
        }

        match result {
            Ok(response) => return Ok(response),
            Err(error) => {
                // Check if this is a "no available addresses" error and we have a previous meaningful error
                if error.is_no_available_addresses() {
                    if let Some(prev_error) = last_meaningful_error.take() {
                        tracing::error!(
                            retry = total_retries,
                            max_retries,
                            error = ?prev_error,
                            "no addresses available to retry"
                        );
                        // Wrap the last meaningful error in NoAvailableAddresses, unless
                        // every attempt was spared, this one included: it reached no node,
                        // rather than failing on the nodes it reached. The same when every
                        // answer lacked a quorum key and the last one named a quorum another
                        // node named too: the quorum source is behind, whatever banned the
                        // other nodes.
                        let reached_no_node = matches!(
                            error.inner,
                            Error::DapiClientError(DapiClientError::NoAvailableAddresses)
                        );
                        let inner = if (every_attempt_spared && reached_no_node)
                            || (every_attempt_lacked_a_quorum_key && last_quorum_shared)
                        {
                            prev_error.inner.into_exhausted_error()
                        } else {
                            Error::NoAvailableAddressesToRetry(Box::new(prev_error.inner))
                        };
                        return Err(rs_dapi_client::ExecutionError {
                            possibly_accepted,
                            inner,
                            retries: total_retries,
                            address: prev_error.address,
                        });
                    }
                    // No previous error, return the "no available addresses" error as-is
                    return Err(error);
                }

                // An attempt whose lower layer failed on other nodes first, and may have
                // banned them, did not fail only on answers that spare their node.
                every_attempt_spared &= error.inner.spares_responder() && error.retries == 0;
                // Transport failures before the attempt's answer do not change what the answer
                // was, so they do not clear this.
                every_attempt_lacked_a_quorum_key &= quorum_shared.is_some();
                last_quorum_shared = quorum_shared == Some(true);

                // Count requests sent in this attempt
                let requests_sent = error.retries + 1;
                total_retries += requests_sent;

                let retry_additional_error = additional_error(&error.inner);
                if !error.can_retry() && !retry_additional_error {
                    // Non-retryable error, return immediately
                    let mut final_error = error;
                    final_error.retries = total_retries;
                    return Err(final_error);
                }

                if total_retries > max_retries {
                    // Exceeded max retries
                    tracing::error!(
                        retry = total_retries,
                        max_retries,
                        error = ?error,
                        "no more retries left, giving up"
                    );
                    let mut final_error = error;
                    final_error.retries = total_retries;
                    // A quorum only this attempt's node has named says nothing about the
                    // client's quorum source.
                    if every_attempt_spared
                        || (every_attempt_lacked_a_quorum_key && quorum_shared == Some(true))
                    {
                        final_error.inner = final_error.inner.into_exhausted_error();
                    }
                    return Err(final_error);
                }

                if retry_additional_error {
                    // This failure does not establish a health failure. Use a
                    // short flat exclusion, never the exponential health ladder.
                    // The same node would answer the same way (a node can retain
                    // rejected transaction hashes), so never send the request to
                    // it again, including when the caller disabled banning or
                    // the address is unknown. Only exclude it when a retry to
                    // another node is possible; a single-node client must
                    // remain usable after failure.
                    let excluded = current_settings.finalize().ban_failed_address
                        && error.address.as_ref().is_some_and(|address| {
                            address_list
                                .get_live_addresses()
                                .iter()
                                .any(|candidate| candidate != address)
                                && address_list.ban_for(
                                    address,
                                    Duration::from_secs(2),
                                    Some(error.to_string()),
                                )
                        });
                    if !excluded || address_list.get_live_addresses().is_empty() {
                        tracing::debug!(node = ?error.address, error = %error.inner, "failover stopped: no safely excluded alternative");
                        let mut final_error = error;
                        final_error.retries = total_retries;
                        return Err(final_error);
                    }
                }

                // Log retry decision (matches original `when()` callback)
                tracing::warn!(
                    retry = total_retries,
                    max_retries,
                    error = ?error,
                    "retrying request"
                );

                // Update settings for next retry - limit retries for lower layer
                current_settings.retries = Some(max_retries.saturating_sub(total_retries));

                // Small delay to avoid spamming (we use different server, so no real delay needed)
                // Log before sleep (matches original `notify()` callback)
                let delay = Duration::from_millis(10);
                tracing::warn!(duration = ?delay, error = ?error, "request failed, retrying");

                // Store this as the last meaningful error before retrying
                last_meaningful_error = Some(error);

                sleep(delay).await;
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use rs_dapi_client::ExecutionError;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use crate::error::StaleNodeError;
    use rs_dapi_client::DapiClientError;

    async fn retry_test_function(
        settings: RequestSettings,
        counter: Arc<AtomicUsize>,
    ) -> ExecutionResult<(), Error> {
        // num or retries increases with each call
        let retries = counter.load(Ordering::Relaxed);
        let retries = if settings.retries.unwrap_or_default() < retries {
            settings.retries.unwrap_or_default()
        } else {
            retries
        };

        // we sent 1 initial request plus `retries` retries
        counter.fetch_add(1 + retries, Ordering::Relaxed);

        Err(ExecutionError {
            possibly_accepted: false,
            inner: Error::StaleNode(StaleNodeError::Height {
                expected_height: 100,
                received_height: 50,
                tolerance_blocks: 1,
            }),
            retries,
            address: Some("http://localhost".parse().expect("valid address")),
        })
    }

    #[test_case::test_matrix([1,2,3,5,7,8,10,11,23,49, usize::MAX])]
    #[tokio::test]
    async fn test_retry(expected_requests: usize) {
        for _ in 0..1 {
            let counter = Arc::new(AtomicUsize::new(0));

            let address_list = AddressList::default();

            // we retry 5 times, and expect 5 retries + 1 initial request
            let mut global_settings = RequestSettings::default();
            global_settings.retries = Some(expected_requests - 1);

            let closure = |s| {
                let counter = counter.clone();
                retry_test_function(s, counter)
            };

            retry(&address_list, global_settings, closure)
                .await
                .expect_err("should fail");

            assert_eq!(
                counter.load(Ordering::Relaxed),
                expected_requests,
                "test failed for expected {} requests",
                expected_requests
            );
        }
    }

    /// Test that when we get "no available addresses" error, we return the last meaningful error
    /// wrapped in NoAvailableAddresses.
    #[tokio::test]
    async fn test_retry_returns_last_meaningful_error_on_no_addresses() {
        let call_count = Arc::new(AtomicUsize::new(0));
        let address_list = AddressList::default();

        let mut settings = RequestSettings::default();
        settings.retries = Some(5);

        let call_count_clone = call_count.clone();
        let closure = move |_settings: RequestSettings| {
            let count = call_count_clone.fetch_add(1, Ordering::Relaxed);
            async move {
                if count == 0 {
                    Err(ExecutionError {
                        possibly_accepted: false,
                        inner: Error::StaleNode(StaleNodeError::Height {
                            expected_height: 100,
                            received_height: 50,
                            tolerance_blocks: 1,
                        }),
                        retries: 0,
                        address: Some("http://localhost:1".parse().unwrap()),
                    })
                } else {
                    Err(ExecutionError {
                        possibly_accepted: false,
                        inner: Error::DapiClientError(DapiClientError::NoAvailableAddresses),
                        retries: 0,
                        address: None,
                    })
                }
            }
        };

        let result: ExecutionResult<(), Error> = retry(&address_list, settings, closure).await;

        let error = result.expect_err("should fail");
        match &error.inner {
            Error::NoAvailableAddressesToRetry(inner) => {
                assert!(
                    matches!(**inner, Error::StaleNode(_)),
                    "inner error should be StaleNode, got: {:?}",
                    inner
                );
            }
            _ => panic!(
                "expected NoAvailableAddresses error, got: {:?}",
                error.inner
            ),
        }
        assert_eq!(
            call_count.load(Ordering::Relaxed),
            2,
            "should have called twice"
        );
    }

    /// An answer at an older protocol version that leaves its node unbanned still reads as a
    /// configuration error when the request then finds no node left to ask. It is the same bare
    /// error as when the retries run out: wrapped in the no-addresses error, the bindings would
    /// report it as a network failure.
    #[tokio::test]
    async fn should_report_a_spared_answer_as_a_configuration_error_when_no_address_is_left() {
        let mut address_list = AddressList::default();
        let node: rs_dapi_client::Address = "http://localhost:1".parse().unwrap();
        address_list.add(node.clone());
        let settings = RequestSettings {
            retries: Some(5),
            ban_failed_address: Some(true),
            ..Default::default()
        };
        let call_count = AtomicUsize::new(0);
        let closure = |_settings: RequestSettings| {
            let count = call_count.fetch_add(1, Ordering::Relaxed);
            let node = node.clone();
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(if count == 0 {
                    ExecutionError {
                        possibly_accepted: false,
                        inner: Error::StaleNode(StaleNodeError::ProtocolVersion {
                            expected_protocol_version: 14,
                            received_protocol_version: 13,
                        }),
                        retries: 0,
                        address: Some(node),
                    }
                } else {
                    ExecutionError {
                        possibly_accepted: false,
                        inner: Error::DapiClientError(DapiClientError::NoAvailableAddresses),
                        retries: 0,
                        address: None,
                    }
                })
            }
        };

        let error = retry(&address_list, settings, closure)
            .await
            .expect_err("no node answers at the SDK's version");

        assert!(matches!(error.inner, Error::Config(_)), "{:?}", error.inner);
        assert_eq!(call_count.load(Ordering::Relaxed), 2);
        assert!(!address_list.is_banned(&node), "the node is not banned");
    }

    /// On a network proven to run a protocol version newer than this build knows, answers the
    /// build cannot verify leave their nodes unbanned, and a request whose every attempt ends
    /// so reads as a configuration error that names the update, not as a failed proof.
    #[tokio::test]
    async fn should_report_unverifiable_answers_of_a_newer_network_as_a_configuration_error() {
        let mut address_list = AddressList::default();
        let nodes: Vec<rs_dapi_client::Address> = (1..=3)
            .map(|port| format!("http://localhost:{port}").parse().unwrap())
            .collect();
        for node in &nodes {
            address_list.add(node.clone());
        }
        let settings = RequestSettings {
            retries: Some(2),
            ban_failed_address: Some(true),
            ..Default::default()
        };
        let call_count = AtomicUsize::new(0);
        let closure = |_settings: RequestSettings| {
            let node = nodes[call_count.fetch_add(1, Ordering::Relaxed)].clone();
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner: newer_network_answer(),
                    retries: 0,
                    address: Some(node),
                })
            }
        };

        let error = retry(&address_list, settings, closure)
            .await
            .expect_err("no answer can be verified");

        assert!(
            matches!(&error.inner, Error::Config(reason) if reason.contains("update the SDK")),
            "{:?}",
            error.inner
        );
        assert_eq!(call_count.load(Ordering::Relaxed), 3);
        for node in &nodes {
            assert!(!address_list.is_banned(node), "{node} is not banned");
        }
    }

    /// A node spared the ban still leaves the request's rotation: with one node in use and
    /// one standing by, the retry asks the other node, and neither is banned.
    #[tokio::test]
    async fn should_ask_another_node_after_an_answer_that_spares_its_node() {
        let mut address_list = AddressList::default().with_active_set_size(1);
        for port in 1..=2 {
            address_list.add(format!("http://localhost:{port}").parse().unwrap());
        }
        let settings = RequestSettings {
            retries: Some(1),
            ban_failed_address: Some(true),
            ..Default::default()
        };
        let asked = std::sync::Mutex::new(Vec::new());
        let closure = |_settings: RequestSettings| {
            let node = address_list.get_live_address().expect("a live node");
            asked.lock().expect("asked lock").push(node.clone());
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner: newer_network_answer(),
                    retries: 0,
                    address: Some(node),
                })
            }
        };

        retry(&address_list, settings, closure)
            .await
            .expect_err("no answer can be read");

        let asked = asked.into_inner().expect("asked lock");
        assert_eq!(asked.len(), 2);
        assert_ne!(asked[0], asked[1], "the retry asks the other node");
        for node in &asked {
            assert!(!address_list.is_banned(node), "{node} is not banned");
        }
    }

    /// A request that also failed in other ways does not end as a configuration error: only
    /// a request whose every attempt was answered at an older protocol version does.
    #[tokio::test]
    async fn should_report_a_spared_answer_as_is_when_other_attempts_failed_otherwise() {
        let address_list = AddressList::default();
        let settings = RequestSettings {
            retries: Some(1),
            ..Default::default()
        };
        let call_count = AtomicUsize::new(0);
        let closure = |_settings: RequestSettings| {
            let count = call_count.fetch_add(1, Ordering::Relaxed);
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner: if count == 0 {
                        Error::StaleNode(StaleNodeError::Height {
                            expected_height: 100,
                            received_height: 50,
                            tolerance_blocks: 1,
                        })
                    } else {
                        Error::StaleNode(StaleNodeError::ProtocolVersion {
                            expected_protocol_version: 14,
                            received_protocol_version: 13,
                        })
                    },
                    retries: 0,
                    address: Some(format!("http://localhost:{}", 1 + count).parse().unwrap()),
                })
            }
        };

        let error = retry(&address_list, settings, closure)
            .await
            .expect_err("no attempt succeeds");

        assert!(
            matches!(
                error.inner,
                Error::StaleNode(StaleNodeError::ProtocolVersion { .. })
            ),
            "{:?}",
            error.inner
        );
        assert_eq!(call_count.load(Ordering::Relaxed), 2);
    }

    fn newer_network_answer() -> Error {
        Error::StaleNode(StaleNodeError::NewerProtocolVersion {
            supported_protocol_version: 15,
            network_protocol_version: 16,
            error: Box::new(drive_proof_verifier::Error::ProtocolError {
                error: "unexpected variant".to_string(),
            }),
        })
    }

    /// An attempt whose lower layer first failed on other nodes, and may have banned them,
    /// did not fail only on answers that spare their node: the request then ends with its
    /// last error as it is, not as a configuration error.
    #[tokio::test]
    async fn should_report_a_spared_answer_as_is_when_its_attempt_failed_on_other_nodes_first() {
        for spared in [newer_network_answer, protocol_version_answer] {
            let address_list = AddressList::default();
            let settings = RequestSettings {
                retries: Some(1),
                ..Default::default()
            };
            let closure = |_settings: RequestSettings| async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner: spared(),
                    // One transport failure on another node before this answer.
                    retries: 1,
                    address: Some("http://localhost:2".parse().unwrap()),
                })
            };

            let error = retry(&address_list, settings, closure)
                .await
                .expect_err("no attempt succeeds");

            assert!(
                matches!(error.inner, Error::StaleNode(_)),
                "{:?}",
                error.inner
            );
        }
    }

    fn protocol_version_answer() -> Error {
        Error::StaleNode(StaleNodeError::ProtocolVersion {
            expected_protocol_version: 14,
            received_protocol_version: 13,
        })
    }

    /// Runs `retry` over attempts that fail with `errors` in turn, each answer from its own node.
    async fn retry_failing_with(errors: Vec<Error>) -> Error {
        let address_list = AddressList::default();
        let settings = RequestSettings {
            retries: Some(5),
            ..Default::default()
        };
        let errors = std::sync::Mutex::new(errors.into_iter().enumerate());
        let closure = |_settings: RequestSettings| {
            let (index, inner) = errors
                .lock()
                .expect("errors lock")
                .next()
                .expect("an error for every attempt");
            async move {
                let address = (!inner.is_no_available_addresses()).then(|| {
                    format!("http://localhost:{}", 1 + index)
                        .parse()
                        .expect("address")
                });
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner,
                    retries: 0,
                    address,
                })
            }
        };

        retry(&address_list, settings, closure)
            .await
            .expect_err("no attempt succeeds")
            .inner
    }

    fn is_wrapped_protocol_version_answer(error: &Error) -> bool {
        matches!(
            error,
            Error::NoAvailableAddressesToRetry(inner)
                if matches!(**inner, Error::StaleNode(StaleNodeError::ProtocolVersion { .. }))
        )
    }

    /// Running out of nodes after attempts that also failed in other ways keeps the
    /// no-addresses wrapper around the last answer, as is: only a request whose every attempt
    /// was answered at an older protocol version ends as a configuration error.
    #[tokio::test]
    async fn should_keep_the_no_addresses_wrapper_when_an_earlier_attempt_failed_otherwise() {
        let error = retry_failing_with(vec![
            Error::StaleNode(StaleNodeError::Height {
                expected_height: 100,
                received_height: 50,
                tolerance_blocks: 1,
            }),
            protocol_version_answer(),
            Error::DapiClientError(DapiClientError::NoAvailableAddresses),
        ])
        .await;

        assert!(is_wrapped_protocol_version_answer(&error), "{error:?}");
    }

    /// The attempt that ran out of nodes after failing on the nodes it reached, at the
    /// transport level, was not answered at an older protocol version either, so the request
    /// does not end as a configuration error.
    #[tokio::test]
    async fn should_keep_the_no_addresses_wrapper_when_the_last_attempt_failed_on_its_nodes() {
        let error = retry_failing_with(vec![
            protocol_version_answer(),
            Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(Box::new(
                rs_dapi_client::transport::TransportError::Grpc(
                    dapi_grpc::tonic::Status::unavailable("node unreachable"),
                ),
            ))),
        ])
        .await;

        assert!(is_wrapped_protocol_version_answer(&error), "{error:?}");
    }

    fn quorum_source_unavailable(address: &rs_dapi_client::Address) -> ExecutionError<Error> {
        ExecutionError {
            possibly_accepted: false,
            inner: Error::ContextProviderError(
                dash_context_provider::ContextProviderError::QuorumSourceUnavailable(
                    "quorum service unreachable".to_string(),
                ),
            ),
            retries: 0,
            address: Some(address.clone()),
        }
    }

    fn two_nodes() -> (
        AddressList,
        rs_dapi_client::Address,
        rs_dapi_client::Address,
    ) {
        let first: rs_dapi_client::Address = "http://127.0.0.1:1".parse().expect("address");
        let second: rs_dapi_client::Address = "http://127.0.0.1:2".parse().expect("address");
        let mut list = AddressList::new();
        list.add(first.clone());
        list.add(second.clone());
        (list, first, second)
    }

    /// When the client's trusted quorum source gave no answer, the client
    /// could not check the response, which says nothing about the node. The
    /// request moves on, because another node may be signed by a quorum the
    /// client already holds, and the node is only stepped over briefly.
    #[tokio::test]
    async fn should_fail_over_when_the_quorum_source_gave_no_answer() {
        let (list, first, second) = two_nodes();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let served = second.clone();
        let failing = first.clone();
        let closure = move |_settings: RequestSettings| {
            let call = counted.fetch_add(1, Ordering::SeqCst);
            let served = served.clone();
            let failing = failing.clone();
            async move {
                if call == 0 {
                    Err(quorum_source_unavailable(&failing))
                } else {
                    Ok(rs_dapi_client::ExecutionResponse {
                        inner: (),
                        retries: 0,
                        address: served,
                    })
                }
            }
        };

        let settings = RequestSettings {
            retries: Some(3),
            ..RequestSettings::default()
        };

        let response = retry(&list, settings, closure)
            .await
            .expect("another node answers");

        assert_eq!(response.address, second);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(
            !list.get_live_addresses().contains(&first),
            "the node that answered is stepped over for a moment"
        );
        let excluded_until = list
            .ban_info()
            .into_iter()
            .find(|info| info.uri == first.uri().to_string())
            .and_then(|info| info.banned_until)
            .expect("the node is excluded for a while");
        assert!(
            excluded_until <= chrono::Utc::now() + chrono::Duration::seconds(2),
            "a short flat exclusion, not the health ladder"
        );
    }

    /// A single-node client must stay usable, and a client that turned
    /// banning off must not have its nodes excluded: the request fails with
    /// the quorum source error instead of failing over.
    #[test_case::test_case(false, None; "single node")]
    #[test_case::test_case(true, Some(false); "banning off")]
    #[tokio::test]
    async fn should_not_fail_over_a_quorum_source_failure_without_an_excludable_node(
        two_nodes_listed: bool,
        ban_failed_address: Option<bool>,
    ) {
        let (list, first, _) = if two_nodes_listed {
            two_nodes()
        } else {
            let first: rs_dapi_client::Address = "http://127.0.0.1:1".parse().expect("address");
            let mut list = AddressList::new();
            list.add(first.clone());
            (list, first.clone(), first)
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let failing = first.clone();
        let closure = move |_settings: RequestSettings| {
            counted.fetch_add(1, Ordering::SeqCst);
            let failing = failing.clone();
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(quorum_source_unavailable(&failing))
            }
        };
        let settings = RequestSettings {
            retries: Some(3),
            ban_failed_address,
            ..RequestSettings::default()
        };

        let error = retry(&list, settings, closure)
            .await
            .expect_err("no node can be stepped over");

        assert!(matches!(
            error.inner,
            Error::ContextProviderError(
                dash_context_provider::ContextProviderError::QuorumSourceUnavailable(_)
            )
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            list.get_live_addresses().contains(&first),
            "no node is excluded"
        );
    }

    /// A wait that timed out is held against its node only when a node has answered since the
    /// last attempt without an answer. A client that has lost its network times out on every
    /// node, and they are only set aside for a few seconds.
    #[tokio::test]
    async fn should_only_set_nodes_aside_when_every_wait_times_out() {
        let mut list = AddressList::new();
        for port in 1..=4 {
            list.add(format!("http://127.0.0.1:{port}").parse().expect("address"));
        }
        let closure = |_settings: RequestSettings| {
            let node = list.get_live_address();
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(match node {
                    Some(node) => ExecutionError {
                        possibly_accepted: false,
                        inner: Error::TimeoutReached(Duration::from_secs(1), "wait".to_string()),
                        retries: 0,
                        address: Some(node),
                    },
                    None => ExecutionError {
                        possibly_accepted: false,
                        inner: Error::DapiClientError(DapiClientError::NoAvailableAddresses),
                        retries: 0,
                        address: None,
                    },
                })
            }
        };
        let settings = RequestSettings {
            retries: Some(10),
            ..RequestSettings::default()
        };

        retry(&list, settings, closure)
            .await
            .expect_err("no node answers in time");

        let bans = list.ban_info();
        let latest = bans
            .iter()
            .filter_map(|info| info.banned_until)
            .max()
            .expect("every node was asked");
        assert_eq!(bans.iter().filter(|info| info.banned).count(), 4);
        assert!(
            latest <= chrono::Utc::now() + chrono::Duration::seconds(5),
            "set aside for seconds, not banned on the ladder: {bans:#?}"
        );
    }

    /// Test that if we get "no available addresses" on the first call (no previous error),
    /// we still return it as-is (not wrapped).
    #[tokio::test]
    async fn test_retry_returns_no_addresses_if_no_previous_error() {
        let address_list = AddressList::default();

        let mut settings = RequestSettings::default();
        settings.retries = Some(5);

        let closure = move |_settings: RequestSettings| async move {
            Err(ExecutionError {
                possibly_accepted: false,
                inner: Error::DapiClientError(DapiClientError::NoAvailableAddresses),
                retries: 0,
                address: None,
            })
        };

        let result: ExecutionResult<(), Error> = retry(&address_list, settings, closure).await;

        let error = result.expect_err("should fail");
        assert!(
            matches!(
                error.inner,
                Error::DapiClientError(DapiClientError::NoAvailableAddresses)
            ),
            "should return 'no available addresses' when there's no previous meaningful error, got: {:?}",
            error.inner
        );
    }
}

#[cfg(test)]
mod submission_history_tests {
    use super::*;
    use rs_dapi_client::ExecutionError;
    use std::future::ready;

    #[tokio::test]
    async fn should_accumulate_delivery_across_outer_retries_and_final_reconstruction() {
        for exhaust_addresses in [false, true] {
            let addresses: AddressList = "http://127.0.0.1:3011,http://127.0.0.1:3012"
                .parse()
                .unwrap();
            let mut calls = 0;
            let result: ExecutionResult<(), Error> = retry(
                &addresses,
                RequestSettings {
                    retries: Some(2),
                    ..Default::default()
                },
                |_| {
                    calls += 1;
                    ready(Err(ExecutionError {
                        possibly_accepted: calls == 1,
                        inner: if calls == 1 {
                            Error::TimeoutReached(Duration::from_millis(1), "lost response".into())
                        } else if exhaust_addresses {
                            Error::DapiClientError(DapiClientError::NoAvailableAddresses)
                        } else {
                            Error::AlreadyExists("state transition already in chain".into())
                        },
                        address: addresses.get_live_addresses().first().cloned(),
                        retries: 0,
                    }))
                },
            )
            .await;
            let error = result.unwrap_err();
            assert!(error.is_possibly_accepted());
            assert_eq!(calls, 2);
            assert!(
                !error.inner.is_state_transition_result_unconfirmed(),
                "retry loop must retain unwrapped cause"
            );
            assert!(error.inner.to_string().contains(if exhaust_addresses {
                "lost response"
            } else {
                "already in chain"
            }));
        }
    }
}

/// A proof signed by a quorum the client has no key for: which nodes are banned for it, and
/// how the request ends.
#[cfg(test)]
mod quorum_without_key_tests {
    use super::*;
    use rs_dapi_client::ExecutionError;

    /// What an answer ends with when it names a quorum this client's quorum source does not
    /// list, as the trusted provider of the mobile and browser SDKs reports it.
    fn names_unlisted_quorum(quorum_hash: [u8; 32]) -> Error {
        Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
            quorum_type: 107,
            quorum_hash,
            core_chain_locked_height: 5232,
            error: ContextProviderError::InvalidQuorum(format!(
                "Quorum not found in cache for hash: {}",
                hex::encode(quorum_hash)
            )),
        })
    }

    fn nodes(count: u16) -> AddressList {
        let mut list = AddressList::new();
        for port in 1..=count {
            list.add(format!("http://127.0.0.1:{port}").parse().expect("address"));
        }
        list
    }

    /// One request whose every attempt is answered by the next live node with `answer`.
    async fn request_answered_with(
        list: &AddressList,
        answer: impl Fn(&rs_dapi_client::Address) -> Result<(), Error>,
        settings: RequestSettings,
    ) -> ExecutionResult<(), Error> {
        let closure = |_settings: RequestSettings| {
            let attempt = match list.get_live_address() {
                Some(node) => match answer(&node) {
                    Ok(()) => Ok(rs_dapi_client::ExecutionResponse {
                        inner: (),
                        retries: 0,
                        address: node,
                    }),
                    Err(inner) => Err(ExecutionError {
                        possibly_accepted: false,
                        inner,
                        retries: 0,
                        address: Some(node),
                    }),
                },
                None => Err(ExecutionError {
                    possibly_accepted: false,
                    inner: Error::DapiClientError(DapiClientError::NoAvailableAddresses),
                    retries: 0,
                    address: None,
                }),
            };
            async move { attempt }
        };
        retry(list, settings, closure).await
    }

    const FIVE_RETRIES: RequestSettings = RequestSettings {
        retries: Some(5),
        ..RequestSettings::default()
    };

    fn banned(list: &AddressList) -> Vec<rs_dapi_client::AddressBanInfo> {
        list.ban_info()
            .into_iter()
            .filter(|ban| ban.banned)
            .collect()
    }

    /// Platform moves to a new quorum, and the client's quorum source does not list it for
    /// some minutes. Every node's proof names that quorum, so every answer fails the same
    /// way. The nodes are honest and are not banned, and the request ends as a failure of
    /// the quorum source, which it is.
    #[tokio::test]
    async fn should_not_ban_nodes_that_name_the_same_unlisted_quorum() {
        let list = nodes(13);
        let quorum = [0x5c; 32];

        for request in 0..3 {
            let error = request_answered_with(
                &list,
                |_node| Err(names_unlisted_quorum(quorum)),
                FIVE_RETRIES,
            )
            .await
            .expect_err("no answer can be verified yet");

            assert!(
                matches!(
                    &error.inner,
                    Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(
                        reason
                    )) if reason.contains(&hex::encode(quorum)) && reason.contains("107")
                ),
                "request {request} ends as a failure of the quorum source: {:?}",
                error.inner
            );
            assert!(!error.can_retry());
            assert_eq!(error.retries, 6, "every attempt is made");
            let bans = list.ban_info();
            assert!(
                bans.iter().all(|ban| !ban.banned && ban.ban_count == 0),
                "request {request} left nodes banned: {bans:#?}"
            );
        }
    }

    /// A request with a single attempt cannot hear a second node, so the first node to name
    /// the quorum is banned as a node that made it up would be. The next request reaches
    /// another node, which names the same quorum, and the ban is taken back.
    #[tokio::test]
    async fn should_take_back_the_ban_of_the_first_node_once_a_second_names_the_same_quorum() {
        let list = nodes(13);
        let quorum = [0x5c; 32];
        let single_attempt = RequestSettings {
            retries: Some(0),
            ..RequestSettings::default()
        };
        let ask = || {
            request_answered_with(
                &list,
                |_node| Err(names_unlisted_quorum(quorum)),
                single_attempt,
            )
        };

        let first = ask().await.expect_err("no answer can be verified yet");
        assert!(
            matches!(first.inner, Error::Proof(_)),
            "one node alone may have made the quorum up: {:?}",
            first.inner
        );
        assert_eq!(banned(&list).len(), 1);

        for _ in 0..12 {
            let later = ask().await.expect_err("no answer can be verified yet");
            assert!(
                later.inner.is_quorum_source_unavailable(),
                "{:?}",
                later.inner
            );
            assert!(banned(&list).is_empty(), "{:#?}", list.ban_info());
        }
    }

    /// A node that names a quorum no other node names is banned as before, the request is
    /// answered by another node, and the liar climbs the ladder when it does it again.
    #[tokio::test]
    async fn should_keep_banning_a_node_that_alone_names_an_unlisted_quorum() {
        let mut list = AddressList::with_settings(Duration::from_millis(50));
        for port in 1..=4 {
            list.add(format!("http://127.0.0.1:{port}").parse().expect("address"));
        }
        let liar = std::sync::Mutex::new(None::<rs_dapi_client::Address>);
        let answer = |node: &rs_dapi_client::Address| {
            let mut liar = liar.lock().expect("liar lock");
            if *liar.get_or_insert_with(|| node.clone()) == *node {
                Err(names_unlisted_quorum([0x99; 32]))
            } else {
                Ok(())
            }
        };

        request_answered_with(&list, answer, FIVE_RETRIES)
            .await
            .expect("an honest node answers");
        let liar_address = liar.lock().expect("liar lock").clone().expect("a liar");
        let bans = banned(&list);
        assert_eq!(bans.len(), 1, "{bans:#?}");
        assert_eq!(bans[0].uri, liar_address.to_string());
        assert_eq!(bans[0].ban_count, 1);
        assert!(bans[0]
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("quorum key unavailable")));

        // Honest answers in between do not clear it, and the ban grows when it lies again.
        let mut asked = 0;
        while list.ban_info().iter().all(|ban| ban.ban_count < 2) {
            tokio::time::sleep(Duration::from_millis(60)).await;
            request_answered_with(&list, answer, FIVE_RETRIES)
                .await
                .expect("an honest node answers");
            asked += 1;
            assert!(asked < 200, "the liar was never asked again");
        }
        let bans = banned(&list);
        assert_eq!(bans.len(), 1, "{bans:#?}");
        assert_eq!(bans[0].uri, liar_address.to_string());
        assert_eq!(bans[0].ban_count, 2);
    }

    /// Two nodes that name different quorums do not agree with each other: both are banned.
    #[tokio::test]
    async fn should_ban_nodes_that_name_different_unlisted_quorums() {
        let list = nodes(3);
        let named = std::sync::Mutex::new(0u8);
        let answer = |_node: &rs_dapi_client::Address| {
            let mut named = named.lock().expect("named lock");
            *named += 1;
            Err(names_unlisted_quorum([*named; 32]))
        };

        let error = request_answered_with(&list, answer, FIVE_RETRIES)
            .await
            .expect_err("no answer verifies");

        assert!(
            matches!(
                &error.inner,
                Error::NoAvailableAddressesToRetry(inner) if matches!(**inner, Error::Proof(_))
            ),
            "{:?}",
            error.inner
        );
        assert_eq!(banned(&list).len(), 3);
    }

    /// The rule looks at the quorum, not at why this client has no key for it: a provider
    /// that follows Core's quorums and has not reached the newest one yet reports the miss in
    /// its own words, and nodes that agree are spared the same way.
    #[tokio::test]
    async fn should_not_ban_nodes_that_name_a_quorum_the_provider_has_not_synced_yet() {
        let list = nodes(5);
        let not_synced = || {
            Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type: 106,
                quorum_hash: [0x42; 32],
                core_chain_locked_height: 900,
                error: ContextProviderError::Generic(
                    "quorum not found in the masternode list".to_string(),
                ),
            })
        };

        let error = request_answered_with(&list, |_node| Err(not_synced()), FIVE_RETRIES)
            .await
            .expect_err("no answer can be verified yet");

        assert!(
            error.inner.is_quorum_source_unavailable(),
            "{:?}",
            error.inner
        );
        assert!(banned(&list).is_empty(), "{:#?}", list.ban_info());
    }

    /// An attempt whose lower layer first failed over a node that gave no answer still ends
    /// with an answer signed by the quorum. The request reports the quorum source as well.
    #[tokio::test]
    async fn should_report_the_quorum_source_after_attempts_that_failed_over_first() {
        let list = nodes(4);
        let closure = |_settings: RequestSettings| {
            let node = list.get_live_address().expect("a live node");
            async move {
                Err::<rs_dapi_client::ExecutionResponse<()>, _>(ExecutionError {
                    possibly_accepted: false,
                    inner: names_unlisted_quorum([0x5c; 32]),
                    // A transport failure on another node before this answer.
                    retries: 1,
                    address: Some(node),
                })
            }
        };

        let error = retry(&list, FIVE_RETRIES, closure)
            .await
            .expect_err("no answer can be verified yet");

        assert!(
            error.inner.is_quorum_source_unavailable(),
            "{:?}",
            error.inner
        );
    }

    /// The request runs out of nodes after answers that named a quorum more than one node
    /// names: other requests banned every node for something else meanwhile. It still
    /// reports the quorum source, not a lack of nodes.
    #[tokio::test]
    async fn should_report_the_quorum_source_when_the_nodes_run_out() {
        let list = nodes(3);
        let answers = std::sync::atomic::AtomicUsize::new(0);
        let answer = |_node: &rs_dapi_client::Address| {
            // While the second node answers, with an answer that corroborates the first,
            // other requests ban every node, the first one included.
            if answers.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                for ban in list.ban_info() {
                    let node: rs_dapi_client::Address = ban.uri.parse().expect("address");
                    list.ban_with_reason(&node, Some("does not answer".to_string()));
                }
            }
            Err(names_unlisted_quorum([0x5c; 32]))
        };

        let error = request_answered_with(&list, answer, FIVE_RETRIES)
            .await
            .expect_err("no answer can be verified yet");

        assert_eq!(answers.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(
            error.inner.is_quorum_source_unavailable(),
            "{:?}",
            error.inner
        );
        assert!(!error.can_retry());
    }

    /// A lone node that names a quorum, then no node left: that node may have made the
    /// quorum up, so the request ends with its failed proof, wrapped as before.
    #[tokio::test]
    async fn should_report_the_failed_proof_when_a_lone_node_runs_the_nodes_out() {
        let list = nodes(1);

        let error = request_answered_with(
            &list,
            |_node| Err(names_unlisted_quorum([0x5c; 32])),
            FIVE_RETRIES,
        )
        .await
        .expect_err("no answer verifies");

        assert!(
            matches!(&error.inner, Error::NoAvailableAddressesToRetry(inner) if matches!(**inner, Error::Proof(_))),
            "{:?}",
            error.inner
        );
    }

    /// Nodes that agree on a quorum of a type that signs Platform blocks on no network are
    /// all banned: honest nodes never send one.
    #[tokio::test]
    async fn should_ban_nodes_that_agree_on_a_quorum_of_another_type() {
        let list = nodes(3);
        let lower_threshold = || {
            Error::Proof(drive_proof_verifier::Error::QuorumKeyUnavailable {
                quorum_type: 1,
                quorum_hash: [0x5c; 32],
                core_chain_locked_height: 5232,
                error: ContextProviderError::InvalidQuorum(
                    "quorum type 1 is not the Platform quorum".to_string(),
                ),
            })
        };

        let error = request_answered_with(&list, |_node| Err(lower_threshold()), FIVE_RETRIES)
            .await
            .expect_err("no answer verifies");

        assert!(
            matches!(&error.inner, Error::NoAvailableAddressesToRetry(inner) if matches!(**inner, Error::Proof(_))),
            "{:?}",
            error.inner
        );
        assert_eq!(banned(&list).len(), 3);
    }

    /// With banning turned off no node is banned for anything, and the request ends with the
    /// error of its last answer as before.
    #[tokio::test]
    async fn should_leave_a_request_that_bans_no_node_as_it_was() {
        let list = nodes(13);
        let settings = RequestSettings {
            ban_failed_address: Some(false),
            ..FIVE_RETRIES
        };

        let error = request_answered_with(
            &list,
            |_node| Err(names_unlisted_quorum([0x5c; 32])),
            settings,
        )
        .await
        .expect_err("no answer can be verified yet");

        assert!(matches!(error.inner, Error::Proof(_)), "{:?}", error.inner);
        assert!(error.can_retry());
        assert!(list.ban_info().iter().all(|ban| ban.ban_count == 0));
    }

    /// A proof that does not verify for any other reason says nothing about a quorum: its
    /// node is banned however many nodes fail the same way.
    #[tokio::test]
    async fn should_keep_banning_every_node_whose_proof_does_not_verify() {
        let list = nodes(3);
        let forged = || {
            Error::Proof(drive_proof_verifier::Error::InvalidSignature {
                error: "signature does not match".to_string(),
            })
        };

        let error = request_answered_with(&list, |_node| Err(forged()), FIVE_RETRIES)
            .await
            .expect_err("no answer verifies");

        assert!(
            matches!(error.inner, Error::NoAvailableAddressesToRetry(_)),
            "{:?}",
            error.inner
        );
        assert_eq!(banned(&list).len(), 3);
    }
}
