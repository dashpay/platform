# drive-proof-verifier fuzz target

`from_proof` is a [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) target that answers
Platform requests with mutated GroveDB proofs and passes them to the `FromProof`
implementations every SDK reads answers with. Those verify the proof and decode what it
proves before they check the quorum's signature, so all of that runs on bytes one node
chooses.

It looks for two things:

- **crashes**: a panic, a hang over 10 seconds or more than 2 GB of memory.
- **forgeries**: every recorded answer rebuilds one root hash, which the test quorum signed.
  When the verifier accepts a mutated proof, that proof rebuilds the same root, so every fact
  it proves must be one the recorded answer to the same request proves. Anything else would
  let a node prove what the state does not hold.

## How it works

| file | |
|---|---|
| `src/cases.rs` | the requests: every version the SDKs send of each proved one, and each kind of document query |
| `../../rs-drive-abci/src/query/proof_fuzz_seeds.rs` | fills a Drive state, answers and signs every request, records the answers |
| `src/mutate.rs` | the mutator |
| `src/lib.rs` | verifies an input and checks the result |

An input is the index of a request and a GroveDB proof.

**The mutator edits decoded proofs.** A GroveDB proof is a tree of Merk proofs, and each
commits to the root hashes of those below it. A changed byte breaks one of the hashes, and
GroveDB refuses the proof before Drive reads an element. The mutator changes elements, keys,
nodes and layers, or takes layers from the proofs of other requests, then usually hashes the
layers above again, as a forging node would. That is what brings malformed elements to
Drive's decoders. One time in four it leaves the hashes, which is what a forgery the verifier
must notice looks like. The layers without a Merk proof, shielded notes and private document
entries, are changed as bytes, and their parents' hashes stay as they were. A third of the
mutations start from the recorded answer to a random request, or libFuzzer would hardly
return to the requests with short answers.

**The signature is rarely checked.** It comes last and costs more than the rest, so the
quorum's key is withheld from most proofs of a root the quorum did not sign.

**Only the latest protocol version is verified**, the one the seeds are made at.

Not covered: the block proofs of `getBlocks`, `getOwnerTransactionsInBlock` and of the
receipts of `waitForStateTransitionResult`, the outcomes of most kinds of state transitions
(a credit transfer and a document create are), and the address branch proofs.

## Adding a request

Add a case to `cases.rs`, and the query answering it to the table in `proof_fuzz_seeds.rs`.
The drive-abci test `should_verify_the_answer_to_every_proved_request` checks that every
answer verifies, and fails for a new request, or a new version of one, without a case.

## Running

Needs a nightly toolchain at least as new as the `channel` in `rust-toolchain.toml` and
`cargo install cargo-fuzz`. The seeds are not committed: they are proofs of the current
format, made anew from the repository root. Delete `corpus/` when they change:

```bash
cargo test -p drive-abci --lib -- --ignored should_export_proof_fuzz_seeds
cd packages/rs-drive-proof-verifier/fuzz
cp ../../../Cargo.lock .   # the crate has no lock of its own
cargo +nightly fuzz run -s none from_proof -- -max_total_time=60 -timeout=10
```

`-s none` leaves out AddressSanitizer: the target runs about ten times faster, and Drive has no
unsafe code.

A crash is written to `artifacts/from_proof/`. Replay it with
`cargo +nightly fuzz run -s none from_proof artifacts/from_proof/<file>`, with the seeds of the run
that found it: CI uploads both together.

`.github/workflows/proof-verifier-fuzz.yml` fuzzes for 20 minutes every night and keeps the
corpus for the next, and for 2 minutes on a pull request that changes the target. The Rust
workspace workflow lints the crate and runs the drive-abci test.
