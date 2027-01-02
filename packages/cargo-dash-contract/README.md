# cargo-dash-contract

Builds, checks, tests, deploys and calls smart contracts for Dash Platform (protocol version 17
and later).

```sh
cargo install --path packages/cargo-dash-contract
rustup target add wasm32-unknown-unknown

cargo dash-contract new counter
cd counter
cargo dash-contract test
cargo dash-contract estimate
cargo dash-contract deploy --identity <id> --key-file key.wif
cargo dash-contract call <contract id> count.add --identity <id> --key-file key.wif
```

Results are printed to standard output as JSON. A private key is read from a file or from
`DASH_PRIVATE_KEY`, never from an argument. Commands use testnet unless `--network` says
otherwise. `cargo dash-contract <command> --help` has the options.

To work on a contract with an unreleased SDK, give `new` the `packages` directory of a checkout:
`cargo dash-contract new counter --sdk <checkout>/packages`.

The guide is [in the book](../../book/src/smart-contracts/writing-a-contract.md):
[deploying](../../book/src/smart-contracts/deploying.md) explains the workspace's settings, versions and
the vote of the evonodes.
