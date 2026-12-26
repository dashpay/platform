//! What the `from_proof` target runs an input through: the recorded answers it starts from,
//! the verification of a mutated one, and the check of what the verifier accepted.

pub mod cases;
pub mod mutate;

use std::path::Path;
use std::sync::{Arc, LazyLock};

use cases::{Case, Contracts, Provider};
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::prelude::DataContract;
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dpp::version::PlatformVersion;
use drive::grovedb::operations::proof::LayerProof;
use drive_proof_verifier::Error;

/// Written by the seed generator, see the README.
const SEEDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/seeds");

/// An answer Drive gave, signed by the test quorum.
struct Answer {
    case: Case,
    response: Vec<u8>,
    proof: Proof,
    metadata: ResponseMetadata,
    /// The facts the answer proves.
    proven: Vec<String>,
}

struct Seeds {
    answers: Vec<Answer>,
    contracts: Contracts,
    quorum_key: [u8; 48],
    platform_version: &'static PlatformVersion,
    /// The root hash the quorum signed, which every recorded proof rebuilds.
    root_hash: [u8; 32],
    /// The recorded proofs, for the mutator to take layers from.
    layers: Vec<LayerProof>,
}

static SEEDS_READ: LazyLock<Seeds> = LazyLock::new(Seeds::read);

impl Seeds {
    fn read() -> Self {
        let platform_version = PlatformVersion::latest();
        let contracts: Contracts = std::fs::read_dir(format!("{SEEDS}/contracts"))
            .unwrap_or_else(|error| panic!("generate the seeds first, see the README: {error}"))
            .map(|entry| {
                let path = entry.expect("a directory entry").path();
                let contract = DataContract::versioned_deserialize_untrusted(
                    &read(&path),
                    false,
                    platform_version,
                )
                .expect("a recorded contract decodes");
                let name = path.file_name().expect("a file name").to_string_lossy();
                (name.into_owned(), Arc::new(contract))
            })
            .collect();
        let mut seeds = Seeds {
            answers: Vec::new(),
            quorum_key: read(format!("{SEEDS}/quorum-key"))
                .try_into()
                .expect("a quorum key is 48 bytes"),
            platform_version,
            root_hash: [0; 32],
            layers: Vec::new(),
            contracts,
        };
        for case in cases::cases(&seeds.contracts, platform_version) {
            let response = read(format!("{SEEDS}/answers/{}", case.name));
            let (proof, metadata) = case.signed_parts(&response);
            let proven = case
                .verify(platform_version, &response, &seeds.provider(true))
                .unwrap_or_else(|error| panic!("the answer to {} fails: {error}", case.name));
            let layers = mutate::decode(&proof.grovedb_proof)
                .unwrap_or_else(|| panic!("the proof of {} does not decode", case.name));
            let mut rehashed = layers.clone();
            rehashed.iter_mut().for_each(|layer| {
                mutate::rehash(layer);
            });
            assert_eq!(
                mutate::encode(rehashed),
                proof.grovedb_proof,
                "hashing the unchanged proof of {} again must not change it",
                case.name
            );
            for layer in layers {
                let root_hash = mutate::root_hash(&layer).expect("the root layer is a Merk proof");
                assert!(
                    seeds.layers.is_empty() || seeds.root_hash == root_hash,
                    "{} proves another state",
                    case.name
                );
                seeds.root_hash = root_hash;
                seeds.layers.push(layer);
            }
            seeds.answers.push(Answer {
                case,
                response,
                proof,
                metadata,
                proven,
            });
        }
        seeds
    }

    fn provider(&self, knows_quorum: bool) -> Provider<'_> {
        Provider {
            contracts: &self.contracts,
            quorum_key: knows_quorum.then_some(self.quorum_key),
        }
    }
}

/// Splits an input into the answer it replaces the proof of and that proof, see [`cases::input`].
fn parse<'a>(seeds: &'static Seeds, input: &'a [u8]) -> Option<(&'static Answer, &'a [u8])> {
    let end = input.iter().position(|byte| *byte == 0)?;
    let answer = seeds
        .answers
        .iter()
        .find(|answer| answer.case.name.as_bytes() == &input[..end])?;
    Some((answer, &input[end + 1..]))
}

fn read(path: impl AsRef<Path>) -> Vec<u8> {
    let path = path.as_ref();
    std::fs::read(path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; generate the seeds, see the README",
            path.display()
        )
    })
}

/// Verifies `input`. Panics when the verifier accepts a fact the recorded answer does not prove:
/// both proofs rebuild the root hash the quorum signed, so one state would hold two answers.
pub fn run(input: &[u8]) {
    let seeds = &*SEEDS_READ;
    let Some((answer, grovedb_proof)) = parse(seeds, input) else {
        return;
    };
    let proof = Proof {
        grovedb_proof: grovedb_proof.to_vec(),
        ..answer.proof.clone()
    };
    let response = answer
        .case
        .with_signed_parts(&answer.response, &proof, &answer.metadata);

    // The signature is checked last and costs more than everything before it, so the quorum's
    // key is withheld from most proofs of a root it did not sign.
    let signed = mutate::decode(grovedb_proof).is_none_or(|layers| {
        layers
            .iter()
            .all(|layer| mutate::root_hash(layer).is_none_or(|root| root == seeds.root_hash))
    });
    let provider = seeds.provider(signed || input.len().is_multiple_of(32));
    let proven = match answer
        .case
        .verify(seeds.platform_version, &response, &provider)
    {
        Ok(proven) => proven,
        // Returned once the signature is verified, so they state something about the state too
        Err(error @ (Error::UnusableVerifiedResult { .. } | Error::StaleDataContract { .. })) => {
            vec![error.to_string()]
        }
        Err(_) => return,
    };
    assert!(
        proven.iter().all(|fact| answer.proven.contains(fact)),
        "{}: a proof of the signed root was accepted for\n{proven:?}\nwhere the state holds\n{:?}",
        answer.case.name,
        answer.proven
    );
}

/// Mutates the first `size` bytes of `data`, returning the new size.
pub fn mutate(data: &mut [u8], size: usize, max_size: usize, seed: u32) -> usize {
    let seeds = &*SEEDS_READ;
    // libFuzzer goes on from the inputs that found new code, which are hardly ever of the
    // requests with short answers. Starting over gives every request its share.
    let start_over = seed.is_multiple_of(3);
    let random = &seeds.answers[(seed / 3) as usize % seeds.answers.len()];
    let (mut answer, proof) = parse(seeds, &data[..size])
        .filter(|_| !start_over)
        .unwrap_or((random, &random.proof.grovedb_proof));
    if seed.is_multiple_of(64) {
        // Some proofs answer more than one request.
        answer = random;
    }
    let name = answer.case.name;
    let max_proof_size = max_size.saturating_sub(cases::input(name, &[]).len());
    let mutated = cases::input(
        name,
        &mutate::mutate(proof, &seeds.layers, max_proof_size, seed),
    );
    if mutated.len() > max_size {
        return libfuzzer_sys::fuzzer_mutate(data, size, max_size);
    }
    data[..mutated.len()].copy_from_slice(&mutated);
    mutated.len()
}
