# Masternode Identities

Platform creates and updates masternode identities from the chain-locked Core
list. The [block pipeline](component-pipeline.md#what-platform-reads-from-core)
describes how that list reaches identity updates.

## Owner, voter and operator

Each role has its own identity. The table gives the initial key IDs.
All keys in the table are read-only and use the CRITICAL security level except
the VOTING key, which uses HIGH.

| Role | Identity ID | Keys |
|---|---|---|
| Owner | ProTx hash. A shared masternode has no owner address and gets no owner identity. | ID 1 is the `ECDSA_HASH160` OWNER key for the Core owner address. ID 0 is the TRANSFER key when there is a supported single payout. See `create_owner_identity` generation 3. |
| Voter | SHA-256 of the ProTx hash followed by the voting address hash. | ID 0 is the `ECDSA_HASH160` VOTING key. See `create_voter_identity` generation 0. |
| Operator | SHA-256 of the ProTx hash followed by the operator public key bytes as Platform first recorded them for that operator. | ID 0 is the `BLS12_381` SYSTEM key. ID 1 is the TRANSFER key when Core reports an operator payout. ID 2 is the `EDDSA_25519_HASH160` SYSTEM key when Core reports a Platform node ID. See `create_operator_identity` generation 1 and `get_operator_identity_keys` generation 1. |

## Payouts as TRANSFER keys

Through protocol version 14, the owner payout logic uses the address hash.
Version 14 also handles the move to extended addresses, where a payout list
with one P2PKH entry can supply the owner's TRANSFER key
(`create_owner_identity` generation 2 and `update_masternode_identities`
generation 1). Operator payout changes could leave old TRANSFER keys behind.
Protocol version 15 makes the current operator identity follow Core's
reported payout changes, including clearing a payout
(`update_operator_identity` generation 1). The key still carries the hash as
`ECDSA_HASH160`.

| Payout reported by Core | Protocol versions 14 and 15 | From protocol version 16 |
|---|---|---|
| Owner scalar P2PKH or a list with one P2PKH entry | `ECDSA_HASH160` | `ECDSA_HASH160` |
| Owner scalar P2SH | `ECDSA_HASH160` over the script hash | `BIP13_SCRIPT_HASH` |
| Owner payout list with one P2SH entry | No enabled TRANSFER key | `BIP13_SCRIPT_HASH` |
| Owner payout list with several entries | No enabled TRANSFER key | No enabled TRANSFER key |
| Operator scalar P2PKH | `ECDSA_HASH160` | `ECDSA_HASH160` |
| Operator scalar P2SH | `ECDSA_HASH160` over the script hash | `BIP13_SCRIPT_HASH` |

In protocol version 16, `update_masternode_identities` generation 2 reads the
payout kind from Core's address payload or, for a sole payout list entry, from
the script. GroveDB holds the typed keys. The saved masternode list still
stores payout hashes.

`reconcile_payout_keys` generation 0 matches the TRANSFER key by type and hash.
It keeps an enabled match or re-enables a disabled match, choosing the lowest
ID among matches with the same enabled status. If no key matches, it adds one
with the next key ID. It disables all other TRANSFER keys. When there is no
supported single payout, it disables every TRANSFER key.

## Operator key changes

`update_operator_identity` generation 2 disables the departing operator's BLS
and current Platform node ID keys and preserves its TRANSFER keys. For an
operator key new to that masternode, it creates an identity with the operator
payout Core reports with the change, if any.

When a masternode switches back to a previously used operator key, Platform
reuses that identity. From protocol version 16 it re-enables the BLS key so
documents can reference it as the current operator again. It also re-enables
or adds the Platform node ID key as needed. That identity keeps its TRANSFER
keys until the operator's next payout change.

## Removal

`disable_identity_keys` generation 0 disables the current voter identity's
keys and the current operator identity's keys other than TRANSFER. The owner
identity keeps its keys and the identities and their balances remain stored.

## Lookup by key

`getIdentityByNonUniquePublicKeyHash` finds the owner and operator identities by
the hash of an OWNER or TRANSFER key. From protocol version 16
`create_key_tree_with_keys` generation 1 lists such an identity when it is
created. Generation 0 lists none of the keys the identity is created with; only
keys added later are listed. The voter key, the operator key and the platform
node ID are not listed at creation, as Core's masternode list has them.

A key stays listed after it is disabled, so check the key on the identity
returned. Many masternodes can share a payout address: the query returns one
identity at a time and continues with `start_after`. A hash that an identity
holds as a unique key is not listed here.

## Upgrade blocks

The first block of protocol version 15 runs
`reconcile_operator_payouts_with_core` in `transition_to_version_15`. It
reconciles the stored operator payout hashes and the operator identities'
TRANSFER keys, with the exception for returning operators.

The first block of protocol version 16 runs
`reconcile_masternode_payout_keys_with_core` in `transition_to_version_16`.
It reconciles owner and current operator TRANSFER keys with Core's typed
payouts. For a returning operator, it preserves the TRANSFER keys and
re-enables the BLS key. This step writes to GroveDB and logs and skips missing
owner and current operator identities.

`list_masternode_identities_by_key_hash` runs after it and lists the owner and
current operator identities of every masternode under the hashes of their OWNER
and TRANSFER keys, where an entry is missing. It reads only Platform's own state.

Both reconciliations read Core's full masternode list with `protx listdiff` from the
first Core block to Platform's last committed, chain-locked Core height,
before applying the upgrade block's own diff. A Core error, removal, update,
duplicate entry or membership mismatch with the stored list fails the
upgrade block. A direct upgrade from 14 to 16 runs the version 15 step first.
A missing current operator identity fails that step before the version 16
step can run.

## Withdrawing credits

A masternode owner can sign with the OWNER key by omitting the output script.
Platform resolves the destination from the identity's TRANSFER keys in
GroveDB. A signable TRANSFER key can authorize a withdrawal with an explicit
P2PKH or P2SH output script. A `BIP13_SCRIPT_HASH` TRANSFER key records a
destination and cannot sign a state transition.

Through protocol version 15, `fetch_withdrawal_destination_key` generation 0
tries the TRANSFER key whose varint-encoded ID sorts last by bytes. If it is
disabled, Drive checks the five keys that precede it in that order and picks
the enabled key with the highest numeric ID among them.

From protocol version 16, generation 1 considers all TRANSFER keys, including
disabled keys when counting toward the 256-key limit. It selects the enabled
key with the highest numeric ID. Drive converts `ECDSA_HASH160` to P2PKH and
`BIP13_SCRIPT_HASH` to P2SH. It refuses the withdrawal if the identity has
more than 256 TRANSFER keys, no enabled TRANSFER key or a selected key of
another type.

Withdrawal `transform_into_action` generation 2 charges for the key read.
When a refusal after that read is included in a block and the identity can
pay, it pays the processing and archive fees and its nonce advances. The
transformer adds the network threshold-signing fee only after it resolves the
output script.
An owner over the key limit can set a payout to a key address in Core,
withdraw with its TRANSFER key and an explicit output script, and restore
the original payout afterwards.

## Wallets

Display the payout as the Core address of its actual kind. Before asking for
an OWNER signature, compute Drive's destination from the complete, proved set
of the identity's TRANSFER keys under the protocol version that will execute
the withdrawal. When the version is unknown or a different version is locked in
for the next epoch, compute both rules and proceed only if both yield the
same script. If the registered payout is known, require its script to match
the computed destination.

An operator identity has no OWNER key. An operator with a P2SH payout can set
a P2PKH payout in Core, wait for Platform to reflect it, and use the new
TRANSFER key to sign the withdrawal with an explicit output script.

## Known limits

- A masternode removed before protocol version 16 is absent from the
  reconciliation list. Its former owner identity can still hold an
  `ECDSA_HASH160` TRANSFER key over a script hash. An owner-key withdrawal
  using that key would pay P2PKH over the script hash. Compare the computed
  script with the payout's kind in Core history when that registration is
  available.
- Former operator identities and identities that the masternode returned to
  before protocol version 16 can still hold a script hash labelled
  `ECDSA_HASH160`. The key cannot authorize a withdrawal. A current operator
  identity is reconciled at its next payout change.
- An owner identity removed before protocol version 16, and an operator identity
  that was not current at the upgrade, stay unlisted for the keys they were
  created with.
