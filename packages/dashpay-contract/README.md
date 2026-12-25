# DashPay Contract

[![NPM Version](https://img.shields.io/npm/v/@dashevo/dashpay-contract)](https://www.npmjs.com/package/@dashevo/dashpay-contract)
[![Build Status](https://github.com/dashpay/platform/actions/workflows/release.yml/badge.svg)](https://github.com/dashpay/platform/actions/workflows/release.yml)
[![Release Date](https://img.shields.io/github/release-date/dashpay/platform)](https://github.com/dashpay/platform/releases/latest)
[![license](https://img.shields.io/github/license/dashevo/dashpay-contract.svg)](LICENSE)
[![standard-readme compliant](https://img.shields.io/badge/readme%20style-standard-brightgreen)](https://github.com/RichardLitt/standard-readme)

Reference contract of the DashPay Application Contract 

DashPay allows Dash user to create a DashPay profile on the Platform chain.   
This profile can be used to interact with other DashPay profiles, may it be for the purpose of sending/receiving transactions without having to go around the process of querying the public address of the recipient.  

## Table of Contents
- [Install](#install)
- [Usage](#usage)
- [API](#api)
- [Contributing](#contributing)
- [License](#license)

## Install

Ensure you have the latest [NodeJS](https://nodejs.org/en/download/) installed.

#### From repository

Clone the repo:

```shell
git clone https://github.com/dashevo/dashpay-contract
```

Install npm packages:

```shell
npm install
```

#### From NPM

```sh
npm install @dashevo/dashpay-contract
```

## Usage


#### Publish the contract 

```shell
npm run publish-contract
```

#### Running the tests

To run tests, simply run

```shell
npm test
```

## Design notes

- Count proofs are public. Never add a countable index on `contactRequest` that groups by sender under a recipient, such as `[toUserId, $ownerId]`: it would let anyone list who contacted whom, with counts. A count keyed on `toUserId` alone reveals only a total.
- Ignoring a sender is local to each device. If it ever syncs across devices, it must be one list the owner encrypts to themselves, not a `contactInfo` document per ignored sender. A `contactInfo` about someone who is not a contact exists publicly, and its creation time lines up with the incoming `contactRequest`, which reveals who was ignored.

- `privateContactRequestV2` entries are keyed by a key exchange between the two identities. Every entry written under an exchange, by either party, goes to the exchange's own bucket: the initiator's row and the recipient's column of the key exchange contract's 256 (the repository's `docs/protocol/key-exchange.md`, "Choosing the bucket"). Both parties know that bucket, so a reader reads the same 31 bucket numbers it reads for exchanges, in DashPay's own stores. A request's contents are known only to the two identities, and its entry names neither. The contract, the type, the bucket and the encrypted entries of an append are public. The node serving the reads sees which pages of which stores a wallet asks for, and can link the wallet's key exchanges to both identities, because the wallet fetches their keys to check an exchange ("What the serving node learns" in the same document); a wallet that must hide its contacts reads through a node it trusts. The chain does not check the bucket: it is a rule every client must follow.
- `addressRoots` holds 16 script tree roots, each paid as `OP_2 <root>`. A payer pays the lowest of the 16 it has seen no payment to (an output in the mempool or on chain). Once all 16 have been paid, it picks one of them uniformly at random for each payment. The payee watches all 16. That output type is not active on mainnet or testnet yet (dashpay/dips#202), so until it is, clients must not pay `addressRoots` there. A sender with no such addresses writes 16 all-zero roots, and a client never pays an all-zero root: no script tree has it, so the output could not be spent. A request's optional `shieldedAddress` is a separate destination, paid on Platform from the shielded pool, and does not wait for it.

## Contributing

Feel free to dive in! [Open an issue](https://github.com/dashpay/platform/issues/new/choose) or submit PRs.

## License

[MIT](LICENSE) © Dash Core Group, Inc.
