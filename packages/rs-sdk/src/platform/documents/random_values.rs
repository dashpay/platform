//! Reading the values Platform draws for a document (`sys.random`, protocol version 17).
//!
//! Platform draws them at the start of the block after the one that created the document,
//! from the seed the quorum signs once that block is final. Until then the document lacks
//! them. [`Sdk::wait_for_random_values`] does not wait for that next block: it takes the seed
//! as soon as the quorum has signed it and computes the values itself, both verified.
//!
//! Such early values hold once the next block is committed: Platform writes them then, and
//! where it cannot, the document stays without them.

use crate::platform::{DocumentQuery, Fetch};
use crate::sync::retry;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_block_seed_request::{self, GetBlockSeedRequestV0};
use dapi_grpc::platform::v0::{GetBlockSeedRequest, Proof, ResponseMetadata};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0Getters};
use dpp::prelude::{DataContract, Identifier};
use dpp::ProtocolError;
use drive_proof_verifier::block_seed::{
    block_seed_platform_version, verify_block_seed, BLOCK_SEED_LENGTH,
};
use rs_dapi_client::transport::sleep;
use rs_dapi_client::RequestSettings;
use rs_dapi_client::{DapiRequest, ExecutionError, ExecutionResponse, InnerInto, IntoInner};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// How long [`Sdk::wait_for_random_values`] pauses at first before it asks again. The quorum
/// takes a fraction of a second to sign a seed.
const MIN_RETRY_DELAY: Duration = Duration::from_millis(200);

/// How long it pauses at most. What takes many seconds is not about to change.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);

impl Sdk {
    /// Fetch the document `document_id` of the type `document_type_name` in `data_contract`
    /// with the values Platform draws for it, as soon as they can be known.
    ///
    /// Call it as soon as the state transition that creates the document was executed. Called
    /// later for a document that lost its values, it can only tell if the document says when it
    /// was created (`$createdAt` or `$createdAtBlockHeight`), and may otherwise take the seed of
    /// another block for its own.
    ///
    /// The document is proved. While it still waits for its values, they are drawn here from the
    /// seed of the block it was created in, which is checked with the key of the quorum that
    /// signed the document's proof. If no node gives the seed, the values are read once the next
    /// block has written them.
    ///
    /// Values drawn here are early: they hold once the next block is committed, which writes
    /// the same ones into the document, or none at all where it cannot. Do not present them as
    /// final before that. Fetch the document again once that block is there and compare it
    /// ([`Sdk::fetch_document_with_pending_random_values`] tells whether it still waits).
    ///
    /// # Errors
    /// [`Error::RandomValuesNotWritten`] if the document still waits in a state later than that
    /// of the block that created it: it lost its values.
    ///
    /// [`Error::Config`] if the document still waits for its values and its block ran at a
    /// protocol version newer than this build knows, whose seeds it cannot verify. Fetch the
    /// document again after the next block, or update the SDK.
    ///
    /// [`Error::TimeoutReached`] if the document, or its values, cannot be read within
    /// `timeout`: it does not exist, for example. Any error of reading the document.
    pub async fn wait_for_random_values(
        &self,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: Identifier,
        timeout: Duration,
        settings: Option<RequestSettings>,
    ) -> Result<Document, Error> {
        let settings = settings.unwrap_or_default();
        let query = &DocumentQuery::new(Arc::clone(&data_contract), document_type_name)?
            .with_document_id(&document_id);
        let document_type = data_contract
            .document_type_for_name(document_type_name)
            .map_err(ProtocolError::from)?;
        let wait = poll_for_random_values(
            document_type,
            move || Document::fetch_with_metadata_and_proof(self, query.clone(), Some(settings)),
            move |proof, metadata| async move {
                self.fetch_block_seed(&proof, &metadata, settings).await
            },
        );
        let expired = sleep(timeout);
        futures::pin_mut!(wait, expired);
        match futures::future::select(wait, expired).await {
            futures::future::Either::Left((result, _)) => result,
            futures::future::Either::Right(_) => Err(Error::TimeoutReached(
                timeout,
                format!("waiting for the random values of document {document_id}"),
            )),
        }
    }

    /// Fetch the document `document_id` of the type `document_type_name` in `data_contract`
    /// together with the names of its properties whose values Platform still has to draw.
    /// `None` if it does not exist.
    ///
    /// The document lacks these properties. The block after the one that created it writes
    /// them; one that lacks them later has lost them. [`Sdk::wait_for_random_values`] gives them
    /// earlier.
    pub async fn fetch_document_with_pending_random_values(
        &self,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: Identifier,
        settings: Option<RequestSettings>,
    ) -> Result<Option<(Document, Vec<String>)>, Error> {
        let query = DocumentQuery::new(Arc::clone(&data_contract), document_type_name)?
            .with_document_id(&document_id);
        let document_type = data_contract
            .document_type_for_name(document_type_name)
            .map_err(ProtocolError::from)?;
        let (document, _) = Document::fetch_with_metadata(self, query, settings).await?;
        Ok(document.map(|document| {
            let pending = document_type.pending_random_properties(document.properties());
            let pending = pending.into_iter().map(String::from).collect();
            (document, pending)
        }))
    }

    /// Fetch the seed of the block that a verified answer is about, given its `proof` and
    /// `metadata`, and verify it ([`verify_block_seed`]). `None` if the node knows none: the
    /// block has no seed, or the quorum has not signed it yet. The caller must have verified
    /// the answer: the seed is checked against what these two say.
    pub(crate) async fn fetch_block_seed(
        &self,
        proof: &Proof,
        metadata: &ResponseMetadata,
        settings: RequestSettings,
    ) -> Result<Option<[u8; BLOCK_SEED_LENGTH]>, Error> {
        let provider = self
            .context_provider()
            .ok_or(drive_proof_verifier::Error::ContextProviderNotSet)?;
        let provider = &provider;
        let request = GetBlockSeedRequest {
            version: Some(get_block_seed_request::Version::V0(GetBlockSeedRequestV0 {
                height: metadata.height,
            })),
        };
        let fetch = move |local_settings: RequestSettings| async move {
            let ExecutionResponse {
                inner: response,
                address,
                retries,
            } = request
                .execute(self, local_settings)
                .await
                .map_err(|error| error.inner_into())?;
            // A seed that does not verify is the node's fault, so another one is asked
            let seed =
                verify_block_seed(&response, proof, metadata, provider).map_err(|error| {
                    ExecutionError {
                        possibly_accepted: false,
                        inner: Error::from(error),
                        address: Some(address.clone()),
                        retries,
                    }
                })?;
            Ok(ExecutionResponse {
                inner: seed,
                address,
                retries,
            })
        };
        let settings = self.dapi_client_settings.override_by(settings);
        match retry(self.address_list(), settings, fetch)
            .await
            .into_inner()
        {
            Ok(seed) => Ok(Some(seed)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Reads a document until its values are known: `read_document` gives it as the latest state
/// holds it, `read_seed` the verified seed of the block that state is of.
async fn poll_for_random_values<D, S>(
    document_type: DocumentTypeRef<'_>,
    read_document: impl Fn() -> D,
    read_seed: impl Fn(Proof, ResponseMetadata) -> S,
) -> Result<Document, Error>
where
    D: Future<Output = Result<(Option<Document>, ResponseMetadata, Proof), Error>>,
    S: Future<Output = Result<Option<[u8; BLOCK_SEED_LENGTH]>, Error>>,
{
    let mut delay = MIN_RETRY_DELAY;
    let mut waited_at = None;
    loop {
        // A node that is behind may not hold the document yet
        if let (Some(document), metadata, proof) = read_document().await? {
            if document_type
                .pending_random_properties(document.properties())
                .is_empty()
            {
                return Ok(document);
            }
            // A document waits only in the state the block that created it left: the next one
            // starts with drawing its values. One that waits later has lost them, and no other
            // block's seed may be taken for its own
            let first_waited_at = *waited_at.get_or_insert(metadata.height);
            if first_waited_at != metadata.height || created_before(&document, &metadata) {
                return Err(Error::RandomValuesNotWritten(document.id()));
            }
            // They are drawn at the version of the creating block. No node is asked for a seed
            // at a version this build does not know: it would be blamed for an answer nobody
            // here can judge
            let platform_version = block_seed_platform_version(&metadata)?;
            match read_seed(proof, metadata).await {
                Ok(Some(seed)) => {
                    let mut drawn = document;
                    document_type.draw_pending_random_properties(
                        &mut drawn,
                        &seed,
                        platform_version,
                    )?;
                    return Ok(drawn);
                }
                Ok(None) => {}
                // The next block writes the values without anybody's help
                Err(error) => tracing::debug!(%error, "cannot read the seed of the block"),
            }
        }
        sleep(delay).await;
        delay = (delay * 5 / 4).min(MAX_RETRY_DELAY);
    }
}

/// Whether the block that created `document` came before the one whose state `metadata` is
/// about, as far as the document says when it was created.
fn created_before(document: &Document, metadata: &ResponseMetadata) -> bool {
    document
        .created_at_block_height()
        .is_some_and(|height| height < metadata.height)
        || document
            .created_at()
            .is_some_and(|time_ms| time_ms < metadata.time_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::document::DocumentV0;
    use dpp::platform_value::{platform_value, Value};
    use dpp::version::PlatformVersion;
    use rs_dapi_client::CanRetry;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};

    const SEED: [u8; BLOCK_SEED_LENGTH] = [7; BLOCK_SEED_LENGTH];

    fn contract() -> DataContract {
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from([1; 32]),
                "version": 1u32,
                "documentSchemas": { "card": {
                    "type": "object",
                    "properties": { "rarity": {
                        "type": "u8", "minimum": 1, "maximum": 100, "position": 0,
                        "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                    } },
                    "additionalProperties": false
                } }
            }),
            false,
            PlatformVersion::latest(),
        )
        .expect("the contract")
    }

    fn card(rarity: Option<u8>) -> Document {
        let properties = rarity.map(|rarity| ("rarity".to_string(), Value::U8(rarity)));
        Document::V0(DocumentV0 {
            id: Identifier::from([3; 32]),
            properties: BTreeMap::from_iter(properties),
            ..Default::default()
        })
    }

    /// Polls nodes that answer with `documents` and `seeds` in turn, at `protocol_version`.
    /// Returns the rarity, how many answers of each kind are left, and the time it took.
    async fn poll(
        protocol_version: u32,
        documents: Vec<Result<Option<Document>, Error>>,
        seeds: Vec<Result<Option<[u8; BLOCK_SEED_LENGTH]>, Error>>,
    ) -> (Result<Option<u8>, Error>, (usize, usize), Duration) {
        let documents = documents.into_iter().map(|read| (1, read)).collect();
        poll_at(protocol_version, documents, seeds).await
    }

    /// [`poll`], with the height of the state each document is read in. A block takes a second.
    async fn poll_at(
        protocol_version: u32,
        documents: Vec<(u64, Result<Option<Document>, Error>)>,
        seeds: Vec<Result<Option<[u8; BLOCK_SEED_LENGTH]>, Error>>,
    ) -> (Result<Option<u8>, Error>, (usize, usize), Duration) {
        let contract = contract();
        let document_type = contract.document_type_for_name("card").expect("the type");
        let documents = RefCell::new(VecDeque::from(documents));
        let seeds = RefCell::new(VecDeque::from(seeds));
        let started = tokio::time::Instant::now();
        let document = poll_for_random_values(
            document_type,
            || {
                let (height, answer) = documents.borrow_mut().pop_front().expect("one more read");
                let metadata = ResponseMetadata {
                    protocol_version,
                    height,
                    time_ms: height * 1_000,
                    ..Default::default()
                };
                std::future::ready(answer.map(|document| (document, metadata, Proof::default())))
            },
            |_, _| {
                let answer = seeds.borrow_mut().pop_front();
                std::future::ready(answer.expect("one more seed request"))
            },
        )
        .await;
        let rarity = document.map(|document| {
            let rarity = document.properties().get("rarity");
            rarity.map(|rarity| rarity.to_integer().expect("a number"))
        });
        let left = (documents.borrow().len(), seeds.borrow().len());
        (rarity, left, started.elapsed())
    }

    fn drawn_early() -> Option<u8> {
        let contract = contract();
        let document_type = contract.document_type_for_name("card").expect("the type");
        let mut drawn = card(None);
        document_type
            .draw_pending_random_properties(
                &mut drawn,
                &SEED,
                PlatformVersion::get(17).expect("a version"),
            )
            .expect("the draw");
        let rarity = drawn.properties().get("rarity").expect("a rarity");
        Some(rarity.to_integer().expect("a number"))
    }

    #[tokio::test(start_paused = true)]
    async fn should_draw_as_soon_as_the_seed_is_known() {
        // A node that is behind lacks the document, and the quorum still signs
        let (rarity, left, took) = poll(
            17,
            vec![Ok(None), Ok(Some(card(None))), Ok(Some(card(None)))],
            vec![Ok(None), Ok(Some(SEED))],
        )
        .await;
        assert_eq!(rarity.expect("the document"), drawn_early());
        assert_eq!(left, (0, 0));
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn should_take_the_values_the_next_block_wrote() {
        let (rarity, left, _) = poll(17, vec![Ok(Some(card(Some(42))))], vec![]).await;
        assert_eq!(rarity.expect("the document"), Some(42));
        assert_eq!(left, (0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn should_wait_for_the_next_block_when_no_node_gives_the_seed() {
        let (rarity, left, _) = poll(
            17,
            vec![Ok(Some(card(None))), Ok(Some(card(Some(42))))],
            vec![Err(Error::Generic("no node answers".to_string()))],
        )
        .await;
        assert_eq!(rarity.expect("the document"), Some(42));
        assert_eq!(left, (0, 0));
    }

    /// The next block could not write the values. No seed is taken for them then, neither where
    /// the document was seen waiting earlier nor where it says when it was created.
    #[tokio::test(start_paused = true)]
    async fn should_stop_waiting_for_values_that_were_not_written() {
        let created = |height: Option<u64>, time_ms: Option<u64>| {
            let Document::V0(mut document) = card(None);
            document.created_at_block_height = height;
            document.created_at = time_ms;
            Document::V0(document)
        };
        for (documents, asked) in [
            (
                vec![(4, Ok(Some(card(None)))), (5, Ok(Some(card(None))))],
                1,
            ),
            (vec![(5, Ok(Some(created(Some(4), None))))], 0),
            (vec![(5, Ok(Some(created(None, Some(4_000)))))], 0),
        ] {
            let (rarity, left, took) = poll_at(17, documents, vec![Ok(None), Ok(Some(SEED))]).await;
            let error = rarity.expect_err("the values are lost");
            assert!(
                matches!(&error, Error::RandomValuesNotWritten(id) if *id == card(None).id()),
                "{error}"
            );
            assert!(!error.can_retry());
            assert_eq!(left, (0, 2 - asked));
            assert!(took < Duration::from_secs(1), "{took:?}");
        }

        // In the state of the block that created it, it waits
        let document = created(Some(5), Some(5_000));
        let (rarity, _, _) = poll_at(17, vec![(5, Ok(Some(document)))], vec![Ok(Some(SEED))]).await;
        assert_eq!(rarity.expect("the document"), drawn_early());
    }

    /// A later version may tie a seed to its block in another way. No node is asked for one,
    /// so none is banned for an answer that is right there.
    #[tokio::test(start_paused = true)]
    async fn should_not_ask_for_a_seed_at_a_protocol_version_it_does_not_know() {
        let unknown = PlatformVersion::latest().protocol_version + 1;
        let (rarity, left, _) =
            poll(unknown, vec![Ok(Some(card(None)))], vec![Ok(Some(SEED))]).await;
        let error = rarity.expect_err("an unknown version");
        assert_eq!(left, (0, 1), "no seed is asked for");
        assert!(!error.can_retry());
        assert!(
            matches!(&error, Error::Config(text)
                if text.contains("not supported at this protocol version")),
            "{error}"
        );

        // Values that are written need no seed
        let (rarity, _, _) = poll(unknown, vec![Ok(Some(card(Some(42))))], vec![]).await;
        assert_eq!(rarity.expect("the document"), Some(42));
    }

    #[tokio::test(start_paused = true)]
    async fn should_ask_less_often_the_longer_it_takes() {
        let mut documents: Vec<_> = (0..40).map(|_| Ok(None)).collect();
        documents.push(Ok(Some(card(Some(42)))));
        let (_, _, took) = poll(17, documents, vec![]).await;
        assert!(took > Duration::from_secs(60), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn should_report_that_the_document_cannot_be_read() {
        let failure = Error::Generic("no node answers".to_string());
        let (rarity, _, _) = poll(17, vec![Err(failure)], vec![]).await;
        rarity.expect_err("the error of the read");
    }

    /// `retry` asks another node, and bans this one, only for an error that can be retried.
    #[test]
    fn should_blame_the_node_only_for_a_seed_this_build_can_judge() {
        use drive_proof_verifier::Error as VerifierError;
        for (error, blames) in [
            (
                VerifierError::InvalidSignature {
                    error: "not the seed".to_string(),
                },
                true,
            ),
            (
                VerifierError::ResponseDecodeError {
                    error: "the seed of another block".to_string(),
                },
                true,
            ),
            (
                VerifierError::BlockSeedNotSupported {
                    block: 18,
                    supported: 17,
                },
                false,
            ),
        ] {
            let error = Error::from(error);
            assert_eq!(error.can_retry(), blames, "{error}");
        }
    }
}
