use crate::platform::fetch_current_no_parameters::FetchCurrent;
use crate::platform::types::epoch::Epoch;
use crate::{Error, Sdk};
use bip37_bloom_filter::{BloomFilter, BloomFilterData};
use dapi_grpc::core::v0::{
    get_block_request, transactions_with_proofs_request, transactions_with_proofs_response,
    GetBlockRequest, GetTransactionRequest, GetTransactionResponse, TransactionsWithProofsRequest,
    TransactionsWithProofsResponse,
};
use dpp::dashcore::consensus::Decodable;
use dpp::dashcore::{
    Address, Block, BlockHash, InstantLock, MerkleBlock, OutPoint, Transaction, Txid,
};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;

use rs_dapi_client::{DapiRequestExecutor, IntoInner, RequestSettings};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tracing::Instrument;

/// A Core transaction fetched by id, plus the finality metadata needed to
/// reconstruct an asset-lock proof from it (an InstantSend proof when the
/// InstantLock is known, otherwise a ChainLock proof once chain-locked).
#[derive(Clone, Debug)]
pub struct FetchedCoreTransaction {
    /// The decoded transaction.
    pub transaction: Transaction,
    /// Height of the block the transaction was mined in (0 if unconfirmed).
    pub height: u32,
    /// Whether the transaction's block is ChainLocked.
    pub is_chain_locked: bool,
    /// Whether the transaction is InstantSend-locked. Deliberately surfaced but
    /// not required by the invitation claim: the proof carries the islock from
    /// the link, and consensus re-verifies it — this flag is informational.
    pub is_instant_locked: bool,
}

/// Where a Core transaction was mined, as the queried DAPI node reports it.
///
/// Everything here is self-reported by one node. In particular `block_hash`
/// is not verified: a caller that builds anything on the placement must check
/// the hash against a header chain it verified itself.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CoreTransactionPlacement {
    /// The decoded transaction.
    pub transaction: Transaction,
    /// Height of the block the transaction was mined in (0 if unconfirmed).
    pub height: u32,
    /// Hash of the block the transaction was mined in; `None` when unconfirmed
    /// or when the reported bytes are not a 32-byte hash.
    pub block_hash: Option<BlockHash>,
    /// Whether the transaction's block is ChainLocked.
    pub is_chain_locked: bool,
    /// Whether the transaction is InstantSend-locked.
    pub is_instant_locked: bool,
}

/// DAPI fills `GetTransactionResponse.block_hash` by hex-decoding Core's
/// display string, so the bytes arrive reversed relative to the hash's
/// internal order.
fn block_hash_from_display_bytes(bytes: &[u8]) -> Option<BlockHash> {
    let mut hash: [u8; 32] = bytes.try_into().ok()?;
    hash.reverse();
    Some(BlockHash::from_byte_array(hash))
}

/// Decode the consensus-encoded transaction bytes of a `getTransaction` reply.
fn decode_transaction(bytes: &[u8]) -> Result<Transaction, Error> {
    Transaction::consensus_decode(&mut &bytes[..]).map_err(|e| Error::CoreError(e.into()))
}

/// Decode the transaction of a `getTransaction` reply and refuse one whose id
/// is not `txid`, the display-order hex the request named.
///
/// A reply is unauthenticated, so a node can answer with any transaction.
fn decode_requested_transaction(bytes: &[u8], txid: &str) -> Result<Transaction, Error> {
    let transaction = decode_transaction(bytes)?;
    let returned = transaction.txid().to_string();
    if !returned.eq_ignore_ascii_case(txid) {
        return Err(Error::Generic(format!(
            "invalid getTransaction response: the node returned transaction {returned}, which is \
             not the requested one"
        )));
    }
    Ok(transaction)
}

/// Decode the consensus-encoded block bytes of a `getBlock` reply.
fn decode_block(bytes: &[u8]) -> Result<Block, Error> {
    Block::consensus_decode(&mut &bytes[..]).map_err(|e| Error::CoreError(e.into()))
}

impl Sdk {
    /// Fetch a Core transaction by its id via DAPI `getTransaction`.
    ///
    /// `txid` is the transaction id as a hex string (big-endian display form).
    /// Returns `Ok(Some(..))` with the decoded transaction plus its
    /// confirmation/lock metadata; `Ok(None)` when the node does not know the tx
    /// (empty response or gRPC `NOT_FOUND`) so the caller can retry with the id
    /// byte-reversed; and `Err` for a transient/transport failure, or a reply
    /// holding another transaction, that must not be masked by a doomed
    /// reversed-id retry. Only the transaction is bound to `txid`: the height
    /// and lock flags stay the node's own claims.
    pub async fn get_transaction(
        &self,
        txid: &str,
    ) -> Result<Option<FetchedCoreTransaction>, Error> {
        let Some(response) = self
            .fetch_core_transaction(txid, RequestSettings::default())
            .await?
        else {
            return Ok(None);
        };

        Ok(Some(FetchedCoreTransaction {
            transaction: decode_requested_transaction(&response.transaction, txid)?,
            height: response.height,
            is_chain_locked: response.is_chain_locked,
            is_instant_locked: response.is_instant_locked,
        }))
    }

    /// Fetch where a Core transaction was mined via DAPI `getTransaction`,
    /// including the block hash the node reports.
    ///
    /// Same `txid` form and `Ok(None)` / `Err` contract as
    /// [`Sdk::get_transaction`]; `settings` override the SDK's request
    /// settings for this call, so a caller on a deadline can bound it. The
    /// placement is unverified — see [`CoreTransactionPlacement`].
    pub async fn get_transaction_placement(
        &self,
        txid: &str,
        settings: RequestSettings,
    ) -> Result<Option<CoreTransactionPlacement>, Error> {
        let Some(response) = self.fetch_core_transaction(txid, settings).await? else {
            return Ok(None);
        };

        Ok(Some(CoreTransactionPlacement {
            transaction: decode_requested_transaction(&response.transaction, txid)?,
            height: response.height,
            block_hash: block_hash_from_display_bytes(&response.block_hash),
            is_chain_locked: response.is_chain_locked,
            is_instant_locked: response.is_instant_locked,
        }))
    }

    /// Fetch a Core block by hash via DAPI `getBlock`.
    ///
    /// Returns `Ok(None)` when the node does not serve the block (gRPC
    /// `NOT_FOUND` or an empty reply) and `Err` for any other failure,
    /// including bytes that do not decode as a block. The bytes are
    /// self-reported by the queried node: check `block_hash()` against a
    /// header chain you trust before relying on anything in the block.
    pub async fn get_block_by_hash(
        &self,
        hash: &BlockHash,
        settings: RequestSettings,
    ) -> Result<Option<Block>, Error> {
        let response = match self
            .execute(
                GetBlockRequest {
                    // Core's `getblock` takes the display-order hex `BlockHash` formats to.
                    block: Some(get_block_request::Block::Hash(hash.to_string())),
                },
                settings,
            )
            .await
            .into_inner()
        {
            Ok(response) => response,
            Err(e) => {
                let err: Error = e.into();
                return if err.is_not_found() {
                    Ok(None)
                } else {
                    Err(err)
                };
            }
        };

        if response.block.is_empty() {
            return Ok(None);
        }
        decode_block(&response.block).map(Some)
    }

    /// Run `getTransaction`, mapping an unknown transaction (gRPC `NOT_FOUND`
    /// or an empty reply) to `Ok(None)` and every other failure to `Err`.
    async fn fetch_core_transaction(
        &self,
        txid: &str,
        settings: RequestSettings,
    ) -> Result<Option<GetTransactionResponse>, Error> {
        let response = match self
            .execute(
                GetTransactionRequest {
                    id: txid.to_string(),
                },
                settings,
            )
            .await
            .into_inner()
        {
            Ok(response) => response,
            Err(e) => {
                let err: Error = e.into();
                return if err.is_not_found() {
                    Ok(None)
                } else {
                    Err(err)
                };
            }
        };

        if response.transaction.is_empty() {
            return Ok(None);
        }
        Ok(Some(response))
    }

    /// Starts the stream to listen for instant send lock messages
    pub async fn start_instant_send_lock_stream(
        &self,
        from_block_hash: Vec<u8>,
        address: &Address,
    ) -> Result<dapi_grpc::tonic::Streaming<TransactionsWithProofsResponse>, Error> {
        let address_bytes = address.as_unchecked().payload_to_vec();

        // create the bloom filter
        let bloom_filter = BloomFilter::builder(1, 0.001)
            .expect("this FP rate allows up to 10000 items")
            .add_element(&address_bytes)
            .build();

        let bloom_filter_proto = {
            let BloomFilterData {
                v_data,
                n_hash_funcs,
                n_tweak,
                n_flags,
            } = bloom_filter.into();
            dapi_grpc::core::v0::BloomFilter {
                v_data,
                n_hash_funcs,
                n_tweak,
                n_flags,
            }
        };

        let core_transactions_stream = TransactionsWithProofsRequest {
            bloom_filter: Some(bloom_filter_proto),
            count: 0, // Subscribing to new transactions as well
            send_transaction_hashes: true,
            from_block: Some(transactions_with_proofs_request::FromBlock::FromBlockHash(
                from_block_hash,
            )),
        };
        self.execute(core_transactions_stream, RequestSettings::default())
            .await
            .into_inner()
            .map_err(|e| e.into())
    }

    /// Waits for a response for the asset lock proof
    pub async fn wait_for_asset_lock_proof_for_transaction(
        &self,
        mut stream: dapi_grpc::tonic::Streaming<TransactionsWithProofsResponse>,
        transaction: &Transaction,
        time_out: Option<Duration>,
    ) -> Result<AssetLockProof, Error> {
        let transaction_id = transaction.txid();

        let span = tracing::debug_span!(
            "wait_for_asset_lock_proof_for_transaction",
            transaction_id = transaction_id.to_string(),
        );

        // Define an inner async block to handle the stream processing.
        let stream_processing = async {
            tracing::debug!("waiting for messages from stream");

            loop {
                // TODO: We should retry if Err is returned
                let message = stream
                    .message()
                    .await
                    .map_err(|e| Error::Generic(format!("can't receive message: {e}")))?;

                let Some(TransactionsWithProofsResponse { responses }) = message else {
                    return Err(Error::Generic("stream closed unexpectedly".to_string()));
                };

                match responses {
                    Some(
                        transactions_with_proofs_response::Responses::InstantSendLockMessages(
                            instant_send_lock_messages,
                        ),
                    ) => {
                        tracing::debug!(
                            "received {} instant lock message(s)",
                            instant_send_lock_messages.messages.len()
                        );

                        for instant_lock_bytes in instant_send_lock_messages.messages {
                            let instant_lock =
                                InstantLock::consensus_decode(&mut instant_lock_bytes.as_slice())
                                    .map_err(|e| {
                                    tracing::error!("invalid asset lock: {}", e);

                                    Error::CoreError(e.into())
                                })?;

                            if instant_lock.txid == transaction_id {
                                let asset_lock_proof =
                                    AssetLockProof::Instant(InstantAssetLockProof {
                                        instant_lock,
                                        transaction: transaction.clone(),
                                        output_index: 0,
                                    });

                                tracing::debug!(
                                    ?asset_lock_proof,
                                    "instant lock is matching to the broadcasted transaction, returning instant asset lock proof"
                                );

                                return Ok(asset_lock_proof);
                            } else {
                                tracing::debug!(
                                    "instant lock is not matching, waiting for the next message"
                                );
                            }
                        }
                    }
                    Some(transactions_with_proofs_response::Responses::RawMerkleBlock(
                        raw_merkle_block,
                    )) => {
                        tracing::debug!("received merkle block");

                        let merkle_block =
                            MerkleBlock::consensus_decode(&mut raw_merkle_block.as_slice())
                                .map_err(|e| {
                                    tracing::error!("can't decode merkle block: {}", e);

                                    Error::CoreError(e.into())
                                })?;

                        let mut matches: Vec<Txid> = vec![];
                        let mut index: Vec<u32> = vec![];

                        merkle_block.extract_matches(&mut matches, &mut index)?;

                        // Continue receiving messages until we find the transaction
                        if !matches.contains(&transaction_id) {
                            tracing::debug!(
                                "merkle block doesn't contain the transaction, waiting for the next message"
                            );

                            continue;
                        }

                        tracing::debug!(
                            "merkle block contains the transaction, obtaining core chain locked height"
                        );

                        // TODO: This a temporary implementation until we have headers stream running in background
                        //  so we can always get actual height and chain locks

                        // Wait until the block is chainlocked
                        let mut core_chain_locked_height;
                        loop {
                            let GetTransactionResponse {
                                height,
                                is_chain_locked,
                                ..
                            } = self
                                .execute(
                                    GetTransactionRequest {
                                        id: transaction_id.to_string(),
                                    },
                                    RequestSettings::default(),
                                )
                                .await // TODO: We need better way to handle execution errors
                                .into_inner()?;

                            core_chain_locked_height = height;

                            if is_chain_locked {
                                break;
                            }

                            tracing::trace!("the transaction is on height {} but not chainlocked. try again in 1 sec", height);

                            sleep(Duration::from_secs(1)).await;
                        }

                        tracing::debug!(
                            "the transaction is chainlocked on height {}, waiting platform for reaching the same core height",
                            core_chain_locked_height
                        );

                        // Wait until platform chain is on the block's chain locked height
                        loop {
                            let (_epoch, metadata) =
                                Epoch::fetch_current_with_metadata(self).await?;

                            if metadata.core_chain_locked_height >= core_chain_locked_height {
                                break;
                            }

                            tracing::trace!(
                                "platform chain locked core height {} but we need {}. try again in 1 sec",
                                metadata.core_chain_locked_height,
                                core_chain_locked_height,
                            );

                            sleep(Duration::from_secs(1)).await;
                        }

                        let asset_lock_proof = AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height,
                            out_point: OutPoint {
                                txid: transaction.txid(),
                                vout: 0,
                            },
                        });

                        tracing::debug!(
                                ?asset_lock_proof,
                                "merkle block contains the broadcasted transaction, returning chain asset lock proof"
                            );

                        return Ok(asset_lock_proof);
                    }
                    Some(transactions_with_proofs_response::Responses::RawTransactions(_)) => {
                        tracing::trace!("received transaction(s), ignoring")
                    }
                    None => tracing::trace!(
                        "received empty response as a workaround for the bug in tonic, ignoring"
                    ),
                }
            }
        };

        // Instrument each poll because a span guard held across an await is not Send.
        let stream_processing = stream_processing.instrument(span);

        match time_out {
            Some(duration) => timeout(duration, stream_processing).await.map_err(|_| {
                Error::TimeoutReached(duration, String::from("receiving asset lock proof"))
            })?,
            None => stream_processing.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::dashcore::consensus::serialize;
    use dpp::dashcore::TxOut;

    /// DAPI's display-order bytes come back as the hash's internal order.
    #[test]
    fn block_hash_from_display_bytes_reverses_the_bytes() {
        let mut display = [0u8; 32];
        display[0] = 0xaa;
        display[31] = 0x01;
        let hash = block_hash_from_display_bytes(&display).expect("32 bytes");
        let internal = hash.to_byte_array();
        assert_eq!(internal[0], 0x01);
        assert_eq!(internal[31], 0xaa);
    }

    /// Anything but a 32-byte hash, including an unconfirmed tx's empty field,
    /// yields no hash.
    #[test]
    fn block_hash_from_display_bytes_rejects_wrong_lengths() {
        assert!(block_hash_from_display_bytes(&[]).is_none());
        assert!(block_hash_from_display_bytes(&[0u8; 31]).is_none());
        assert!(block_hash_from_display_bytes(&[0u8; 33]).is_none());
    }

    /// A block Core v24 mined at height 15146 on a devnet, as DAPI `getBlock`
    /// returns it: its coinbase is a version 4 CbTx and it holds a version 3
    /// ProRegTx.
    const CORE_V24_BLOCK: &str = "00000020624025135b0936675af8abbe364e7d21c8e1e42eab3f2b6f6528d6ea875dad51e2664e33e00b3bf6b05a67603cddadf9daa4149e9130c7e5180e38426d20a695d5a6c76affff7f20010000000203000500010000000000000000000000000000000000000000000000000000000000000000ffffffff016affffffff036de1f505000000001976a91456208a8adff9433262bffee3c4894d2a160c21bd88ac209db40600000000016a26072d0b000000001976a91456208a8adff9433262bffee3c4894d2a160c21bd88ac00000000cf04002a3b0000db318d0bad75d80a6e14088f71657af817056edee711360d25c729905f33ed502692b21d078be4bc3103156612ba6bdcf387efdd6320a50a97985f5cdce4ead8008df9d40906f1c7c36c545b06daec45a84ffd43b5caf4045c9c9a39a146a7771de6cbdd11f5d16b22e9e358f5c483e35b12a5f3cab190026c5445dec34e632c36a0ba36a1f87bb411d7d292c5fd55cd36128877c707747286e40abec1aee7e4812eb72a56c407000000000000000000000000000000000000000000000000000000000000000000000300010001d02a36181466f1f3ec0f61a73114bdf31fa7f137fa880441d7e5e7b672493c04010000006a473044022004f9bb946ee7fab7d823a812cfb27b576f2c0cda4e597a8c92be26d8af33f155022034d05190a9b7a9aaae89fc89148639af1eb7f0601d9c959232b7a159cb2ca991012102c861a156ca6c6abecdeea95eab3ec7c93c6a37d63a5a6f62368ac94a424af15ffeffffff0200e87648170000001976a914fc52fb4219926f353f5475da7885b213c384a24188ac4d4fbfb88b0000001976a914c39aa109a7f20cefa69079374c7324e01998a12488ac00000000d10300000000000000000000000000000000000000000000000000000000000000000000000000000000000100c1dad84fdab5738de910b64d3a9ae7baf6afbd69806b8889b4ed6ccecefe7861fc3d69b7598f6ab9621fe2568403f94a1c5df398891433cdf301c67fda82f80bfe7f321465e088b8b1360c62946afcbea403cf927d5bfe230000011976a91431389f57b2f32565dcf713d2b2420914885bedcd88ac1027000000000000000000000000004f8f8fe9fd4ad5565cd6c4887bc54e2910a340bb7583c0d8d6a92d52b324095700";

    /// A Core v24 block decodes with every transaction, so its merkle root
    /// matches the header.
    #[test]
    fn decode_block_reads_a_core_v24_block() {
        let bytes = hex::decode(CORE_V24_BLOCK).expect("vector is hex");
        let block = decode_block(&bytes).expect("a Core v24 block decodes");
        assert!(block.check_merkle_root());
        assert_eq!(block.txdata.len(), 2);
    }

    fn encoded_transaction(lock_time: u32) -> (String, Vec<u8>) {
        let transaction = Transaction {
            version: 2,
            lock_time,
            input: vec![],
            output: vec![TxOut {
                value: 1_000,
                script_pubkey: Default::default(),
            }],
            special_transaction_payload: None,
        };
        (transaction.txid().to_string(), serialize(&transaction))
    }

    /// A mock SDK that answers a `getTransaction` for `requested` with `reply`.
    async fn sdk_answering(requested: &str, reply: Vec<u8>) -> Sdk {
        let mut sdk = SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.mock()
            .expect_request(
                &GetTransactionRequest {
                    id: requested.to_string(),
                },
                GetTransactionResponse {
                    transaction: reply,
                    height: 7,
                    ..Default::default()
                },
            )
            .await
            .expect("expect the request");
        sdk
    }

    #[tokio::test]
    async fn should_return_the_requested_transaction_whatever_the_case_of_its_id() {
        let (txid, bytes) = encoded_transaction(1);
        for requested in [txid.clone(), txid.to_uppercase()] {
            let sdk = sdk_answering(&requested, bytes.clone()).await;

            let fetched = sdk.get_transaction(&requested).await.unwrap().unwrap();
            assert_eq!(fetched.transaction.txid().to_string(), txid);
            assert_eq!(fetched.height, 7);

            let placement = sdk
                .get_transaction_placement(&requested, RequestSettings::default())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(placement.transaction.txid().to_string(), txid);
        }
    }

    #[tokio::test]
    async fn should_refuse_a_reply_holding_another_transaction() {
        let (txid, _) = encoded_transaction(1);
        let (other_txid, other_bytes) = encoded_transaction(2);
        let sdk = sdk_answering(&txid, other_bytes).await;

        let errors = [
            sdk.get_transaction(&txid).await.map(|_| ()).unwrap_err(),
            sdk.get_transaction_placement(&txid, RequestSettings::default())
                .await
                .map(|_| ())
                .unwrap_err(),
        ];
        for error in errors {
            assert!(!error.is_not_found(), "{error}");
            assert!(
                matches!(&error, Error::Generic(message) if message.contains(&other_txid)),
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_answer_none_for_an_empty_reply() {
        let (txid, _) = encoded_transaction(1);
        let sdk = sdk_answering(&txid, vec![]).await;
        assert!(sdk.get_transaction(&txid).await.unwrap().is_none());
    }

    fn assert_send<T: Send>(_: T) {}

    /// A host can wait for an asset lock proof on a task it spawns. Nothing here runs:
    /// compiling the call proves the bound.
    #[allow(dead_code)]
    fn asset_lock_proof_wait_is_send(
        sdk: &Sdk,
        stream: dapi_grpc::tonic::Streaming<TransactionsWithProofsResponse>,
        transaction: &Transaction,
    ) {
        assert_send(sdk.wait_for_asset_lock_proof_for_transaction(stream, transaction, None));
    }
}
