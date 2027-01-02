# dash-contract-example

A score board: a contract of two modules with a predicate and calls between contracts.

- `interface` declares what the modules ask of each other.
- `points` is a module that computes and stores nothing.
- `scores` stores the documents, offers the methods, judges what users write, and calls another
  deployment of the same contract.

```sh
cd packages/dash-contract-example
cargo test                    # the logic, as ordinary Rust
cargo dash-contract build     # the package, in target/dash-contract/package
```

`packages/rs-dash-contract-test/tests` runs the built modules in DashVM, and, with the feature
`platform`, deploys the contract twice and has one call the other.

The workspace is its own, because its members are built for DashVM. They are not published.
