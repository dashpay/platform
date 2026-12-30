# rs-scripts

Utility scripts for debugging and inspecting Dash Platform data.

## decode-document

Decodes a hex or base64-encoded platform document into human-readable output. Uses the actual platform deserialization code, so it handles all document format versions correctly.

### Usage

```bash
cargo run -p rs-scripts --bin decode-document -- <DOC_BYTES> [OPTIONS]
```

### Options

| Option | Required | Description |
|--------|----------|-------------|
| `-c, --contract` | yes | System data contract name or ID (base58/base64/hex) |
| `-d, --doc-type` | yes | Document type name within the contract |
| `-f, --format` | no | Input encoding: `base64`, `hex`, or `auto` (default: `auto`) |

### Supported contracts

`withdrawals`, `dpns`, `dashpay`, `masternode-reward-shares`, `feature-flags`, `wallet-utils`, `token-history`, `keyword-search`

You can also pass the contract ID directly instead of a name (you'll need `-d` to specify the document type):
```bash
# base58
cargo run -p rs-scripts --bin decode-document -- -c 4fJLR2GYTPFdomuTVvNy3VRrvWgvkKPzqehEBpNf2nk6 -d withdrawal "base64data..."
# base64
cargo run -p rs-scripts --bin decode-document -- -c "NmK7YeF/rj6ilM9gMZf7CqttURgL2LYQTElEpi/i2X8=" -d withdrawal "base64data..."
# hex
cargo run -p rs-scripts --bin decode-document -- -c 3662bb61e17fae3ea294cf603197fb0aab6d51180bd8b6104c4944a62fe2d97f -d withdrawal "base64data..."
```

### Examples

Decode a withdrawal document:
```bash
cargo run -p rs-scripts --bin decode-document -- -c withdrawals -d withdrawal "AgIintqUs1vl..."
```

Decode a DPNS domain document:
```bash
cargo run -p rs-scripts --bin decode-document -- -c dpns -d domain "base64data..."
```

Pipe from a gRPC query (decode each document from the response):
```bash
echo '{"v0":{"prove":false,"data_contract_id":"NmK7YeF/rj6ilM9gMZf7CqttURgL2LYQTElEpi/i2X8=","document_type":"withdrawal","where":"gYNmc3RhdHVzYT0C","limit":10}}' \
  | grpcurl -insecure -import-path packages/dapi-grpc/protos -d @ \
    -proto platform/v0/platform.proto \
    <node-ip>:443 org.dash.platform.dapi.v0.Platform/getDocuments \
  | jq -r '.v0.documents.documents[]' \
  | while read doc; do
      cargo run -p rs-scripts --bin decode-document -- -c withdrawals -d withdrawal "$doc"
      echo "---"
    done
```

## register-contract

Registers a data contract on Dash Platform from a JSON file.

The script fetches the supplied identity, finds which of its public keys
corresponds to the supplied private key, and broadcasts a
`DataContractCreate` state transition. The `id` and `ownerId` fields in
the JSON file are overridden: the on-chain contract id is regenerated
deterministically from `(identity_id, identity_nonce)` and the owner is
set to `--identity`, so fixture contracts under
`packages/rs-drive/tests/supporting_files/contract/` work as-is.

### Usage

```bash
cargo run -p rs-scripts --bin register-contract -- \
  -c <CONTRACT_FILE> \
  -i <IDENTITY_ID> \
  -k <PRIVATE_KEY> \
  -a <DAPI_ADDRESS> \
  [-n testnet|mainnet|devnet|regtest] \
  [--devnet <DEVNET_NAME>]
```

| Option | Required | Description |
|--------|----------|-------------|
| `-c, --contract` | yes | Path to the contract JSON file |
| `-i, --identity` | yes | Identity id (base58) that will own the new contract |
| `-k, --private-key` | yes | Private key for that identity — WIF or 64-char hex |
| `-a, --address` | yes | DAPI address, e.g. `https://52.12.176.90:1443` |
| `-n, --network` | no | `mainnet` \| `testnet` \| `devnet` \| `regtest` (default: `testnet`) |
| `--devnet` | no | Devnet name (only with `--network devnet`) |

The private key must correspond to an `AUTHENTICATION` + `CRITICAL` +
`ECDSA_SECP256K1` key on the identity — that's the only key shape DPP
accepts on a contract-create signature.

The file is registered as written. A network from protocol version 12 does
not register a contract config whose `$formatVersion` is `"0"`, and the
transition is refused before it is signed. Two kinds of file hold one:

- A file whose own top-level `$formatVersion` is `"0"` and that has no
  `config`. Give it one the network registers, beside its other top-level
  fields:

  ```json
  "config": { "$formatVersion": "1", "sizedIntegerTypes": false }
  ```

  Settings the `config` leaves out take their defaults, and
  `sizedIntegerTypes: false` keeps every integer property a 64-bit integer,
  as such a file has them.
- A file with a `config` whose `$formatVersion` is `"0"`. Change that to
  `"1"`, keep the settings it has, and add `"sizedIntegerTypes": false`.

A file whose top-level `$formatVersion` is `"1"` or later and that has no
`config` needs no change: it is read with a config the network registers,
which sizes integer properties by their bounds. Adding the line above to it
would turn those into 64-bit integers.

### Example

Register the `family` fixture contract under a testnet identity:

```bash
cargo run -p rs-scripts --bin register-contract -- \
  -c packages/rs-drive/tests/supporting_files/contract/family/family-contract.json \
  -i HccabTZZpMEDAqU4oQFk3PE47kS6jDDmCjoxR88gFttA \
  -k cTPVy... \
  -a https://52.12.176.90:1443
```

## protocol-16-features

Exercises what protocol version 16 adds, one scenario at a time, against a running network: a devnet, or a local network after its upgrade. Each scenario prints what it sends and what the network answered: `ACCEPTED`, or `REFUSED` with the consensus error code where the refusal carries one.

The answer is the network's. A transition is built with DPP and sent to one node as it is, with none of the SDK's checks before the broadcast, so a refusal is a node's and never the client's. What the client's own structure check says of the transition is printed, and decides nothing.

| Exit status | Meaning |
|-------------|---------|
| 0 | The network's answer is the expected one |
| 1 | The script could not run the scenario: a usage error, a bad argument, no identity, no key |
| 2 | The network answered, and not as expected |
| 3 | The network gave no answer: the transition could not be made (`NOT SENT`), or it was sent and its result is not known (`UNKNOWN`). After `UNKNOWN`, check what the network holds before sending again |

It works on an identity `register-identity` registered, read from that script's credentials file. From protocol version 16 `register-identity` registers the identity with an ML_DSA_65_ECDSA_P384 master key and ML_DSA_65 keys, as a wallet does (the network still takes secp256k1 keys for now, but the tool registers post-quantum ones), and writes the seed of each ML_DSA_65 key to the credentials file as `IDENTITY_KEY_<id>_SEED_HEX` and the 80 byte private key of the master key as `IDENTITY_KEY_<id>_PRIVATE_KEY_HEX`; a key of any other type keeps its `IDENTITY_KEY_<id>_WIF` line. A private key the file holds is used only when it is the private key of the identity's key of that id.

That identity has no transfer key, which a transfer from it needs: add one with `add-key --purpose transfer` before the first `fund-address`, of a key type the network takes: `--key-type 5` (ML_DSA_65) from protocol version 16, `--key-type 0` (secp256k1) before it. `fund-address` prints the command for the network's version when the key is missing.

### Usage

```bash
export CORE_RPC_PASSWORD=...
cargo run -p rs-scripts --bin protocol-16-features -- \
  --address https://127.0.0.1:2443 --network regtest --creds identity.env \
  [--expect-error-code <CODE> | --expect-refusal] <SCENARIO> [OPTIONS]
```

| Option | Required | Description |
|--------|----------|-------------|
| `-a, --address` | yes | DAPI addresses, comma separated |
| `-n, --network` | no | `mainnet`, `testnet`, `devnet` or `regtest` (default: `regtest`) |
| `--core-host`, `--core-port`, `--core-rpc-user` | no | Dash Core RPC, which the SDK reads quorum public keys from. The password is read from `CORE_RPC_PASSWORD` |
| `--creds` | yes | The credentials file `register-identity` wrote. Keys this script generates are appended to it before they are used, and never printed |
| `--expect-error-code` | no | The consensus error code the network is expected to refuse with |
| `--expect-refusal` | no | The network is expected to refuse, with any consensus error code or with none. A node turns away a transition over the size limit before any consensus check, so that refusal carries no code. With neither option the transition is expected to be accepted |

### Scenarios

| Scenario | What it sends |
|----------|---------------|
| `status` | Nothing: prints the protocol version and where each emergency switch stands |
| `add-key --key-type <N>` | An identity update adding one key of key type `N`, with its proof of possession where the type has one. `--purpose`, `--security-level`, `--expires-in-seconds` (a temporary key) and `--total-budget` (in credits) choose the rest. From protocol version 16 a temporary classical key (an ECDSA_P384 key above MEDIUM with an expiry) lasts at most 14 days and needs a budget of at most 10 Dash |
| `fund-address` | A credit transfer from the identity to new addresses: `--kind p2pqkh` (with `--count` for several in one transition), `--kind p2pqsh` (a set of `--keys` keys with a `--threshold`), or `--kind p2pkh`, a classical address. Signed with the identity's first transfer key, or with `--signing-key-id` |
| `spend-addresses --from <N,...>` | A transfer from addresses this script made, with the `--witness` form of a `P2pqkh` input: `carry` (the public key), `store` (the public key, with the request to store it) or `stored` (no public key, verified with the stored one). The credits go to a new `P2pqkh` address, or with `--to p2pkh` to a classical address |
| `emergency-switch --switch <ID> --pro-tx-hash <HEX>` | A masternode's flip of an emergency switch, or with `--withdraw` the withdrawal of its flip. The voting key is read from `MASTERNODE_VOTING_KEY_WIF` |

Every address the script makes gets a number, the next after the last the credentials file holds, and the command that made it prints it: `fund-address` for each address it funds, and `spend-addresses` for the new address it pays. Two runs on one credentials file never take the same number.

A classical (`P2pkh`) address the script makes is the hash of a secp256k1 key it writes to the credentials file like any other, under a number. Protocol version 16 refuses it as a receiver; where a network does take it (protocol version 15, with a transfer key added by `add-key --key-type 0 --purpose transfer --security-level critical`), the credits are spent with `spend-addresses --from <N>`: with `--to p2pkh` while the network still runs protocol version 15, which knows no `P2pqkh` receiver, and as it is once the network runs 16.

A transfer is `ACCEPTED` when the proved state shows it: each new address holding what was sent to it, and each input at the nonce the transfer spent it at.

### Examples

```bash
# Each new key type, as a key the identity then holds
for type in 5 8 9 11 12; do
  protocol-16-features ... add-key --key-type $type --security-level critical
done
protocol-16-features ... add-key --key-type 6 --purpose encryption --security-level medium
protocol-16-features ... add-key --key-type 10 --security-level medium

# A secp256k1 key is still taken, with or without an expiry, and as a master key too
protocol-16-features ... add-key --key-type 0
protocol-16-features ... add-key --key-type 0 --security-level master
# Another classical key is refused, a temporary P-384 key is not, if it has a budget of at most 10 Dash
protocol-16-features ... --expect-error-code 10541 add-key --key-type 10
# So is a master key that rests on ML-DSA alone
protocol-16-features ... --expect-error-code 10543 add-key --key-type 5 --security-level master
protocol-16-features ... --expect-error-code 10542 add-key --key-type 10 --expires-in-seconds 3600
protocol-16-features ... add-key --key-type 10 --expires-in-seconds 3600 --total-budget 100000000000

# A transfer key, which every fund-address below signs with
protocol-16-features ... add-key --key-type 5 --purpose transfer --security-level critical

# A P2pqkh address: funded (address 1), spent with its key carried and stored, then with the
# stored key. Each spend pays a new address (2, then 3)
protocol-16-features ... fund-address
protocol-16-features ... spend-addresses --from 1 --witness store
protocol-16-features ... spend-addresses --from 1 --witness stored

# A key set (address 4, its spend paying address 5), and a classical receiver (address 6),
# which is refused
protocol-16-features ... fund-address --kind p2pqsh --keys 3 --threshold 2
protocol-16-features ... spend-addresses --from 4
protocol-16-features ... --expect-error-code 10830 fund-address --kind p2pkh

# Thirteen addresses (7 to 19). Twelve inputs fit a transition; thirteen pass the 65,535 byte
# limit, and the node turns the transition away with no consensus error code
protocol-16-features ... fund-address --count 13
protocol-16-features ... spend-addresses --from 7,8,9,10,11,12,13,14,15,16,17,18
protocol-16-features ... --expect-refusal spend-addresses --from 7,8,9,10,11,12,13,14,15,16,17,18,19
```

The address numbers above are those of a credentials file that held no address before. Read each from what the command before printed.

### What it does not cover

- A transition signed with one of the new keys other than the identity's master key: `add-key` shows that the network verifies the new key's proof of possession, which is a signature of its scheme, and `fund-address --signing-key-id` signs the transfer with a key added for the `transfer` purpose. An ECDSA_P384 key is allowed for authentication only, so no scenario signs with one.
- A masternode vote on a contested name or a yes/no poll. `emergency-switch` is a masternode vote.
- Spending, after the upgrade, from a `P2pkh` address funded before it. The script can send both halves (`fund-address --kind p2pkh` while the network runs protocol version 15, `spend-addresses --from <N>` once it runs 16), and nothing here runs them across an upgrade.
