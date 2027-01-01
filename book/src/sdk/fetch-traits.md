# Fetch Traits

Reading data from Dash Platform is the most common SDK operation. You need to look up
an identity by its identifier, retrieve a data contract, query documents, check a
balance. The SDK provides a unified abstraction for all of these: the `Fetch` and
`FetchMany` traits.

This chapter covers how these traits work, how queries are formed, how proofs are
verified, and how different Platform types plug into the system.

## The Problem

Platform stores many different types of data: identities, data contracts, documents,
balances, epoch info, votes, token configurations, and more. Each requires a different
gRPC request, returns a different response, and needs different proof verification
logic.

Without an abstraction, every type would need its own fetch function with duplicated
retry logic, proof parsing, metadata validation, and error handling. The `Fetch` trait
eliminates that duplication.

## The Fetch Trait

`Fetch` is defined in `packages/rs-sdk/src/platform/fetch.rs`:

```rust
#[async_trait::async_trait]
pub trait Fetch
where
    Self: Sized
        + Debug
        + MockResponse
        + FromProof<
            <Self as Fetch>::Request,
            Request = <Self as Fetch>::Request,
            Response = <<Self as Fetch>::Request as DapiRequest>::Response,
        >,
{
    /// The gRPC request type used to fetch this object.
    type Request: TransportRequest
        + Into<<Self as FromProof<<Self as Fetch>::Request>>::Request>;

    /// Fetch a single object from Platform.
    async fn fetch<Q: Query<<Self as Fetch>::Request>>(
        sdk: &Sdk,
        query: Q,
    ) -> Result<Option<Self>, Error> {
        Self::fetch_with_settings(sdk, query, RequestSettings::default()).await
    }

    /// Fetch with metadata (block height, time, etc.)
    async fn fetch_with_metadata<Q: Query<<Self as Fetch>::Request>>(
        sdk: &Sdk,
        query: Q,
        settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata), Error> { /* ... */ }

    /// Fetch with metadata and the raw proof.
    async fn fetch_with_metadata_and_proof<Q: Query<<Self as Fetch>::Request>>(
        sdk: &Sdk,
        query: Q,
        settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error> { /* ... */ }

    /// Fetch with custom request settings.
    async fn fetch_with_settings<Q: Query<<Self as Fetch>::Request>>(
        sdk: &Sdk,
        query: Q,
        settings: RequestSettings,
    ) -> Result<Option<Self>, Error> { /* ... */ }

    /// Convenience: fetch by identifier.
    async fn fetch_by_identifier(
        sdk: &Sdk,
        id: Identifier,
    ) -> Result<Option<Self>, Error>
    where
        Identifier: Query<<Self as Fetch>::Request>,
    {
        Self::fetch(sdk, id).await
    }
}
```

### The Key Insight: `Option` Semantics

Notice the return type: `Result<Option<Self>, Error>`.

- `Ok(Some(item))` -- the object was found and verified.
- `Ok(None)` -- the object was *proven to not exist*. This is not an error; it is a
  cryptographic proof of absence.
- `Err(error)` -- something went wrong (network failure, proof verification failed, etc.)

This design means "not found" is a normal, expected outcome. Code that uses `Fetch`
does not need to handle "not found" as an error case.

### Usage

```rust
use dash_sdk::platform::{Fetch, Identifier, Identity};

// Fetch an identity
let identity = Identity::fetch(&sdk, some_identifier).await?;

match identity {
    Some(id) => println!("Found identity with balance: {}", id.balance()),
    None => println!("Identity does not exist"),
}
```

## Implementing Fetch for a Type

For most types, implementing `Fetch` is a one-liner:

```rust
impl Fetch for Identity {
    type Request = IdentityRequest;
}

impl Fetch for dpp::prelude::DataContract {
    type Request = platform_proto::GetDataContractRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityBalance {
    type Request = platform_proto::GetIdentityBalanceRequest;
}

impl Fetch for drive_proof_verifier::types::IdentityNonceFetcher {
    type Request = platform_proto::GetIdentityNonceRequest;
}

impl Fetch for ExtendedEpochInfo {
    type Request = platform_proto::GetEpochsInfoRequest;
}

impl Fetch for Vote {
    type Request = platform_proto::GetContestedResourceIdentityVotesRequest;
}

impl Fetch for drive_proof_verifier::types::TotalCreditsInPlatform {
    type Request = platform_proto::GetTotalCreditsInPlatformRequest;
}
```

The `type Request` associates each fetchable type with its gRPC request message.
The default method implementations handle everything else -- sending the request,
parsing the proof, verifying metadata. All you need to provide is the request type.

### Answers Read with a Contract the Client Does Not Hold

Some answers can be verified only with a data contract that the query does not carry: the
contest reads (`ContestedResource`, `ContenderWithSerializedDocument`, `Voter`,
`ResourceVoteWithCount`, `Vote`), a document's history, a page of a private document type, and
the result of a state transition on a contract. The verifier takes it from the context provider.

When the provider holds no such contract, no node is at fault and no other node can help. The
verifier reports `ContextProviderError::DataContractsNotHeld`, which bans no node. The SDK then
fetches the contract, gives it to the provider, and verifies the answer it already has, so the
caller needs no preparing step and the node that answered is still judged for its answer. What
the caller can still see:

- `Error::MissingDependency("data contract", id)`: the network proves that it has no such
  contract. A node asked about a contest of a contract that does not exist usually refuses the
  request itself (an `INVALID_ARGUMENT` status), and the SDK returns that refusal.
- `Error::ContextProviderError(DataContractsNotHeld { contract_ids })`: the provider does not
  keep the contracts it is given (`ContextProvider::register_data_contract` does nothing by
  default).
- the error of the contract's own fetch, when that failed.

A verifier may report the gap only for a contract the request names, or, for one the answer
names (the votes of an identity), after it verified the answer's signature. Otherwise a node
could name a contract that does not exist and have a bad answer taken for the client's gap.

### Documents and an Out-of-Date Contract

Documents depend on a data contract for deserialization, and the query carries the one the
caller holds. A contract update can add properties to a document type, and a document stored
after it in serialization version 3 (from protocol version 14) cannot be read with the contract
from before: the SDK refuses it rather than drop the properties it does not know.

Every honest node proves the same document, so this is not the node's fault. Once the proof and
its quorum signature are verified and the answer is shown fresh, the request fails with
`Error::StaleDataContract`, which names the contract. No other node is asked and none is banned.
The SDK does not fetch the contract by itself: fetch it again, then repeat the request with it.

```rust
match Document::fetch_many(&sdk, query.clone()).await {
    Err(Error::StaleDataContract { contract_id }) => {
        let contract = DataContract::fetch(&sdk, contract_id).await?;
        // build the query again with this contract
    }
    result => { /* ... */ }
}
```

A member added inside an object property is not caught this way. The document is read without
that member, and no error is raised. To notice it, compare the document's `contract_version()`,
the version of the contract it was written under, with the version of the contract you hold.

A document in an answer whose signature does not verify proves nothing about the contract: a
node may have made it up. That answer stays a proof error, and its node is banned.

## The Query Trait

`Query` converts user-friendly search criteria into gRPC request messages:

```rust
pub trait Query<T: Mockable>: Send + Debug + Clone {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<T, Error>;

    /// The protocol version every node serves the request from; see step 2 below.
    fn protocol_requirement(
        &self,
        settings: &QuerySettings<'_>,
    ) -> Result<Option<ProtocolRequirement>, Error>
    where
        T: TransportRequest,
    { /* reads TransportRequest::needs_protocol_version */ }
}
```

Wire requests opt into `WireQuery` and serve as queries for themselves.
`GetDocumentsRequest` does not: a document request is fetched with a `DocumentQuery`, whose
features decide which networks serve it.

```rust
impl<T> Query<T> for T
where
    T: TransportRequest + WireQuery + Sized + Send + Sync + Clone + Debug,
    T::Response: Send + Sync + Debug,
{
    fn query(&self, _settings: &QuerySettings<'_>) -> Result<T, Error> {
        Ok(self.clone())
    }
}
```

Proof-only query builders return `Error::Config` for unsupported proof modes before
transport. Raw wire requests keep the proof mode encoded in the request; normal
`Fetch` still requires a proof response, while `FetchUnproved` parses raw responses.

But you can also implement `Query` for more ergonomic types. For example, `Identifier`
implements `Query<GetIdentityRequest>`, so you can write:

```rust
let identity = Identity::fetch(&sdk, my_identifier).await?;
```

Instead of manually constructing a `GetIdentityRequest` proto message.

## The FromProof Trait

Every `Fetch` implementation requires that the fetched type implements `FromProof`.
This trait, defined in `packages/rs-drive-proof-verifier/src/proof.rs`, verifies the
cryptographic proof returned by the Platform node:

```rust
pub trait FromProof<Req> {
    type Request;
    type Response;

    /// Parse and verify the proof, returning the requested object.
    ///
    /// Returns:
    /// - Ok(Some(object, metadata)) when found
    /// - Ok(None) when proven to not exist
    /// - Err when verification fails
    fn maybe_from_proof_with_metadata(
        request: Self::Request,
        response: Self::Response,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &impl ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized;
}
```

The chain is: `Query` produces a request -> DAPI returns a response with a proof ->
`FromProof` verifies the proof and extracts the object. Every step is type-safe and
generic over the specific Platform type being fetched.

## FetchMany: Retrieving Collections

`FetchMany` extends the pattern to collections:

```rust
pub trait FetchMany<K: Ord, O: FromIterator<(K, Option<Self>)>>
where
    Self: Sized,
    O: MockResponse
        + FromProof<Self::Request, ...>
        + Send
        + Default,
{
    type Request: TransportRequest;

    async fn fetch_many<Q: Query<Self::Request>>(
        sdk: &Sdk,
        query: Q,
    ) -> Result<O, Error> { /* ... */ }

    // ... with_settings, with_metadata, with_limit variants
}
```

The `O` type parameter is the output collection type. It must implement
`FromIterator<(K, Option<Self>)>` -- a collection of key-value pairs where the value
might be `None` (proven absent). This handles queries like "fetch documents matching
these criteria" where some requested items might not exist.

## The Internal Fetch Pipeline

When you call `Identity::fetch(&sdk, id)`, here is what happens:

1. **Query conversion**: `id.query(true)` produces a `GetIdentityRequest` with proofs
   enabled.

2. **Protocol version check**: a request that only newer nodes serve
   (`Query::protocol_requirement`: what the request declares, or what a document query's
   features need) is refused with `Error::ProtocolVersionNotActive` until a verified answer
   shows the network runs that version, asking the network for it first when it may have
   moved. Nothing is sent and no node is banned. See [Protocol Versions in the
   SDK](protocol-versions.md).
   Asking may raise the SDK's version, so the request is then encoded again with it.
   `FromProof::check_request` then checks the request at the version it is encoded
   with, and refuses one that no node serves or that the output type cannot be verified
   from, with `Error::InvalidRequest`: nothing is sent and no node is banned.

3. **Request execution with retry**: The SDK sends the request to a DAPI node,
   with automatic retry logic:

   ```rust
   let fut = |settings: RequestSettings| async move {
       let response = request.clone().execute(sdk, settings).await?;
       let (object, metadata, proof) = sdk
           .parse_proof_with_metadata_and_proof(request, response)
           .await?;
       Ok((object, metadata, proof))
   };

   retry(sdk.address_list(), settings, fut).await
   ```

4. **Proof verification**: `parse_proof_with_metadata_and_proof` calls
   `FromProof::maybe_from_proof_with_metadata`, which verifies the GroveDB proof
   against quorum signatures.

   Document queries (documents, counts, sums, averages and their split forms,
   ranked, having, composite and chained queries) are rebuilt with the rules of
   the protocol version they are verified with, so an answer signed at an older
   protocol version than the SDK's is not verified with them. Once a verified
   answer has shown the network running the SDK's protocol version, an answer
   from a node still on an older version fails with a retryable proof error: the
   request moves to another node, and the node behind is banned. Until then such
   an answer also moves the request to another node but bans no node, since the
   SDK may be set to a newer protocol version than its network runs; a query whose
   every attempt ends this way fails with `Error::Config`. An answer outside the
   height or time tolerance still fails as stale, and its node is banned.

   A verified answer whose result cannot be returned as the output type, such as
   several documents for a `Document::fetch` or a sum that does not fit in `i64`,
   is the same from every honest node at that height. Once its metadata is shown
   fresh, the request fails with `Error::InvalidRequest`, without trying another
   node or banning this one. A verified document that the caller's contract is too
   old to read fails the same way, with `Error::StaleDataContract`.

5. **Metadata validation**: The SDK checks that the response metadata (height, time)
   is fresh enough based on the configured tolerances. An answer to a request that needs a
   protocol version, signed below it, comes from a node behind the network's upgrade
   (`StaleNodeError::BehindProtocolUpgrade`): the node is banned and the request is
   retried elsewhere.

6. **Result return**: The verified object (or `None`) is returned to the caller.

## Rules

**Do:**

- Use `Fetch::fetch()` for single-object lookups by identifier.
- Use `FetchMany::fetch_many()` for queries that return collections.
- Handle `Ok(None)` as a normal case -- it means the object does not exist, proven
  cryptographically.
- Implement `Fetch` for new types by specifying just `type Request`.
- Override `fetch_with_metadata_and_proof` only when you need custom logic.
- On `Error::StaleDataContract`, fetch the contract again before repeating the request.

**Don't:**

- Treat `Ok(None)` as an error -- "not found" is a valid, proven result.
- Bypass the `Fetch` trait to make raw gRPC calls -- you would skip proof verification.
- Forget to implement `FromProof` for new fetchable types -- without it, proofs
  cannot be verified.
- Disable proofs in production -- `query(prove: false)` is not supported and will panic.
- Implement `Query` conversions that lose information -- the query must fully
  specify what to fetch.
