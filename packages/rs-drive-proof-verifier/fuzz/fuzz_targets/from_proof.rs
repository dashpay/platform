//! Verifies mutated answers to every proved request, see the README.

#![no_main]

use drive_proof_verifier_fuzz::{mutate, run};
use libfuzzer_sys::{fuzz_mutator, fuzz_target};

fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    mutate(data, size, max_size, seed)
});

fuzz_target!(|data: &[u8]| run(data));
