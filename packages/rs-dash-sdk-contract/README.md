# dash-sdk-contract

What a smart contract for Dash Platform is written with: `#[persistent]` types that are stored as
Platform documents, `#[entry]` methods, `#[predicate]` functions that judge what users write, and
`Context`, which reads and writes documents, moves credits and tokens, calls other contracts and
schedules calls. `no_std`.

Start a contract with [`cargo dash-contract new`](../cargo-dash-contract), read
[Writing a Contract](../../book/src/smart-contracts/writing-a-contract.md), and see
[`dash-contract-example`](../dash-contract-example) for one with several modules.
