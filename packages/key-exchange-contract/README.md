# Key Exchange Contract

Two identities can establish one shared secret and use it across applications.
The contract has one private document type, `keyExchange`. Each entry is 5,120
bytes, paid for from the shielded pool and appended to one of 256 buckets.
There is no public exchange type or index of the parties.

The contract activates at protocol version 16, both at genesis and on upgrade.
Its ID on every network is `8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`.

## Writing and reading exchanges

The recipient registers a `DECRYPTION` key of type `ML_KEM_768_ECDH_P384` bound
to `keyExchange`. The sender checks the key, encapsulates to it and signs with
an `ML_DSA_65_ECDSA_P384` authentication key at `HIGH` or `CRITICAL` level.
Senders without an eligible hybrid key must add one. After decryption the
wallet verifies both signature components. The two parties can then derive
application keys from the same secret. The recipient needs no second exchange
to reply.

The type declares one property, `exchangeId`, because a private type must
declare one to register. The entry does not hold it: each party derives the
32-byte ID from the exchange's secret. The key exchange guide defines the entry
format, not the generic private-document encoding. Clients authenticate the
envelope, check the identities and key IDs, and keep the ID private. The chain
checks the size and destination store. It cannot check the contents. The
bucket, timing and number of entries remain visible.

Wallets use 16 sender rows and 16 recipient columns. Scan one column for
incoming entries and add the outgoing row for recovery. Use verified bucket
counts to decide which entry pages to fetch. See the
[key exchange guide](../../docs/protocol/key-exchange.md) for the wallet
conventions, recovery and application keys.

## Install

```sh
npm install @dashevo/key-exchange-contract
```

## License

[MIT](LICENSE) © Dash Core Group, Inc.
