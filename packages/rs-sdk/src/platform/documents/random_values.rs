//! Reading the values Platform draws for a document (`sys.random`, protocol version 17).
//!
//! Platform draws them at the start of the block after the one that created the document,
//! from the seed the quorum signs once that block is final. Until then the document lacks
//! them. [`Sdk::wait_for_random_values`] does not wait for that next block: it takes the seed
//! as soon as the quorum has signed it and computes the values itself, both verified.

use crate::platform::{DocumentQuery, Fetch};
use crate::sync::retry;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_block_seed_request::{self, GetBlockSeedRequestV0};
use dapi_grpc::platform::v0::{GetBlockSeedRequest, Proof, ResponseMetadata};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::document::{Document, DocumentV0Getters};
use dpp::prelude::{DataContract, Identifier};
use dpp::ProtocolError;
use drive_proof_verifier::block_seed::{verify_block_seed, BLOCK_SEED_LENGTH};
use rs_dapi_client::transport::sleep;
use rs_dapi_client::RequestSettings;
use rs_dapi_client::{DapiRequest, ExecutionError, ExecutionResponse, InnerInto, IntoInner};
use std::sync::Arc;
use std::time::Duration;

/// How long [`Sdk::wait_for_random_values`] pauses before it asks again. The quorum takes a
/// fraction of a second to sign a seed.
const RETRY_DELAY: Duration = Duration::from_millis(200);

impl Sdk {
    /// Fetch the document `document_id` of the type `document_type_name` in `data_contract`
    /// with the values Platform draws for it, as soon as they can be known.
    ///
    /// Call it once the state transition that creates the document was executed. The document
    /// is proved. While it still waits for its values, they are drawn here from the seed of
    /// the block it was created in, which is checked with the key of the quorum that signed
    /// the document's proof. They are the ones the next block writes.
    ///
    /// With proofs off nothing can check a seed, so the values are those of the next block.
    ///
    /// # Errors
    /// [`Error::TimeoutReached`] if the document, or its values, cannot be read within
    /// `timeout`: it does not exist, for example. Any error of the requests that is not a
    /// node lacking what was asked for.
    pub async fn wait_for_random_values(
        &self,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: Identifier,
        timeout: Duration,
        settings: Option<RequestSettings>,
    ) -> Result<Document, Error> {
        let wait = self.poll_for_random_values(
            data_contract,
            document_type_name,
            document_id,
            settings.unwrap_or_default(),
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

    async fn poll_for_random_values(
        &self,
        data_contract: Arc<DataContract>,
        document_type_name: &str,
        document_id: Identifier,
        settings: RequestSettings,
    ) -> Result<Document, Error> {
        let query = DocumentQuery::new(Arc::clone(&data_contract), document_type_name)?
            .with_document_id(&document_id);
        let document_type = data_contract
            .document_type_for_name(document_type_name)
            .map_err(ProtocolError::from)?;
        loop {
            // A node that is behind may not hold the document yet
            let (document, metadata, proof) =
                Document::fetch_with_metadata_and_proof(self, query.clone(), Some(settings))
                    .await?;
            if let Some(mut document) = document {
                if document_type
                    .pending_random_properties(document.properties())
                    .is_empty()
                {
                    return Ok(document);
                }
                // The values are pending at the height of the proof only in the state the
                // creating block left: the next block starts with drawing them
                if let Some(seed) = self.fetch_block_seed(&proof, &metadata, settings).await? {
                    document_type.draw_pending_random_properties(
                        &mut document,
                        &seed,
                        self.version(),
                    )?;
                    return Ok(document);
                }
            }
            sleep(RETRY_DELAY).await;
        }
    }

    /// Fetch the seed of the block that a verified answer is about, given its `proof` and
    /// `metadata`, and verify it ([`verify_block_seed`]). `None` if the node knows none: the
    /// block has no seed, or the quorum has not signed it yet. Always `None` with proofs off.
    pub async fn fetch_block_seed(
        &self,
        proof: &Proof,
        metadata: &ResponseMetadata,
        settings: RequestSettings,
    ) -> Result<Option<[u8; BLOCK_SEED_LENGTH]>, Error> {
        if !self.prove() {
            return Ok(None);
        }
        let provider = self
            .context_provider()
            .ok_or(drive_proof_verifier::Error::ContextProviderNotSet)?;
        let provider = &provider;
        let request = &GetBlockSeedRequest {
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
                .clone()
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
