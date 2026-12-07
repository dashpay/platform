# wasm-drive-verify

WASM bindings for the proof verification functions of the rs-drive crate, for JavaScript and
TypeScript applications that verify proofs from Dash Platform.

## Installation

```bash
npm install wasm-drive-verify
```

The package is an ES module. It runs in Node.js 22 or later and in browsers. The wasm is inlined
in the package's JavaScript, so a bundler needs no wasm configuration.

## Entry points

| Import | Holds |
|---|---|
| `wasm-drive-verify` | every function below, and `init` |
| `wasm-drive-verify/identity` | identities, balances, keys, nonces and public key hash lookups |
| `wasm-drive-verify/document` | document queries and single documents |
| `wasm-drive-verify/contract` | data contracts, contract history and contract ranges |
| `wasm-drive-verify/tokens` | token balances, infos, statuses, prices and distributions |
| `wasm-drive-verify/governance` | groups, voting, epochs, upgrades and system values |
| `wasm-drive-verify/transitions` | state transition execution, and the queries it builds on |
| `wasm-drive-verify/raw` | the wasm-bindgen bindings, synchronous, with every class they return |

Every function of the first seven is `async`: its first call loads the wasm, once for all of
them, and each call then runs the binding of the same name with the same arguments. Each has
its binding's TypeScript signature, with the result wrapped in a `Promise`. The entry points
organize the API; they share one wasm module, so importing fewer of them does not make it
smaller.

## Usage

```javascript
import { verifyFullIdentityByIdentityId } from 'wasm-drive-verify/identity';
import { verifyContract } from 'wasm-drive-verify/contract';

const identityResult = await verifyFullIdentityByIdentityId(
  proofBytes,
  false, // is_proof_subset
  identityIdBytes,
  platformVersion,
);

const contractResult = await verifyContract(
  proofBytes,
  undefined, // contract_known_keeps_history
  false, // is_proof_subset
  false, // in_multiple_contract_proof_form
  contractIdBytes,
  platformVersion,
);
console.log('Root hash:', contractResult.root_hash);
```

### Synchronous calls

`wasm-drive-verify/raw` exports the bindings themselves. They run once the wasm is loaded, by
`init` or by the first call of an `async` function, as both share one instance:

```javascript
import { init } from 'wasm-drive-verify';
import { verifyContract } from 'wasm-drive-verify/raw';

await init();
const result = verifyContract(proofBytes, undefined, false, false, contractIdBytes, platformVersion);
```

`init()` loads the inlined wasm. `init({ module_or_path })` loads `module_or_path` instead: a
URL, a `Response`, bytes or a compiled `WebAssembly.Module`. For an application that serves the
wasm file separately, it is `wasm-drive-verify/raw/wasm_drive_verify_bg.wasm`.

### Non-unique public key hash lookup

```javascript
import { verifyFullIdentityByNonUniquePublicKeyHash } from 'wasm-drive-verify/identity';

const result = await verifyFullIdentityByNonUniquePublicKeyHash(
  proofBytes, publicKeyHashBytes, startAfterBytes, producerProtocolVersion, verificationProtocolVersion,
);
```

This verifier accepts one complete GroveDB proof blob: the standard `Proof`
of a V1 answer. It proves the first matching identity after the exclusive cursor,
including its keys, balance and revision, or complete absence. It does not accept
a V0 answer, which carries separate index and identity proofs. The SDK sends V0
until it has verified a signed answer from protocol 14 or later. For a V0 answer,
the proof that `getIdentityByNonUniquePublicKeyHashWithProofInfo` returns is the
index proof alone, and this function cannot verify it.
The producer version is the authenticated response metadata protocol version.
The verification version is the caller's security table, normally latest supported
and never below its verification floor. Authenticate the returned root and
metadata against a trusted signed block separately; this
standalone function does not verify the quorum signature. High-level SDK proof
verification also authenticates the root and metadata.

### Contracts: check the root before a contract is built

`verifyContract`, `verifyContractHistory` and `verifyContractsByRange` build each contract a
proof carries before they return, so before the caller can check the root hash against a
signed block. These functions do not check the quorum signature. To build a contract only
from a proof the network signed, verify for the bytes first:

```javascript
import { verifyContractBytes, dataContractFromProvedBytes } from 'wasm-drive-verify/contract';

const { root_hash, contract_bytes } = await verifyContractBytes(
  proofBytes,
  undefined, // contract_known_keeps_history
  false, // is_proof_subset
  false, // in_multiple_contract_proof_form
  contractIdBytes,
  platformVersion,
);

// Authenticate root_hash and the response metadata against a trusted signed block here.

const contract = contract_bytes === undefined
  ? null
  : await dataContractFromProvedBytes(contract_bytes, platformVersion);
```

Build with the platform version the bytes were verified with. It decides the formats a
contract may be stored in and the size it is held to, so another version can refuse bytes
the first one verified, or read them under other limits.

`verifyContractHistoryBytes` gives each revision's bytes under its date; build a revision
with `dataContractFromProvedBytes` too. `verifyContractsByRangeBytes` gives
`[contractId, contractBytes]` rows; build a row with
`dataContractFromProvedRangeRow(contractId, contractBytes, platformVersion)`, which takes the
row's contract id and refuses a contract that carries another id than the one it was proved
under, as `verifyContractsByRange` does.

The proof of a contract create or update carries the contract too. Before
`verifyStateTransitionWasExecutedWithProof`, call
`verifyStateTransitionProofRootBeforeContractBuild(stateTransition, proofBytes, platformVersion)`
from `wasm-drive-verify/transitions`: it gives the root hash with nothing built, or `undefined`
for a transition of another kind. Check that root hash, then verify the proof.

### Vec and Map variants

Functions that return several entries come in two variants:

- **Vec**: an array of `[key, value]` pairs
- **Map**: an object keyed by the hex or string form of each key

```javascript
import {
  verifyFullIdentitiesByPublicKeyHashesVec,
  verifyFullIdentitiesByPublicKeyHashesMap,
} from 'wasm-drive-verify/identity';

// [[publicKeyHash, identity], ...]
const vecResult = await verifyFullIdentitiesByPublicKeyHashesVec(proofBytes, hashes, platformVersion);

// { "hex_key": identity, ... }
const mapResult = await verifyFullIdentitiesByPublicKeyHashesMap(proofBytes, hashes, platformVersion);
```

## Building from source

```bash
yarn build # the wasm (./build.sh), then the package's dist/ (scripts/bundle.cjs)
yarn test  # the bundler's checks, and the packed package where dist/ is built
```

`scripts/bundle.cjs` writes each entry point from the functions the bindings export, by the
source directory that binds them. A function that no entry point holds stops the build: add
its source directory to `MODULES` in that script.

## License

MIT
