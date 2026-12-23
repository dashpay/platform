# Usernames and Profiles

Every DashPay payment starts the same way: turn what the user typed into an identity, then
read what that identity publishes. Both are reads, cost nothing and need no identity of the
wallet's own.

## Names

A name is a `domain` document in the DPNS contract
(`GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec` on every network). Users write it as
`alice` or `alice.dash`.

### How names compare

A name is stored twice: `label`, as its owner typed it, and `normalizedLabel`, which is what
lookups and uniqueness use. Normalizing lowercases the label and then replaces `o` with `0`,
and `i` and `l` with `1`. So `Alice`, `alice`, `a1ice` and `ALICE` are one name
(`a11ce`), and no two registered names differ only by those look-alike characters.

The SDKs normalize for the caller. A wallet shows the `label` and never compares names
itself.

### Resolve a name

Resolving returns the identity the name points at, or nothing when the name is not
registered.

```typescript
import { EvoSDK } from '@dashevo/evo-sdk';

const sdk = EvoSDK.testnetTrusted();

const identityId = await sdk.dpns.resolveName('alice.dash'); // or 'alice'
if (identityId === undefined) {
  // no such name
}
```

| SDK | Call |
|---|---|
| JavaScript | `sdk.dpns.resolveName(name)` returns the identity id in Base58, or `undefined` |
| Swift | `ManagedPlatformWallet.resolveDpnsName(_:)` returns an `Identifier?`. Without a wallet, `SDK.dpnsResolve(name:)` returns the id as a hex string, and throws `SDKError.internalError` for an unregistered name, the same error as a failed request |
| Kotlin | `ManagedPlatformWallet.dashpay.resolveDpnsName(name)` returns the 32-byte id as a `ByteArray?`, null for an unregistered name. Without a wallet, `sdk.dpns.resolve(name)` returns JSON, `{"identityId": "<Base58 id>"}`, and throws for an unregistered name |
| Rust | `Sdk::resolve_dpns_name(name)` returns `Option<Identifier>` |

The identity a name points at is the `records.identity` of its document, and that is the
value to pay. The resolve calls read it. When a name is transferred or sold, the network
rewrites it to the new owner, so the name then resolves to that identity. Use a resolve
call and not the document's owner (`getUsernameByName` reports the owner).

### A name can move

A name can be transferred to another identity, sold, or given up and registered again by
someone else. A saved recipient therefore holds the identity id, with the name as a label:

1. When the user picks a recipient by name, store the identity id it resolved to.
2. Before each later payment by that name, resolve it again.
3. If it now resolves to another identity, do not pay silently. Tell the user the name
   changed hands and let them choose: the identity they paid before, or the name's new one.

The Swift, Kotlin and React Native SDKs do this for shielded payments (`reviewShieldedTip`
reports `new`, `unchanged`, `changed` or `maybePaid`, per payer). A wallet that makes Core payments from its own code applies the
same rule itself.

### Find names as the user types

A prefix search lists registered names that start with what was typed:

```typescript
const DPNS_CONTRACT_ID = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

const prefix = await sdk.dpns.convertToHomographSafe(typed);
const found = await sdk.documents.query({
  dataContractId: DPNS_CONTRACT_ID,
  documentTypeName: 'domain',
  where: [
    ['normalizedParentDomainName', '==', 'dash'],
    ['normalizedLabel', 'startsWith', prefix],
  ],
  orderBy: [['normalizedLabel', 'asc']],
  limit: 10,
});

for (const domain of found.values()) {
  if (domain === undefined) continue;
  const { label, records } = domain.properties; // records.identity: Base58 identity id
}
```

Swift has `searchDpnsNames(prefix:limit:)`, Kotlin `Dashpay.searchDpnsNames(prefix, limit)`
and Rust `Sdk::search_dpns_names(prefix, limit)`.

To show the name of an identity the wallet already knows, ask the other way:
`sdk.dpns.username(identityId)` returns one name, `sdk.dpns.usernames({ identityId, limit })`
all of them.

## Profiles

A profile is the `profile` document of the DashPay contract
(`Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7` on every network). An identity has at most
one, so it is found by its owner. An identity can have a name and no profile: it then
publishes no address, and only a [contact](contacts.md) can pay it.

```typescript
const DASHPAY_CONTRACT_ID = 'Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7';

const found = await sdk.documents.query({
  dataContractId: DASHPAY_CONTRACT_ID,
  documentTypeName: 'profile',
  where: [['$ownerId', '==', identityId]],
  limit: 1,
});
const profile = [...found.values()][0]; // undefined: the identity has no profile
const fields = profile?.properties;
```

Byte fields arrive as `Uint8Array`. In Rust, `Sdk::get_profiles(&dashpay_contract, &owner_ids)`
reads up to 100 owners per query and returns the documents keyed by owner. The Swift and
Kotlin wallets keep the profiles of the wallet's own identities and of its contacts in their
local store (`getDashPayProfile`, `getContactProfile`). To read any other identity's
profile, both have `PlatformWalletManager.fetchDashPayProfile(identityId)` (in Rust,
`platform_wallet::fetch_dashpay_profile(&sdk, identity_id)`): it reads the network, with
proof, needs no wallet, and returns the same profile the local reads return, or nothing when
the identity has no profile. The payment calls that need a recipient's
profile read it themselves, so a wallet does not pass one in.

### Fields

Every field is optional. A profile must hold at least one.

| Field | Form | Use |
|---|---|---|
| `displayName` | Text, 1 to 25 characters | Shown next to the name. It is free text and not unique: never let it stand in for the name |
| `publicMessage` | Text, 1 to 140 characters | A short bio |
| `avatarUrl` | URL, up to 2,048 characters | The avatar image. Published together with the two fields below |
| `avatarHash` | 32 bytes | SHA-256 of the image bytes |
| `avatarFingerprint` | 8 bytes | A perceptual hash (dHash) of the image |
| `corePaymentAddress` | 21 bytes | A Core address for [public payments](public-payments.md) |
| `shieldedAddress` | 43 bytes | A shielded address for [shielded payments](shielded-payments.md) |
| `platformPaymentAddress` | 21 bytes | A Platform address, payable up to protocol version 15 |
| `postQuantumPlatformPaymentAddress` | 33 bytes | A Platform address, from protocol version 16 |

An avatar is fetched from a server its owner chose. Fetching it tells that server the
wallet's address and when the profile was viewed, so fetch it through a proxy or only when
the user asks, accept `https` only, and check the image against `avatarHash` before showing
it.

### What a profile proves

A proved profile shows that the identity's own key signed it: nobody else can change the
addresses an identity publishes. It does not show that the owner can spend from those
addresses. The network checks the length and the type byte of an address, and nothing about
who holds its keys.

The payment pages give the exact checks for each address. In short, before paying:

| Field | Check |
|---|---|
| `corePaymentAddress` | Exactly 21 bytes. The first byte is `0x00` (pay to public key hash) or `0x01` (pay to script hash) |
| `shieldedAddress` | Exactly 43 bytes that decode to a valid Orchard address. The network checks only the length |
| `platformPaymentAddress` | Exactly 21 bytes, first byte `0x00` or `0x01`, and the network is below protocol version 16 |
| `postQuantumPlatformPaymentAddress` | Exactly 33 bytes, first byte `0x02` or `0x03` |

A field that fails its check is treated as absent. It is not a reason to refuse the other
addresses of the same profile.

### When a profile publishes several addresses

The profile does not rank its addresses, and neither does the network. Which one a wallet
offers depends on what the wallet can send:

- A wallet that holds Core funds only pays `corePaymentAddress`.
- A wallet that holds shielded funds can offer `shieldedAddress`, which keeps the payment
  private. Where both are present, prefer it and let the user choose the public one.
- Of the two Platform address fields, use `postQuantumPlatformPaymentAddress` when it is
  present and valid, and `platformPaymentAddress` otherwise.

When the profile publishes nothing the wallet can pay, say so by kind ("alice accepts
shielded payments only") so the user understands why the name cannot be paid from this
wallet.
