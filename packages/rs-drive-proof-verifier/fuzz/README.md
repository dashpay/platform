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

An input is the name of a request in `cases.rs`, a zero byte and a GroveDB proof. Inputs are
kept for good, so renaming a request drops the ones it has.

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
format, made anew from the repository root:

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
that found it. It may be a way to forge a proof, so do not put it in a public issue, pull request
or corpus: report it privately.

## CI

`.github/workflows/proof-verifier-fuzz.yml` fuzzes for 20 minutes every night, and for 2 minutes
on a pull request that changes the target. The Rust workspace workflow lints the crate and runs
the drive-abci test.

The nightly run starts from the inputs in
[`dashpay/qa-assets`](https://github.com/dashpay/qa-assets), under
`fuzz_corpora/platform_from_proof`, and adds those that reach new code. It pushes them with the
`QA_ASSETS_TOKEN` secret of the `qa-assets` environment, a fine-grained token with write access
to the contents of that repository. A run that finds a crash adds nothing.

Logs and artifacts are public, so a run that finds a crash only says that it failed: the input and
the fuzzer's output stay on the runner and are gone with it. Fuzz locally, at the same commit and
from the kept inputs, to look for it. It may take longer than the run that found it did.

An input made with older seeds can no longer pass for a forgery, as its root is not the signed one,
but still reaches the decoders. To start from the kept inputs here, clone that repository and pass
both directories:

```bash
cargo +nightly fuzz run -s none from_proof corpus/from_proof \
  <qa-assets>/fuzz_corpora/platform_from_proof -- -max_total_time=60 -timeout=10
```
