//! Macros to delegate TransportRequest and FromProof to an enum wrapper.
//!
//! Two enum wrappers are created using [delegate_enum!](crate::delegate_enum!):
//!
//! * request
//! * response
//!
//! Each of these enums has a variant for each request/response pair. Name of variant in request enum is the same as
//! the name of variant in response.

/// Delegate the execution of a transport request to the appropriate variant of an enum wrapper.
///
/// Given two enums, request and response, that wrap multiple requests/responses for one object type, this macro
/// implements [TransportRequest](rs_dapi_client::transport::TransportRequest) for the request enum and
/// delegates the execution of the transport request to the appropriate variant.
///
/// Each variant in request enum must have a corresponding variant in response enum.
/// Variant names in request and response enums must match.
/// Variants must take exactly one argument that implements
/// [TransportRequest](rs_dapi_client::transport::TransportRequest) (for request) and
/// `TransportResponse` (for response), where for a given variant,
/// response must be the response type of the request variant.
///
/// Macro [delegate_enum!](crate::delegate_enum!) can be used to generate these enums and implement required
/// traits.
#[macro_export]
macro_rules! delegate_transport_request_variant {
    ($request:ty, $response:ty, $($variant:ident),+) => {
        impl $crate::platform::query::WireQuery for $request {
            fn declines_proof(&self) -> bool {
                use $request::*;

                match self {
                    $(
                        $variant(request) => {
                            $crate::platform::query::WireQuery::declines_proof(request)
                        }
                    )*
                }
            }
        }

        impl $crate::platform::dapi::transport::TransportRequest for $request {

            type Client = $crate::platform::dapi::transport::PlatformGrpcClient;

            type Response = $response;

            const SETTINGS_OVERRIDES: $crate::platform::dapi::RequestSettings = $crate::platform::dapi::RequestSettings::default();

            fn method_name(&self) -> &'static str {
                use $request::*;

                match self {
                    $(
                        $variant(request) => request.method_name(),
                    )*
                }
            }

            fn lacks_version(&self) -> bool {
                use $request::*;

                match self {
                    $(
                        $variant(request) => request.lacks_version(),
                    )*
                }
            }

            fn needs_protocol_version(&self) -> Option<u32> {
                use $request::*;

                match self {
                    $(
                        $variant(request) => request.needs_protocol_version(),
                    )*
                }
            }

            fn execute_transport<'c>(
                self,
                client: &'c mut Self::Client,
                settings: &$crate::platform::dapi::transport::AppliedRequestSettings,
            ) -> $crate::platform::dapi::transport::BoxFuture<'c, Result<Self::Response, TransportError>> {
                use futures::FutureExt;
                use $request::*;

                let settings = settings.clone();

                // We need to build new async box because we have to map response to the $response type
                match self {$(
                        $variant(request) => async move {
                            request
                                .execute_transport(client, &settings)
                                .await
                                .map(Into::into)
                        }
                        .boxed(),
                )*}
            }
        }
    }
}

/// Delegate the execution of a [FromProof](drive_proof_verifier::FromProof) trait to an enum supporting multiple variants.
///
/// In order to support multiple request/response types for one object (like, GetIdentityRequest and
/// GetIdentityByFirstPublicKeyHashRequest for Identity), we need to wrap them in an enum and
/// delegate the execution of the transport request to the appropriate variant.
///
/// See [delegate_enum!](crate::delegate_enum!) for more details.
#[macro_export]
macro_rules! delegate_from_proof_variant {
    ($request:ty, $response:ty, $object:ty, $(($variant:ident, $req: ty, $resp: ty)),+) => {
        impl drive_proof_verifier::FromProof<$request> for $object {
            type Request = $request;
            type Response = $response;

            fn check_request(
                request: &Self::Request,
                version: &dpp::version::PlatformVersion,
            ) -> Result<(), drive_proof_verifier::Error> {
                use $request as req;

                match request {$(
                    req::$variant(request) => {
                        <Self as drive_proof_verifier::FromProof<$req>>::check_request(request, version)
                    }
                )*
                }
            }

            fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
                request: I,
                response: O,
                network: dpp::dashcore::Network,
                version: &dpp::version::PlatformVersion,
                provider: &'a dyn dash_context_provider::ContextProvider,
            ) -> Result<(Option<Self>, ResponseMetadata, dapi_grpc::platform::v0::Proof), drive_proof_verifier::Error>
            where
                Self: Sized + 'a,
            {
                use $request as req;
                use $response as resp;

                let request: Self::Request = request.into();
                let response: Self::Response = response.into();

                match request {$(
                    req::$variant(request) => {
                        if let resp::$variant(response) = response {
                            <Self as drive_proof_verifier::FromProof<$req>>::maybe_from_proof_with_metadata(
                                request, response, network, version, provider,
                            )
                        } else {
                            Err(drive_proof_verifier::Error::ResponseDecodeError {
                                error: format!(
                                    "expected {}, got {}",
                                    "GetIdentityResponse",
                                    $crate::platform::delegate::type_name(&response),
                                ),
                            })
                        }
                    }
                )*
                }
            }
        }
    };
}

#[macro_export]
/// Define enums that will wrap multiple requests/responses for one object.
///
/// In order to support multiple request/response types for one object (like, GetIdentityRequest and
/// GetIdentityByPublicKeyHashRequest for Identity), we need to wrap them in an enum and
/// delegate [TransportRequest](rs_dapi_client::transport::TransportRequest)
/// and [FromProof](drive_proof_verifier::FromProof) to the appropriate variant.
///
/// This macro creates enums for requests (`$request`) and responses (`$response`) and variants  (`$variant`) for
/// each request (`$req`) /response (`$resp`) pair. Variant name in request and response enums are the same.
///
/// It also calls [delegate_transport_request_variant!](crate::delegate_transport_request_variant!) and
/// [delegate_from_proof_variant!](crate::delegate_from_proof_variant!) to delegate
/// [TransportRequest](rs_dapi_client::transport::TransportRequest)
/// and [FromProof](drive_proof_verifier::FromProof)
/// traits to the appropriate variant.
macro_rules! delegate_enum {
    ($request:ident, $response:ident, $object:ty, $(($variant:ident, $req: ty, $resp: ty)),+) => {
        /// Wrapper around multiple requests for one object type.
        #[derive(Debug, Clone, derive_more::From, dash_platform_macros::Mockable)]
        #[cfg_attr(feature="mocks", derive(serde::Serialize, serde::Deserialize))]
        #[allow(missing_docs)]
        pub enum $request {
            $(
                $variant($req),
            )+
        }

        /// Wrapper around multiple responses for one object type.
        #[derive(Debug, Clone, Default, derive_more::From, dash_platform_macros::Mockable)]
        #[cfg_attr(feature="mocks", derive(serde::Serialize, serde::Deserialize))]
        #[allow(missing_docs)]
        pub enum $response {
            #[default]
            /// Unknown or unsupported request type.
            ///
            /// Used as default variant for the enum in mocks.
            ///
            /// Can cause panic.
            Unknown,
            $(
                $variant($resp),
            )+
        }

        $crate::delegate_transport_request_variant! {
            $request,
            $response,
            $($variant),+
        }

        $crate::delegate_from_proof_variant! {
            $request,
            $response,
            $object,
            $(($variant,$req,$resp)),+
        }
    };
}
/// Return type name of a variable as a String
pub(crate) fn type_name<T>(_v: &T) -> String {
    std::any::type_name::<T>().to_string()
}

#[cfg(test)]
mod tests {
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_context_provider::ContextProvider;
    use dpp::dashcore::Network;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::{Error, FromProof};

    /// A request whose answer [`Answer`] is verified from.
    #[derive(Debug, Clone)]
    struct Verifiable;

    /// A request no answer to which [`Answer`] can be verified from.
    #[derive(Debug, Clone)]
    struct Unverifiable;

    #[derive(Debug, Clone, Default)]
    struct Response;

    enum Request {
        Verifiable(Verifiable),
        Unverifiable(Unverifiable),
    }

    // The wrapper matches answers by variant; these tests never get as far as an answer.
    #[allow(dead_code)]
    enum Responses {
        Verifiable(Response),
        Unverifiable(Response),
    }

    struct Answer;

    impl FromProof<Verifiable> for Answer {
        type Request = Verifiable;
        type Response = Response;

        fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
            _: I,
            _: O,
            _: Network,
            _: &PlatformVersion,
            _: &'a dyn ContextProvider,
        ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
        where
            Self: Sized + 'a,
        {
            unreachable!("only the check before sending runs")
        }
    }

    impl FromProof<Unverifiable> for Answer {
        type Request = Unverifiable;
        type Response = Response;

        fn check_request(_: &Self::Request, _: &PlatformVersion) -> Result<(), Error> {
            Err(Error::RequestError {
                error: "no answer to this request verifies as an Answer".to_string(),
            })
        }

        fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
            _: I,
            _: O,
            _: Network,
            _: &PlatformVersion,
            _: &'a dyn ContextProvider,
        ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
        where
            Self: Sized + 'a,
        {
            unreachable!("only the check before sending runs")
        }
    }

    crate::delegate_from_proof_variant!(
        Request,
        Responses,
        Answer,
        (Verifiable, Verifiable, Response),
        (Unverifiable, Unverifiable, Response)
    );

    /// A wrapper over several requests is checked before sending as the request it wraps:
    /// otherwise a request its own verifier refuses is sent, and the node that answers it is
    /// held to an answer no node can give.
    #[test]
    fn should_check_a_wrapped_request_before_sending_as_its_own_type_does() {
        let version = PlatformVersion::latest();
        assert!(<Answer as FromProof<Request>>::check_request(
            &Request::Verifiable(Verifiable),
            version
        )
        .is_ok());
        assert!(matches!(
            <Answer as FromProof<Request>>::check_request(
                &Request::Unverifiable(Unverifiable),
                version
            ),
            Err(Error::RequestError { error }) if error.contains("no answer to this request")
        ));
    }
}
