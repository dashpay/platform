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

Exercises what protocol version 16 adds, one scenario at a time, against a running network: a devnet, or a local network after its upgrade. Each scenario prints what it sends and what the network answered (`ACCEPTED`, or `REFUSED` with the consensus error code), and exits with zero when the answer is the expected one.

It works on an identity `register-identity` registered, read from that script's credentials file. From protocol version 16 `register-identity` registers the identity with ML_DSA_65 keys, since a new identity cannot hold classical ones, and writes each key's seed to the credentials file as `IDENTITY_KEY_<id>_SEED_HEX`.

### Usage

```bash
export CORE_RPC_PASSWORD=...
cargo run -p rs-scripts --bin protocol-16-features -- \
  --address https://127.0.0.1:2443 --network regtest --creds identity.env \
  [--expect-error-code <CODE>] <SCENARIO> [OPTIONS]
```

| Option | Required | Description |
|--------|----------|-------------|
| `-a, --address` | yes | DAPI addresses, comma separated |
| `-n, --network` | no | `mainnet`, `testnet`, `devnet` or `regtest` (default: `regtest`) |
| `--core-host`, `--core-port`, `--core-rpc-user` | no | Dash Core RPC, which the SDK reads quorum public keys from. The password is read from `CORE_RPC_PASSWORD` |
| `--creds` | yes | The credentials file `register-identity` wrote. Keys this script generates are appended to it before they are used, and never printed |
| `--expect-error-code` | no | The consensus error code the network is expected to refuse with. Without it the transition is expected to be accepted |

### Scenarios

| Scenario | What it sends |
|----------|---------------|
| `status` | Nothing: prints the protocol version and where each emergency switch stands |
| `add-key --key-type <N>` | An identity update adding one key of key type `N`, with its proof of possession where the type has one. `--purpose`, `--security-level` and `--expires-in-seconds` (a temporary key) choose the rest |
| `fund-address` | A credit transfer from the identity to new addresses: `--kind p2pqkh` (with `--count` for several in one transition), `--kind p2pqsh` (a set of `--keys` keys with a `--threshold`), or `--kind p2pkh`, a classical address |
| `spend-addresses --from <N,...>` | A transfer from addresses `fund-address` created, with the `--witness` form of a `P2pqkh` input: `carry` (the public key), `store` (the public key, with the request to store it) or `stored` (no public key, verified with the stored one). `--to p2pkh` pays a classical address |
| `emergency-switch --switch <ID> --pro-tx-hash <HEX>` | A masternode's flip of an emergency switch, or with `--withdraw` the withdrawal of its flip. The voting key is read from `MASTERNODE_VOTING_KEY_WIF` |

### Examples

```bash
# Each new key type, as a key the identity then holds
for type in 5 8 9 11 12; do
  protocol-16-features ... add-key --key-type $type --security-level critical
done
protocol-16-features ... add-key --key-type 6 --purpose encryption --security-level medium
protocol-16-features ... add-key --key-type 10 --security-level medium

# A classical key is refused, a temporary P-384 key is not
protocol-16-features ... --expect-error-code 10541 add-key --key-type 0
protocol-16-features ... add-key --key-type 10 --expires-in-seconds 3600

# A P2pqkh address: funded, spent with its key carried and stored, then with the stored key
protocol-16-features ... fund-address
protocol-16-features ... spend-addresses --from 1 --witness store
protocol-16-features ... spend-addresses --from 1 --witness stored

# A key set, and a classical receiver, which is refused
protocol-16-features ... fund-address --kind p2pqsh --keys 3 --threshold 2
protocol-16-features ... spend-addresses --from 3
protocol-16-features ... --expect-error-code 10830 fund-address --kind p2pkh

# Twelve inputs fit a transition; thirteen pass the 65,535 byte limit
protocol-16-features ... fund-address --count 13
protocol-16-features ... spend-addresses --from 4,5,6,7,8,9,10,11,12,13,14,15
protocol-16-features ... --expect-error-code 10602 spend-addresses --from 4,5,6,7,8,9,10,11,12,13,14,15,16
```

### What it does not cover

- A transition signed with one of the new keys other than the identity's master key: `add-key` shows that the network verifies the new key's proof of possession, which is a signature of its scheme, and `fund-address --signing-key-id` signs the transfer with a key added for the `transfer` purpose. An ECDSA_P384 key is allowed for authentication only, so no scenario signs with one.
- A masternode vote on a contested name or a yes/no poll. `emergency-switch` is a masternode vote.
- Spending from a `P2pkh` address funded before protocol version 16.
