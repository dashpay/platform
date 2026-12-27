# Public Payments

A public payment pays the address a profile publishes for everyone. On the Core chain it is
an ordinary Dash transaction to an ordinary address, so a wallet that already sends Dash
needs only the lookup in front of it.

Use it when the recipient does not mind that payments to them are visible. The profile is
public and so is the Core chain: anyone can see every payment to the address, its amount,
and that the address belongs to the name. The payer's side is as visible as any Core
payment the wallet makes.

## Pay a name at its Core address

1. Resolve the name to an identity and read its profile
   (see [Usernames and Profiles](usernames-and-profiles.md)).
2. Take `corePaymentAddress`. If it is absent, the name accepts no public Core payment.
3. Check it and render it for the wallet's network.
4. Show the user the name, the address and the amount, and send a Core transaction as the
   wallet does for any address. InstantSend and fees work as usual.

Nothing is written to Platform. The payer needs no identity and no credits.

### The address bytes

`corePaymentAddress` is 21 bytes: a type byte and the 20-byte HASH160 (RIPEMD-160 of
SHA-256) of the public key or of the redeem script.

| Type byte | Kind | Pays to |
|---|---|---|
| `0x00` | P2PKH | `OP_DUP OP_HASH160 <hash> OP_EQUALVERIFY OP_CHECKSIG` |
| `0x01` | P2SH | `OP_HASH160 <hash> OP_EQUAL` |

The type byte is not the Base58 version byte. The stored form carries no network, so the
same 21 bytes give a different address string on each network. A wallet renders them as
Base58Check with the version byte of the network it is on:

| | P2PKH (`0x00`) | P2SH (`0x01`) |
|---|---|---|
| Mainnet | version `0x4c`, starts with `X` | version `0x10`, starts with `7` |
| Testnet | version `0x8c`, starts with `y` | version `0x13`, starts with `8` or `9` |

With the JavaScript SDK:

```typescript
import { CoreScript } from '@dashevo/evo-sdk';

function corePaymentAddress(bytes: Uint8Array, network: 'mainnet' | 'testnet'): string {
  if (bytes.length !== 21) {
    throw new Error('corePaymentAddress must be 21 bytes');
  }
  const hash = bytes.slice(1);
  switch (bytes[0]) {
    case 0x00:
      return CoreScript.fromP2PKH(hash).toAddress(network);
    case 0x01:
      return CoreScript.fromP2SH(hash).toAddress(network);
    default:
      throw new Error('corePaymentAddress has an unknown type byte');
  }
}
```

Swift has `paymentAddressString(kind:bytes:network:)`, Kotlin
`DashPayPaymentAddresses.string(kind, bytes, network)`, and the C interface
`dashpay_profile_payment_address_to_string`. A wallet with its own address code builds the
output script from the table above.

To check an implementation, the hash of twenty `0x11` bytes renders as:

| Stored bytes | Mainnet | Testnet |
|---|---|---|
| `00` then `11` × 20 | `XcF5mKwWsiv3k394GBQNpYAuk3CVJ48Xnp` | `yMsgnH1xKGa85n4bq2imrZbG2KgrmGttAV` |
| `01` then `11` × 20 | `7Txtgp4EGu7Ug2mro1RFj1qhymjtZGGYoM` | `8fyhe8x6QSW78LC7sGRDBPf4sHWihqH3iu` |

### The whole lookup

```typescript
import { EvoSDK } from '@dashevo/evo-sdk';

const DASHPAY_CONTRACT_ID = 'Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7';
const network = 'testnet';
const sdk = EvoSDK.testnetTrusted();

async function coreAddressOf(name: string) {
  const identityId = await sdk.dpns.resolveName(name);
  if (identityId === undefined) {
    return { status: 'no such name' };
  }

  const found = await sdk.documents.query({
    dataContractId: DASHPAY_CONTRACT_ID,
    documentTypeName: 'profile',
    where: [['$ownerId', '==', identityId]],
    limit: 1,
  });
  const bytes = [...found.values()][0]?.properties.corePaymentAddress;
  if (!(bytes instanceof Uint8Array)) {
    return { status: 'no public Core address', identityId };
  }

  return { status: 'ok', identityId, address: corePaymentAddress(bytes, network) };
}
```

Store `identityId` with the payment. The next time the user pays the same name, compare:
a different identity means the name changed hands, and a different address means the owner
replaced it. Both are legitimate, and both are worth a confirmation.

### What to tell the user

The address is the same for every payer and is tied to the name in public. A short note
when the user confirms ("payments to this address are public") is accurate and enough. If
the profile also publishes a shielded address and the wallet can pay it, offer that first.

## Pay a name at its Platform address

A profile can also publish a Platform address, which holds credits. Paying it is a Platform
credit transfer, not a Core transaction, so the payer needs credits: on a Platform address
of its own, or in an identity.

Which field to read depends on the network's protocol version:

- **From protocol version 16**, read `postQuantumPlatformPaymentAddress`: 33 bytes, a type
  byte (`0x02` for a key hash, `0x03` for a script hash) and a 32-byte hash. A
  `platformPaymentAddress` may still be in the profile, kept from before the upgrade. It
  cannot be paid: the network refuses any transfer that credits an address of the earlier
  two types.
- **Up to protocol version 15**, read `platformPaymentAddress`: 21 bytes, a type byte
  (`0x00` or `0x01`) and a 20-byte hash.

Both render as bech32m, with the prefix `dash` on mainnet and `tdash` elsewhere:

```typescript
import { PlatformAddress } from '@dashevo/evo-sdk';

const address = PlatformAddress.fromBytes(bytes); // refuses any other length or type byte
const text = address.toBech32m(network);

// From a Platform address the wallet holds:
await sdk.addresses.transfer({
  inputs: [{ address: ownAddress, amount }],
  outputs: [{ address, amount }],
  signer,
});
```

`sdk.addresses.transferFromIdentity` pays from an identity's balance instead. Platform
addresses, their keys and their fees are described in
[Platform Addresses](../addresses/platform-addresses.md) and
[Wallet Utilities](../evo-sdk/wallet-utilities.md).

A Platform address payment is as public as a Core one: the transfer names both addresses
and the amount.

## Receive public payments

To be paid this way, a wallet's user needs an identity, a name and a profile that publishes
the address (see [Giving Your Users a Username](receiving.md)). Then:

- Publish an address the wallet already watches. Payments to it arrive as ordinary Core
  transactions, and nothing in the transaction says it was made by name.
- Use an address kept for this purpose. Everything sent to it is linked to the name in
  public, so it should not be an address the wallet also hands out elsewhere, and the wallet
  should avoid spending its coins together with unrelated ones if the user cares about that.
- To change the address, replace the profile with the new one. Payers that follow the rule
  above see the change at their next payment. Keep watching the old address: a payer may
  have cached it.
- To stop accepting public payments, replace the profile without the field.
