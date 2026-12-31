//! `getOwnerTransactionsInBlock`: the state transitions one owner has in a block.
//!
//! Drive keeps no record of which transitions a block held, so the answer comes from
//! the block Tenderdash stored. A client trusts the node it asks unless it sets `prove`.

use dapi_grpc::platform::v0::get_owner_transactions_in_block_response::get_owner_transactions_in_block_response_v0::OwnerTransaction;
use dapi_grpc::platform::v0::get_owner_transactions_in_block_response::{
    self, GetOwnerTransactionsInBlockResponseV0,
};
use dapi_grpc::platform::v0::{
    GetOwnerTransactionsInBlockRequest, GetOwnerTransactionsInBlockResponse,
    get_owner_transactions_in_block_request,
};
use dapi_grpc::tonic::{Request, Response};
use dpp::platform_value::Identifier;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::transaction_hash;
use std::sync::Arc;

use super::block_proof::{build_block_proof, transaction_proofs};
use super::error_mapping::base64_decode;
use super::get_blocks::{MAX_RESPONSE_BYTES, held_block_results};
use crate::cache::make_cache_key;
use crate::clients::tenderdash_client::{
    BlockId, BlockTxResult, MAX_TENDERDASH_HEIGHT, ResultCommit, TenderdashClient,
};
use crate::error::{DAPIResult, DapiError};
use crate::services::platform_service::{PlatformServiceImpl, run_holding_permit};

impl PlatformServiceImpl {
    /// Read the block at the requested height from Tenderdash and return the state
    /// transitions of the requested owner, each with the result of its execution.
    pub(super) async fn get_owner_transactions_in_block_impl(
        &self,
        request: Request<GetOwnerTransactionsInBlockRequest>,
    ) -> DAPIResult<Response<GetOwnerTransactionsInBlockResponse>> {
        let request = request.into_inner();
        let (height, owner_id, prove) = parse_request(&request)?;

        let key = make_cache_key("get_owner_transactions_in_block", &request);
        if let Some(cached) = self.platform_cache.get(&key) {
            return Ok(Response::new(cached));
        }
        let generation = self.platform_cache.generation();

        let permit = self
            .get_owner_transactions_permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                DapiError::ResourceExhausted(
                    "too many getOwnerTransactionsInBlock requests in progress".to_string(),
                )
            })?;
        let tenderdash_client = Arc::clone(&self.tenderdash_client);
        let cache = self.platform_cache.clone();

        let response = run_holding_permit(permit, async move {
            let response =
                read_owner_transactions(&tenderdash_client, height, owner_id, prove).await?;
            cache.put_from_generation(
                key,
                &response,
                dapi_grpc::Message::encoded_len(&response),
                generation,
            );
            Ok(response)
        })
        .await?;

        Ok(Response::new(response))
    }
}

/// Read the block from Tenderdash and build the answer for one owner.
async fn read_owner_transactions(
    tenderdash_client: &TenderdashClient,
    height: u64,
    owner_id: Identifier,
    prove: bool,
) -> DAPIResult<GetOwnerTransactionsInBlockResponse> {
    let result = tenderdash_client.block(height).await?;
    let block_id = result.block_id;
    let block = result
        .block
        .ok_or_else(|| DapiError::NotFound(format!("no block at height {height}")))?;
    let platform_version = block_platform_version(block.header.version.app, height)?;
    let (block_txs, owned) =
        select_owned_transactions_blocking(block.data.txs, owner_id, platform_version).await?;
    // Most blocks hold nothing of a given owner, so the results are read only when needed
    let results = if owned.is_empty() {
        Vec::new()
    } else {
        held_block_results(height, tenderdash_client.block_results(height).await)?
    };
    let proof_source = if prove {
        let commit = tenderdash_client.commit(height).await?;
        let quorum_type = tenderdash_client.validator_quorum_type().await?;
        Some((commit, quorum_type))
    } else {
        None
    };

    // Proving hashes every transaction of the block again and encodes every result, which
    // for a full block would hold up the other requests an async thread serves, so the
    // answer is built on the blocking pool.
    tokio::task::spawn_blocking(move || {
        build_response(height, &block_id, &block_txs, owned, &results, proof_source)
    })
    .await?
}

/// Build the answer out of what Tenderdash returned: the block's transactions, the owner's
/// among them and the block's results. `proof_source` is the block's commit and the quorum
/// type, given only when the answer is to be proved.
fn build_response(
    height: u64,
    block_id: &BlockId,
    block_txs: &[String],
    owned: Vec<OwnedTransaction>,
    results: &[BlockTxResult],
    proof_source: Option<(ResultCommit, u32)>,
) -> DAPIResult<GetOwnerTransactionsInBlockResponse> {
    let indexes = owned.iter().map(|tx| tx.index).collect::<Vec<_>>();
    let mut transactions = if owned.is_empty() {
        Vec::new()
    } else {
        attach_results(owned, results, block_txs.len())?
    };

    let prove = proof_source.is_some();
    let proof = match proof_source {
        Some((commit, quorum_type)) => {
            let proof = build_block_proof(height, block_id, commit, quorum_type)?;
            let proofs = transaction_proofs(&proof, block_txs, results, &indexes)?;
            for (transaction, transaction_proof) in transactions.iter_mut().zip(proofs) {
                transaction.proof = Some(transaction_proof);
            }
            Some(proof)
        }
        None => None,
    };

    let response = GetOwnerTransactionsInBlockResponse {
        version: Some(get_owner_transactions_in_block_response::Version::V0(
            GetOwnerTransactionsInBlockResponseV0 {
                transactions,
                proof,
            },
        )),
    };
    if prove {
        check_proved_response_size(dapi_grpc::Message::encoded_len(&response))?;
    }

    Ok(response)
}

/// The protocol version a block executed under, which decides what decodes in that block.
fn block_platform_version(app_version: u64, height: u64) -> DAPIResult<&'static PlatformVersion> {
    u32::try_from(app_version)
        .ok()
        .and_then(|version| PlatformVersion::get(version).ok())
        .ok_or_else(|| {
            DapiError::Internal(format!(
                "block {height} has protocol version {app_version}, which this DAPI does not know"
            ))
        })
}

/// Refuse a proved answer no default gRPC client could decode.
///
/// Each transaction adds two Merkle paths, so a block full of one owner's small transitions
/// can pass the limit even though the block itself fits. Dropping transactions would answer
/// wrongly, so this fails instead; `getBlocks` returns that block within the limit.
fn check_proved_response_size(response_bytes: usize) -> DAPIResult<()> {
    if response_bytes > MAX_RESPONSE_BYTES {
        return Err(DapiError::FailedPrecondition(format!(
            "the proved response would be {response_bytes} bytes, above the limit of \
             {MAX_RESPONSE_BYTES}; read the block with getBlocks instead"
        )));
    }
    Ok(())
}

/// Validate the request, returning the height, the owner and whether to prove the answer.
fn parse_request(
    request: &GetOwnerTransactionsInBlockRequest,
) -> DAPIResult<(u64, Identifier, bool)> {
    let Some(get_owner_transactions_in_block_request::Version::V0(v0)) = &request.version else {
        return Err(DapiError::InvalidArgument(
            "missing request version".to_string(),
        ));
    };
    if v0.height == 0 || v0.height > MAX_TENDERDASH_HEIGHT {
        return Err(DapiError::InvalidArgument(format!(
            "height must be between 1 and {MAX_TENDERDASH_HEIGHT}"
        )));
    }
    let owner_id = Identifier::from_bytes(&v0.owner_id)
        .map_err(|_| DapiError::InvalidArgument("owner_id must be 32 bytes".to_string()))?;

    Ok((v0.height, owner_id, v0.prove))
}

/// A state transition of the owner, and its position in the block.
#[derive(Debug, PartialEq)]
struct OwnedTransaction {
    index: usize,
    state_transition: Vec<u8>,
}

/// Pick the transactions of `owner_id` out of a block's base64 encoded transactions,
/// decoding them as Drive did under the block's own protocol version.
///
/// Drive executes only transitions it can decode, so one that does not decode here means
/// this DAPI is out of step with the network. That fails the query: the response claims
/// to be every transition of the owner, and the undecodable one might be among them.
fn select_owned_transactions(
    block_txs: &[String],
    owner_id: Identifier,
    platform_version: &PlatformVersion,
) -> DAPIResult<Vec<OwnedTransaction>> {
    let mut owned = Vec::new();
    for (index, tx) in block_txs.iter().enumerate() {
        let state_transition = base64_decode(tx).ok_or_else(|| {
            DapiError::Internal(format!("transaction {index} of the block is not base64"))
        })?;
        let decoded =
            StateTransition::deserialize_committed_in_version(&state_transition, platform_version)
                .map_err(|error| {
                    DapiError::Internal(format!(
                        "transaction {index} of the block does not decode: {error}"
                    ))
                })?;
        if decoded.owner_id() == Some(owner_id) {
            owned.push(OwnedTransaction {
                index,
                state_transition,
            });
        }
    }
    Ok(owned)
}

/// Run [`select_owned_transactions`] on the blocking pool, handing the block's transactions
/// back with the selection.
///
/// Decoding a full block takes long enough to hold up every other request if it runs on
/// the async threads.
async fn select_owned_transactions_blocking(
    block_txs: Vec<String>,
    owner_id: Identifier,
    platform_version: &'static PlatformVersion,
) -> DAPIResult<(Vec<String>, Vec<OwnedTransaction>)> {
    tokio::task::spawn_blocking(move || {
        let owned = select_owned_transactions(&block_txs, owner_id, platform_version)?;
        Ok((block_txs, owned))
    })
    .await?
}

/// Pair each selected transaction with its execution result.
///
/// Results line up with the block's transactions by position, so a list of another
/// length cannot be trusted to give any transaction its own result.
fn attach_results(
    owned: Vec<OwnedTransaction>,
    results: &[BlockTxResult],
    block_tx_count: usize,
) -> DAPIResult<Vec<OwnerTransaction>> {
    if results.len() != block_tx_count {
        return Err(DapiError::Internal(format!(
            "block has {block_tx_count} transactions but {} results",
            results.len()
        )));
    }
    owned
        .into_iter()
        .map(|transaction| {
            let result = results.get(transaction.index).ok_or_else(|| {
                DapiError::Internal(format!("no result for transaction {}", transaction.index))
            })?;
            let result_data = base64_decode(&result.data).ok_or_else(|| {
                DapiError::Internal(format!(
                    "the result of transaction {} is not base64",
                    transaction.index
                ))
            })?;
            Ok(OwnerTransaction {
                hash: transaction_hash(&transaction.state_transition).to_vec(),
                state_transition: transaction.state_transition,
                code: result.code,
                result_data,
                gas_used: result.gas_used,
                proof: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::tenderdash_client::{ResultBlock, ResultBlockResults};
    use crate::services::platform_service::MAX_CONCURRENT_GET_OWNER_TRANSACTIONS;
    use crate::services::platform_service::block_proof::tenderdash_commit_json_at;
    use crate::services::platform_service::protobuf_request_errors::{
        AnsweringTenderdash, QUORUM_TYPE, StalledTenderdash,
    };
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use dapi_grpc::platform::v0::get_owner_transactions_in_block_request::GetOwnerTransactionsInBlockRequestV0;
    use dpp::platform_value::Value;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransition;
    use dpp::state_transition::batch_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::split_form::RawStateTransition;
    use dpp::version::FeatureVersionBounds;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::time::Duration;

    const ALICE: Identifier = Identifier::new([1; 32]);
    const BOB: Identifier = Identifier::new([2; 32]);

    /// A credit transfer from `identity_id` to `recipient_id`, base64 encoded as in a block.
    fn transfer(identity_id: Identifier, recipient_id: Identifier, amount: u64) -> String {
        let transition = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                identity_id,
                recipient_id,
                amount,
                ..Default::default()
            }),
        );
        STANDARD.encode(transition.serialize_to_bytes().unwrap())
    }

    /// A shielded transfer, which has no owner, base64 encoded as in a block.
    fn shielded_transfer() -> String {
        let transition = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
            ShieldedTransferTransitionV0 {
                actions: vec![SerializedAction {
                    nullifier: [1; 32],
                    rk: [2; 32],
                    cmx: [3; 32],
                    encrypted_note: vec![4; 216],
                    cv_net: [5; 32],
                    spend_auth_sig: [6; 64],
                }],
                value_balance: 1,
                anchor: [7; 32],
                proof: vec![0; 100],
                binding_signature: [0; 64],
            },
        ));
        STANDARD.encode(transition.serialize_to_bytes().unwrap())
    }

    fn request(height: u64, owner_id: Vec<u8>) -> GetOwnerTransactionsInBlockRequest {
        GetOwnerTransactionsInBlockRequest {
            version: Some(get_owner_transactions_in_block_request::Version::V0(
                GetOwnerTransactionsInBlockRequestV0 {
                    height,
                    owner_id,
                    prove: false,
                },
            )),
        }
    }

    fn proved_request(height: u64, owner_id: Vec<u8>) -> GetOwnerTransactionsInBlockRequest {
        GetOwnerTransactionsInBlockRequest {
            version: Some(get_owner_transactions_in_block_request::Version::V0(
                GetOwnerTransactionsInBlockRequestV0 {
                    height,
                    owner_id,
                    prove: true,
                },
            )),
        }
    }

    fn cached_response(
        service: &PlatformServiceImpl,
        request: &GetOwnerTransactionsInBlockRequest,
    ) -> Option<GetOwnerTransactionsInBlockResponse> {
        service
            .platform_cache
            .get(&make_cache_key("get_owner_transactions_in_block", request))
    }

    #[tokio::test]
    async fn should_prove_the_owners_transactions_of_a_block_tenderdash_serves() {
        let txs = vec![
            transfer(ALICE, BOB, 1),
            transfer(BOB, ALICE, 2),
            transfer(ALICE, BOB, 3),
        ];
        let tenderdash = AnsweringTenderdash::start(7, txs.clone()).await;
        let service = tenderdash.service();
        let request = proved_request(7, ALICE.to_vec());

        let response = service
            .get_owner_transactions_in_block_impl(Request::new(request.clone()))
            .await
            .unwrap()
            .into_inner();

        let Some(get_owner_transactions_in_block_response::Version::V0(v0)) = &response.version
        else {
            unreachable!();
        };
        let proof = v0.proof.as_ref().unwrap();
        assert_eq!(proof.quorum_type, QUORUM_TYPE);
        assert_eq!(proof.header.as_ref().unwrap().height, 7);
        let served = v0
            .transactions
            .iter()
            .map(|transaction| {
                (
                    STANDARD.encode(&transaction.state_transition),
                    transaction.gas_used,
                    transaction.proof.as_ref().unwrap().index,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(served, [(txs[0].clone(), 0, 0), (txs[2].clone(), 2, 2)]);
        assert_eq!(cached_response(&service, &request), Some(response));
    }

    #[tokio::test]
    async fn should_refuse_and_not_cache_a_proved_answer_too_large_to_send() {
        // The block is well within the limit. What passes it is the two Merkle paths that
        // come with each of the owner's transactions.
        let txs = (0..6000)
            .map(|amount| transfer(ALICE, BOB, amount))
            .collect::<Vec<_>>();
        assert!(txs.iter().map(String::len).sum::<usize>() < MAX_RESPONSE_BYTES / 4);
        let tenderdash = AnsweringTenderdash::start(7, txs).await;
        let service = tenderdash.service();
        let request = proved_request(7, ALICE.to_vec());

        let error = service
            .get_owner_transactions_in_block_impl(Request::new(request.clone()))
            .await
            .unwrap_err();

        assert!(matches!(error, DapiError::FailedPrecondition(_)));
        assert_eq!(cached_response(&service, &request), None);
        assert_eq!(
            service.get_owner_transactions_permits.available_permits(),
            MAX_CONCURRENT_GET_OWNER_TRANSACTIONS
        );
    }

    #[tokio::test]
    async fn should_serve_without_a_proof_the_block_whose_proved_answer_is_too_large() {
        let txs = (0..6000)
            .map(|amount| transfer(ALICE, BOB, amount))
            .collect::<Vec<_>>();
        let tenderdash = AnsweringTenderdash::start(7, txs).await;
        let service = tenderdash.service();

        let response = service
            .get_owner_transactions_in_block_impl(Request::new(request(7, ALICE.to_vec())))
            .await
            .unwrap()
            .into_inner();

        let Some(get_owner_transactions_in_block_response::Version::V0(v0)) = response.version
        else {
            unreachable!();
        };
        assert_eq!(v0.transactions.len(), 6000);
        assert!(v0.proof.is_none());
    }

    #[tokio::test]
    async fn should_refuse_a_request_at_the_concurrency_limit() {
        let service = PlatformServiceImpl::without_backends();
        let _held = service
            .get_owner_transactions_permits
            .try_acquire_many(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u32)
            .unwrap();

        let error = service
            .get_owner_transactions_in_block_impl(Request::new(request(1, ALICE.to_vec())))
            .await
            .unwrap_err();

        assert!(matches!(error, DapiError::ResourceExhausted(_)));
    }

    #[tokio::test]
    async fn should_serve_a_cached_response_at_the_concurrency_limit() {
        let service = PlatformServiceImpl::without_backends();
        let _held = service
            .get_owner_transactions_permits
            .try_acquire_many(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u32)
            .unwrap();
        let cached = GetOwnerTransactionsInBlockResponse {
            version: Some(get_owner_transactions_in_block_response::Version::V0(
                GetOwnerTransactionsInBlockResponseV0 {
                    transactions: Vec::new(),
                    proof: None,
                },
            )),
        };
        service.platform_cache.put(
            make_cache_key(
                "get_owner_transactions_in_block",
                &request(1, ALICE.to_vec()),
            ),
            &cached,
        );

        let response = service
            .get_owner_transactions_in_block_impl(Request::new(request(1, ALICE.to_vec())))
            .await
            .unwrap();

        assert_eq!(response.into_inner(), cached);
    }

    #[tokio::test]
    async fn should_count_a_request_against_the_limit_until_tenderdash_is_done_with_it() {
        let tenderdash = StalledTenderdash::start().await;
        let service = tenderdash.service();
        let mut handlers = (1..=MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u64)
            .map(|height| {
                Box::pin(
                    service.get_owner_transactions_in_block_impl(Request::new(request(
                        height,
                        ALICE.to_vec(),
                    ))),
                )
            })
            .collect::<Vec<_>>();
        for handler in &mut handlers {
            assert!(futures::poll!(handler).is_pending());
        }
        tenderdash
            .wait_for_requests(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS)
            .await;

        // Every caller goes away while Tenderdash is still busy with its request
        drop(handlers);

        assert_eq!(
            service.get_owner_transactions_permits.available_permits(),
            0
        );
        let error = service
            .get_owner_transactions_in_block_impl(Request::new(request(100, ALICE.to_vec())))
            .await
            .unwrap_err();
        assert!(matches!(error, DapiError::ResourceExhausted(_)));
        assert_eq!(tenderdash.requests(), MAX_CONCURRENT_GET_OWNER_TRANSACTIONS);

        tenderdash.hang_up();
        let freed = tokio::time::timeout(
            Duration::from_secs(10),
            service
                .get_owner_transactions_permits
                .acquire_many(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u32),
        )
        .await;
        assert!(freed.is_ok());
    }

    #[tokio::test]
    async fn should_count_a_request_against_the_limit_past_every_deadline() {
        let tenderdash = StalledTenderdash::start().await;
        let service = tenderdash.service();
        let mut handlers = (1..=MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u64)
            .map(|height| {
                Box::pin(
                    service.get_owner_transactions_in_block_impl(Request::new(request(
                        height,
                        ALICE.to_vec(),
                    ))),
                )
            })
            .collect::<Vec<_>>();
        for handler in &mut handlers {
            assert!(futures::poll!(handler).is_pending());
        }
        tenderdash
            .wait_for_requests(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS)
            .await;

        // Every caller goes away, and the clock runs far past the deadline of an ordinary
        // call to Tenderdash, which is still busy
        drop(handlers);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3600)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            service.get_owner_transactions_permits.available_permits(),
            0
        );
        let error = service
            .get_owner_transactions_in_block_impl(Request::new(request(100, ALICE.to_vec())))
            .await
            .unwrap_err();
        assert!(matches!(error, DapiError::ResourceExhausted(_)));
        assert_eq!(tenderdash.requests(), MAX_CONCURRENT_GET_OWNER_TRANSACTIONS);

        tokio::time::resume();
        tenderdash.hang_up();
        let freed = tokio::time::timeout(
            Duration::from_secs(10),
            service
                .get_owner_transactions_permits
                .acquire_many(MAX_CONCURRENT_GET_OWNER_TRANSACTIONS as u32),
        )
        .await;
        assert!(freed.is_ok());
    }

    #[test]
    fn should_select_only_the_owners_transactions_in_block_order() {
        let txs = [
            transfer(ALICE, BOB, 1),
            transfer(BOB, ALICE, 2),
            transfer(ALICE, BOB, 3),
        ];

        let owned = select_owned_transactions(&txs, ALICE, PlatformVersion::latest()).unwrap();

        assert_eq!(owned.iter().map(|tx| tx.index).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(owned[0].state_transition, STANDARD.decode(&txs[0]).unwrap());
        assert_eq!(owned[1].state_transition, STANDARD.decode(&txs[2]).unwrap());
    }

    #[test]
    fn should_not_select_a_transaction_for_its_recipient() {
        let txs = [transfer(ALICE, BOB, 1)];

        assert!(
            select_owned_transactions(&txs, BOB, PlatformVersion::latest())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn should_skip_transactions_without_an_owner() {
        let txs = [shielded_transfer(), transfer(ALICE, BOB, 1)];

        let owned = select_owned_transactions(&txs, ALICE, PlatformVersion::latest()).unwrap();

        assert_eq!(owned.iter().map(|tx| tx.index).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn should_fail_rather_than_omit_a_transaction_that_does_not_decode() {
        let txs = [transfer(ALICE, BOB, 1), STANDARD.encode([0xff, 0x00])];
        assert!(matches!(
            select_owned_transactions(&txs, ALICE, PlatformVersion::latest()),
            Err(DapiError::Internal(_))
        ));

        let txs = ["not base64!".to_string()];
        assert!(matches!(
            select_owned_transactions(&txs, ALICE, PlatformVersion::latest()),
            Err(DapiError::Internal(_))
        ));
    }

    #[tokio::test]
    async fn should_hand_back_the_block_with_the_selection_decoded_off_the_async_threads() {
        let txs = vec![transfer(BOB, ALICE, 1), transfer(ALICE, BOB, 2)];

        let (block_txs, owned) =
            select_owned_transactions_blocking(txs.clone(), ALICE, PlatformVersion::latest())
                .await
                .unwrap();

        assert_eq!(block_txs, txs);
        assert_eq!(owned.iter().map(|tx| tx.index).collect::<Vec<_>>(), [1]);
    }

    #[tokio::test]
    async fn should_fail_off_the_async_threads_when_the_block_does_not_decode() {
        let result = select_owned_transactions_blocking(
            vec!["not base64!".to_string()],
            ALICE,
            PlatformVersion::latest(),
        )
        .await;

        assert!(matches!(result, Err(DapiError::Internal(_))));
    }

    #[test]
    fn should_give_each_transaction_its_own_result_and_hash() {
        let txs = [transfer(BOB, ALICE, 1), transfer(ALICE, BOB, 2)];
        let owned = select_owned_transactions(&txs, ALICE, PlatformVersion::latest()).unwrap();
        let results = [
            BlockTxResult::default(),
            BlockTxResult {
                code: 40100,
                data: "AQI=".to_string(),
                gas_used: 9,
            },
        ];

        let transactions = attach_results(owned, &results, txs.len()).unwrap();

        let bytes = STANDARD.decode(&txs[1]).unwrap();
        assert_eq!(transactions.len(), 1);
        assert_eq!(transactions[0].code, 40100);
        assert_eq!(transactions[0].result_data, [1, 2]);
        assert_eq!(transactions[0].gas_used, 9);
        assert!(transactions[0].proof.is_none());
        assert_eq!(transactions[0].hash, Sha256::digest(&bytes).to_vec());
        assert_eq!(transactions[0].state_transition, bytes);
    }

    #[test]
    fn should_fail_when_results_do_not_line_up_with_the_block() {
        let txs = [transfer(ALICE, BOB, 1), transfer(ALICE, BOB, 2)];
        let owned = select_owned_transactions(&txs, ALICE, PlatformVersion::latest()).unwrap();

        assert!(matches!(
            attach_results(owned, &[BlockTxResult::default()], txs.len()),
            Err(DapiError::Internal(_))
        ));
    }

    #[test]
    fn should_accept_a_valid_request() {
        let (height, owner_id, prove) = parse_request(&request(7, vec![1; 32])).unwrap();

        assert_eq!(height, 7);
        assert_eq!(owner_id, ALICE);
        assert!(!prove);
    }

    /// A document batch owned by `ALICE` whose data nests past 256 levels.
    fn deeply_nested_batch() -> String {
        let nested = (0..300).fold(Value::Null, |value, _| Value::Array(vec![value]));
        let transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: ALICE,
            transitions: vec![BatchedTransition::Document(DocumentTransition::Create(
                DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                    base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                        id: Identifier::default(),
                        identity_contract_nonce: 1,
                        document_type_name: "test".to_string(),
                        data_contract_id: Identifier::default(),
                    }),
                    entropy: [0; 32],
                    data: BTreeMap::from([("nested".to_string(), nested)]),
                    prefunded_voting_balance: None,
                }),
            ))],
            ..Default::default()
        }));
        STANDARD.encode(transition.serialize_to_bytes().unwrap())
    }

    #[test]
    fn should_return_committed_split_owner_transactions_with_and_without_proofs() {
        let mut version = PlatformVersion::latest().clone();
        version.consensus.segregated_witness_active = true;
        let serialization = &mut version.dpp.state_transition_serialization_versions;
        serialization.split_form = Some(FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        });
        let transfer_to_bob = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransitionV0 {
                identity_id: ALICE,
                recipient_id: BOB,
                amount: 2,
                signature: vec![7; 65].into(),
                ..Default::default()
            }
            .into(),
        );
        let raw = RawStateTransition::split(&transfer_to_bob, None, &version).unwrap();
        let txs = [transfer(BOB, ALICE, 1), STANDARD.encode(&raw.transaction)];
        assert!(matches!(
            select_owned_transactions(&txs, ALICE, PlatformVersion::get(15).unwrap()),
            Err(DapiError::Internal(_))
        ));

        let hashes = txs
            .each_ref()
            .map(|tx| transaction_hash(&STANDARD.decode(tx).unwrap()).to_vec());
        let results = [
            BlockTxResult::default(),
            BlockTxResult {
                gas_used: 42,
                ..Default::default()
            },
        ];
        let commit: ResultCommit = serde_json::from_value(tenderdash_commit_json_at(
            12,
            &hashes,
            &results,
            version.protocol_version,
            "2024-07-29T15:00:00Z",
        ))
        .unwrap();
        for prove in [false, true] {
            let owned = select_owned_transactions(&txs, ALICE, &version).unwrap();
            let response = build_response(
                12,
                &commit.signed_header.commit.block_id,
                &txs,
                owned,
                &results,
                prove.then(|| (commit.clone(), QUORUM_TYPE)),
            )
            .unwrap();
            let Some(get_owner_transactions_in_block_response::Version::V0(answer)) =
                response.version
            else {
                panic!("expected V0")
            };
            assert_eq!(answer.proof.is_some(), prove);
            assert_eq!(answer.transactions.len(), 1);
            let tx = &answer.transactions[0];
            assert_eq!(tx.state_transition, raw.transaction);
            assert_eq!(tx.hash, raw.id());
            assert_eq!(tx.gas_used, 42);
            assert_eq!(
                tx.proof.as_ref().map(|proof| proof.index),
                prove.then_some(1)
            );
        }
    }

    #[test]
    fn should_decode_a_block_under_its_own_protocol_version() {
        // Deeply nested values need more stack than libtest's default test thread has
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(|| {
                let txs = [deeply_nested_batch()];

                let owned =
                    select_owned_transactions(&txs, ALICE, PlatformVersion::get(12).unwrap())
                        .unwrap();
                assert_eq!(owned.iter().map(|tx| tx.index).collect::<Vec<_>>(), [0]);

                assert!(matches!(
                    select_owned_transactions(&txs, ALICE, PlatformVersion::get(13).unwrap()),
                    Err(DapiError::Internal(_))
                ));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn should_find_the_platform_version_of_a_block() {
        assert_eq!(block_platform_version(12, 7).unwrap().protocol_version, 12);
    }

    #[test]
    fn should_fail_on_a_block_of_an_unknown_protocol_version() {
        for version in [0, u64::from(u32::MAX), u64::MAX] {
            assert!(matches!(
                block_platform_version(version, 7),
                Err(DapiError::Internal(_))
            ));
        }
    }

    #[test]
    fn should_accept_a_proved_response_at_the_size_limit() {
        check_proved_response_size(MAX_RESPONSE_BYTES).unwrap();
    }

    #[test]
    fn should_refuse_a_proved_response_above_the_size_limit() {
        assert!(matches!(
            check_proved_response_size(MAX_RESPONSE_BYTES + 1),
            Err(DapiError::FailedPrecondition(_))
        ));
    }

    #[test]
    fn should_read_the_prove_flag() {
        let mut proved = request(7, vec![1; 32]);
        let Some(get_owner_transactions_in_block_request::Version::V0(v0)) = &mut proved.version
        else {
            unreachable!();
        };
        v0.prove = true;

        assert!(parse_request(&proved).unwrap().2);
    }

    #[test]
    fn should_reject_a_height_tenderdash_cannot_hold() {
        for height in [0, MAX_TENDERDASH_HEIGHT + 1] {
            assert!(matches!(
                parse_request(&request(height, vec![1; 32])),
                Err(DapiError::InvalidArgument(_))
            ));
        }
    }

    #[test]
    fn should_reject_an_owner_id_of_the_wrong_length() {
        assert!(matches!(
            parse_request(&request(1, vec![1; 31])),
            Err(DapiError::InvalidArgument(_))
        ));
    }

    #[test]
    fn should_reject_a_request_without_a_version() {
        let request = GetOwnerTransactionsInBlockRequest { version: None };

        assert!(matches!(
            parse_request(&request),
            Err(DapiError::InvalidArgument(_))
        ));
    }

    #[test]
    fn should_read_tenderdash_block_json() {
        let block: ResultBlock = serde_json::from_value(serde_json::json!({
            "block_id": { "hash": "AA" },
            "block": { "header": { "height": "5" }, "data": { "txs": ["AQ==", "Ag=="] } },
        }))
        .unwrap();

        assert_eq!(block.block.unwrap().data.txs, ["AQ==", "Ag=="]);
    }

    #[test]
    fn should_read_an_empty_block_and_a_missing_block_from_tenderdash_json() {
        let empty: ResultBlock =
            serde_json::from_value(serde_json::json!({ "block": { "data": { "txs": null } } }))
                .unwrap();
        assert!(empty.block.unwrap().data.txs.is_empty());

        let missing: ResultBlock =
            serde_json::from_value(serde_json::json!({ "block_id": {}, "block": null })).unwrap();
        assert!(missing.block.is_none());
    }

    #[test]
    fn should_read_tenderdash_block_results_json() {
        let results: ResultBlockResults = serde_json::from_value(serde_json::json!({
            "height": "5",
            "txs_results": [{ "gas_used": "9" }, { "code": 40100, "gas_used": "1" }],
        }))
        .unwrap();
        assert_eq!(
            results
                .txs_results
                .iter()
                .map(|r| r.code)
                .collect::<Vec<_>>(),
            [0, 40100]
        );

        let empty: ResultBlockResults =
            serde_json::from_value(serde_json::json!({ "txs_results": null })).unwrap();
        assert!(empty.txs_results.is_empty());
    }
}
