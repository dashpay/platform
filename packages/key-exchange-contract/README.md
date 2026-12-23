# Key Exchange Contract

Two identities can establish one shared secret and use it across applications.
The contract has one private document type, `keyExchange`. Each entry is 1,371
bytes, paid for from the shielded pool and appended to one of 256 buckets.
There is no public exchange type or index of the parties.

The contract activates at protocol version 16, both at genesis and on upgrade.
Its ID on every network is `8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`.

## Writing and reading exchanges

The recipient registers a `DECRYPTION` key of type `ML_KEM_768_ECDH_P384` bound
to `keyExchange`. The sender checks the key, encapsulates to it and signs with
an `ECDSA_P384` authentication key at `MEDIUM` level with no expiry. Senders
without an eligible key must add one. After decryption the wallet verifies the
signature. The two parties can then derive application keys from the same
secret. The recipient needs no second exchange to reply.

The shared secret is post-quantum. The signature, which says who sent the
exchange, is classical: 96 bytes where a post-quantum signature takes 3,309 or
more. Each entry carries the time of the block that appended it, which the
sender cannot choose, so an exchange appended while P-384 holds stays proved.

Registration requires a property, so the schema declares `exchangeId`.
Each party derives this 32-byte ID as `SHA-256("Dash/KeyExchange/v1/id" || ss)`
from the shared secret `ss`. The signature covers the ID and the entry omits
it. Use the [exchange layout](../../docs/protocol/key-exchange.md#entry-layout-format-version-1).
The generic private-document encoder cannot build an exchange. Clients check
the identities and key IDs and keep the exchange ID private. The chain checks
the size and destination store. It cannot check the contents. The bucket,
timing and number of entries remain visible.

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
