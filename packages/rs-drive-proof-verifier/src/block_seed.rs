//! The seed of a block: what `getBlockSeed` answers.
//!
//! The quorum that commits a block signs its seed once the block is final. Platform draws the
//! `sys.random` values of the block's documents from it at the start of the next block, and a
//! client that holds the seed knows them before.

use crate::verify::{quorum_public_key, verify_quorum_signature};
use crate::{ContextProvider, Error};
use dapi_grpc::platform::v0::get_block_seed_response::Version;
use dapi_grpc::platform::v0::{GetBlockSeedResponse, Proof, ResponseMetadata};
use dpp::util::hash::{hash_double, hash_single};
use dpp::version::PlatformVersion;

/// The length of a block seed: a compressed BLS signature.
pub const BLOCK_SEED_LENGTH: usize = 96;

const REQUEST_ID_PREFIX: &[u8] = b"dpbseed";
const SIGN_BYTES_DOMAIN: &[u8] = b"dash-platform-block-seed-v1";

/// The version of the block that a verified answer with `metadata` is about: the rules its seed
/// is verified and its values are drawn by. [`Error::BlockSeedNotSupported`] if this build does
/// not know it; a node is then not to be asked for the seed.
pub fn block_seed_platform_version(
    metadata: &ResponseMetadata,
) -> Result<&'static PlatformVersion, Error> {
    PlatformVersion::get(metadata.protocol_version).map_err(|_| Error::BlockSeedNotSupported {
        block: metadata.protocol_version,
        supported: PlatformVersion::latest().protocol_version,
    })
}

/// Verify the answer of `getBlockSeed` for the block that `proof` and `metadata` are about,
/// and return the seed.
///
/// `proof` and `metadata` must be those of an answer that is already verified: they name the
/// chain, the height, the block and the quorum, whose key the provider gave then.
///
/// The seed must be the one of that very block. A chain that was rolled back and went on has two
/// blocks at a height, and the quorum may have signed a seed for each: only the one of the block
/// the proof is about gives the values the next block writes. So an answer that names another
/// block ID hash than the proof is refused. What it says about height and quorum is not used.
///
/// All of this holds at the protocol versions this build knows
/// ([`block_seed_platform_version`]). A later one may name the block of a seed differently.
pub fn verify_block_seed(
    response: &GetBlockSeedResponse,
    proof: &Proof,
    metadata: &ResponseMetadata,
    provider: &dyn ContextProvider,
) -> Result<[u8; BLOCK_SEED_LENGTH], Error> {
    block_seed_platform_version(metadata)?;
    let Some(Version::V0(answer)) = &response.version else {
        return Err(Error::EmptyVersion);
    };
    let quorum_hash: [u8; 32] = exact("quorum hash", &proof.quorum_hash)?;
    let block_id_hash: [u8; 32] = exact("block ID hash", &proof.block_id_hash)?;
    if answer.block_id_hash != block_id_hash {
        return Err(Error::ResponseDecodeError {
            error: format!(
                "the seed is of block {}, not of block {} that the proof is about",
                hex::encode(&answer.block_id_hash),
                hex::encode(block_id_hash),
            ),
        });
    }
    let seed: [u8; BLOCK_SEED_LENGTH] = exact("block seed", &answer.signature)?;
    let quorum_type = u8::try_from(proof.quorum_type).map_err(|_| Error::ResponseDecodeError {
        error: format!("quorum type out of range: {}", proof.quorum_type),
    })?;

    let public_key = quorum_public_key(
        provider,
        proof.quorum_type,
        quorum_hash,
        metadata.core_chain_locked_height,
    )?;
    let digest = sign_digest(
        &metadata.chain_id,
        metadata.height,
        &block_id_hash,
        quorum_type,
        &quorum_hash,
    );
    verify_quorum_signature(
        provider,
        proof.quorum_type,
        quorum_hash,
        metadata.core_chain_locked_height,
        &public_key,
        &digest,
        &seed,
    )?;
    Ok(seed)
}

fn exact<const N: usize>(name: &str, bytes: &[u8]) -> Result<[u8; N], Error> {
    bytes.try_into().map_err(|_| Error::ResponseDecodeError {
        error: format!("{name} has {} bytes, expected {N}", bytes.len()),
    })
}

/// The digest a block seed signs.
// TODO: replace with `tenderdash_abci::signatures::block_seed_sign_hash` once this branch
// depends on an rs-tenderdash-abci that has it.
fn sign_digest(
    chain_id: &str,
    height: u64,
    block_id_hash: &[u8; 32],
    quorum_type: u8,
    quorum_hash: &[u8; 32],
) -> [u8; 32] {
    let height = height.to_le_bytes();
    let request_id = hash_single([REQUEST_ID_PREFIX, &height].concat());
    let message = hash_single(
        [
            SIGN_BYTES_DOMAIN,
            &height,
            block_id_hash,
            chain_id.as_bytes(),
        ]
        .concat(),
    );
    let mut signed = vec![quorum_type];
    for hash in [quorum_hash, &request_id, &message] {
        signed.extend(hash.iter().rev());
    }
    hash_double(signed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_block_seed_response::GetBlockSeedResponseV0;
    use dash_context_provider::ContextProviderError;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
    use serde::Deserialize;
    use std::sync::Arc;

    /// A case of `types/testdata/block_seed_v1.json` of Tenderdash.
    #[derive(Deserialize)]
    struct Vector {
        name: String,
        chain_id: String,
        height: u64,
        block_id_hash: String,
        quorum_type: u32,
        quorum_hash: String,
        quorum_public_key: String,
        sign_hash: String,
        seed: String,
        refused_seeds: Vec<String>,
    }

    fn vectors() -> Vec<Vector> {
        #[derive(Deserialize)]
        struct File {
            vectors: Vec<Vector>,
        }
        let file: File =
            serde_json::from_str(include_str!("block_seed/vectors.json")).expect("vectors");
        assert_eq!(file.vectors.len(), 3);
        file.vectors
    }

    fn bytes(hex: &str) -> Vec<u8> {
        hex::decode(hex).expect("hex")
    }

    /// Knows the key of one quorum.
    struct OneQuorum {
        quorum_type: u32,
        quorum_hash: Vec<u8>,
        key: [u8; 48],
    }

    impl ContextProvider for OneQuorum {
        fn get_quorum_public_key(
            &self,
            quorum_type: u32,
            quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            if quorum_type == self.quorum_type && quorum_hash[..] == self.quorum_hash {
                Ok(self.key)
            } else {
                Err(ContextProviderError::InvalidQuorum("unknown".to_string()))
            }
        }

        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    struct Fixture {
        response: GetBlockSeedResponseV0,
        proof: Proof,
        metadata: ResponseMetadata,
        provider: OneQuorum,
    }

    impl Fixture {
        /// The answer for a vector's block, with a verified proof about it.
        fn new(vector: &Vector) -> Self {
            let quorum_hash = bytes(&vector.quorum_hash);
            Fixture {
                response: GetBlockSeedResponseV0 {
                    height: vector.height,
                    quorum_type: vector.quorum_type,
                    quorum_hash: quorum_hash.clone(),
                    block_id_hash: bytes(&vector.block_id_hash),
                    signature: bytes(&vector.seed),
                },
                proof: Proof {
                    quorum_hash: quorum_hash.clone(),
                    quorum_type: vector.quorum_type,
                    block_id_hash: bytes(&vector.block_id_hash),
                    ..Default::default()
                },
                metadata: ResponseMetadata {
                    height: vector.height,
                    chain_id: vector.chain_id.clone(),
                    protocol_version: 17,
                    ..Default::default()
                },
                provider: OneQuorum {
                    quorum_type: vector.quorum_type,
                    quorum_hash,
                    key: bytes(&vector.quorum_public_key).try_into().expect("a key"),
                },
            }
        }

        fn verify(&self) -> Result<[u8; BLOCK_SEED_LENGTH], Error> {
            let response = GetBlockSeedResponse {
                version: Some(Version::V0(self.response.clone())),
            };
            verify_block_seed(&response, &self.proof, &self.metadata, &self.provider)
        }
    }

    #[test]
    fn should_build_the_digest_tenderdash_and_core_sign() {
        for vector in vectors() {
            assert_eq!(
                sign_digest(
                    &vector.chain_id,
                    vector.height,
                    &bytes(&vector.block_id_hash).try_into().expect("32 bytes"),
                    u8::try_from(vector.quorum_type).expect("a type"),
                    &bytes(&vector.quorum_hash).try_into().expect("32 bytes"),
                )
                .to_vec(),
                bytes(&vector.sign_hash),
                "{}",
                vector.name
            );
        }
    }

    #[test]
    fn should_verify_the_seed_of_the_block_the_proof_is_about() {
        for vector in vectors() {
            assert_eq!(
                Fixture::new(&vector).verify().expect("verifies").to_vec(),
                bytes(&vector.seed),
                "{}",
                vector.name
            );
        }
    }

    /// The seed the quorum signed for a block that a rollback took back, served with a proof
    /// about the block that replaced it at that height.
    #[test]
    fn should_refuse_a_signed_seed_whose_block_id_hash_is_not_the_proofs() {
        for vector in vectors() {
            let mut fixture = Fixture::new(&vector);
            fixture.proof.block_id_hash = vec![0x11; 32];
            let error = fixture.verify().expect_err("another block");
            assert!(
                matches!(error, Error::ResponseDecodeError { .. }),
                "{}: {error}",
                vector.name
            );
        }
    }

    /// Whatever block ID hash the answer names: which one is right is not known.
    #[test]
    fn should_not_judge_a_seed_at_a_protocol_version_it_does_not_know() {
        let supported = PlatformVersion::latest().protocol_version;
        let mut fixture = Fixture::new(&vectors()[0]);
        fixture.metadata.protocol_version = supported + 1;
        for proven_hash in [fixture.proof.block_id_hash.clone(), vec![0x11; 32]] {
            fixture.proof.block_id_hash = proven_hash;
            let error = fixture.verify().expect_err("an unknown version");
            assert!(
                matches!(
                    error,
                    Error::BlockSeedNotSupported { block, supported: known }
                        if block == supported + 1 && known == supported
                ),
                "{error}"
            );
        }
    }

    #[test]
    fn should_refuse_a_seed_of_anything_else() {
        type Change = fn(&mut Fixture);
        let changes: [(&str, Change); 7] = [
            ("another block ID hash", |f| {
                f.response.block_id_hash[0] ^= 1
            }),
            ("another block ID hash in the proof too", |f| {
                f.response.block_id_hash[0] ^= 1;
                f.proof.block_id_hash = f.response.block_id_hash.clone();
            }),
            ("a short block ID hash", |f| {
                f.response.block_id_hash.pop();
            }),
            ("another height", |f| f.metadata.height += 1),
            ("another chain", |f| f.metadata.chain_id.push('x')),
            ("another quorum", |f| f.proof.quorum_hash[0] ^= 1),
            ("a short seed", |f| {
                f.response.signature.pop();
            }),
        ];
        for vector in vectors() {
            for (name, change) in changes {
                let mut fixture = Fixture::new(&vector);
                change(&mut fixture);
                assert!(fixture.verify().is_err(), "{}: {name}", vector.name);
            }
            for refused in &vector.refused_seeds {
                let mut fixture = Fixture::new(&vector);
                fixture.response.signature = bytes(refused);
                assert!(fixture.verify().is_err(), "{}: {refused}", vector.name);
            }
        }
    }

    /// What the node says about height and quorum is not what the seed is checked against.
    #[test]
    fn should_take_height_and_quorum_from_the_proof() {
        let vector = &vectors()[0];
        let mut fixture = Fixture::new(vector);
        fixture.response.height += 1;
        fixture.response.quorum_hash = vec![0; 32];
        fixture.response.quorum_type = 0;
        fixture.verify().expect("verifies");
    }
}
