# Token Costs (tokenCost)

`tokenCost` makes an action on a document cost tokens: creating a card costs 10 gems, deleting one costs 1. The tokens are taken from whoever signs the transition, and either go to the contract owner or are burned. Reach for it when an app has its own token and wants documents to be paid for with it, or wants to hand out tokens that let users act for free, with the contract owner paying the gas.

| | |
|---|---|
| **Where** | Document type |
| **Value** | An object keyed by action: `create`, `replace`, `delete`, `transfer`, `update_price`, `purchase`. Each value is a cost object with the keys below. Actions left out cost no tokens |
| **Default** | Absent: no action costs tokens |
| **Since** | protocol version 9. `gasFeesPaidBy` is accepted from 9 and acted on from 14; `optional` is 14 |
| **On update** | Fixed: a cost may not be added, changed or removed on an existing document type (`DocumentTypeUpdateError`, 40212) |
| **Errors** | On a document transition: `RequiredTokenPaymentInfoNotSetError` (40115), `IdentityHasNotAgreedToPayRequiredTokenAmountError` (40116), `IdentityTryingToPayWithWrongTokenError` (40117), `IdentityTokenAccountFrozenError` (40702), `IdentityDoesNotHaveEnoughTokenBalanceError` (40700), `GasFeesPaidByNotAllowedError` (40129), `InconsistentGasFeesPaidByInBatchError` (40130), `GasSponsorInsufficientBalanceError` (40222), `IdentityInsufficientBalanceError` (40210), `InvalidSignaturePublicKeySecurityLevelError` (20004), `ContractBoundedKeyOutOfBoundsError` (20014). At registration: `InvalidTokenPositionError` (10451), `RedundantDocumentPaidForByTokenWithContractId` (10275), `TokenPaymentByBurningOnlyAllowedOnInternalTokenError` (10261), `NonTransferableTokenPaymentMustBurnError` (10280), `DataContractNotFoundError` (40008), `InvalidTokenPositionStateError` (40009), `TokenNotTransferableError` (40726) |

The keys of each cost object:

| Key | Value | Default | Meaning |
|---|---|---|---|
| `tokenPosition` | integer, 0 to 65535 | required | Which token is charged: its position in this contract's `tokens`, or in the contract `contractId` names |
| `amount` | integer, 1 to 281474976710655 | required | How many tokens the action costs |
| `contractId` | identifier (32 bytes) | this contract | The contract whose token is charged, when it is not this one |
| `effect` | `0` transfer to the contract owner, `1` burn | `0` | What happens to the tokens paid |
| `gasFeesPaidBy` | `0` document owner (the signer, see [Who pays the gas](#who-pays-the-gas-gasfeespaidby)), `1` contract owner, `2` prefer contract owner | `0` | Who the contract owner offers to have pay the gas of this action (acted on from protocol version 14) |
| `optional` | boolean | `false` | `true` lets a transition skip the token and pay the gas in credits instead (protocol version 14) |

## Example

```json
"card": {
  "type": "object",
  "documentsMutable": true,
  "canBeDeleted": true,
  "transferable": 1,
  "tradeMode": 1,
  "tokenCost": {
    "create": { "tokenPosition": 0, "amount": 10, "gasFeesPaidBy": 2, "optional": true },
    "replace": { "tokenPosition": 1, "amount": 1 },
    "delete": { "tokenPosition": 1, "amount": 1, "effect": 1 }
  },
  "properties": {
    "name": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 },
    "attack": { "type": "u8", "minimum": 0, "maximum": 100, "position": 1 }
  },
  "required": ["name", "attack"],
  "additionalProperties": false
}
```

The contract has two tokens. Creating a card costs 10 of token 0, which go to the contract owner. A player who pays with the token and asks for it has the gas paid by the contract owner, when the owner's balance covers it; a player may also skip the token and pay the gas in credits. Replacing a card costs 1 of token 1, also to the owner. Deleting one burns 1 of token 1. Transfers, price updates and purchases cost no tokens.

## Paying: `$tokenPaymentInfo`

A document transition on an action with a token cost carries a `$tokenPaymentInfo` in its base, saying which token the signer agrees to pay with, how much at most, and who they ask to pay the gas:

```json
"$tokenPaymentInfo": {
  "$formatVersion": "0",
  "tokenContractPosition": 0,
  "maximumTokenCost": 10,
  "gasFeesPaidBy": "PreferContractOwner"
}
```

| Field | Meaning |
|---|---|
| `paymentTokenContractId` | The contract of the token paid with. Leave it out for a token of the document's own contract: it must match the cost's `contractId` exactly, and a cost on the contract's own token has none |
| `tokenContractPosition` | The token's position in that contract |
| `minimumTokenCost`, `maximumTokenCost` | Optional bounds on the amount the signer agrees to pay; a cost outside them refuses the transition |
| `gasFeesPaidBy` | `"DocumentOwner"`, `"ContractOwner"` or `"PreferContractOwner"`: who the signer asks to pay the gas (see [Who pays the gas](#who-pays-the-gas-gasfeespaidby)) |

When the transition is processed:

1. A required cost with no `$tokenPaymentInfo` is refused (`RequiredTokenPaymentInfoNotSetError`, 40115).
2. A payment info naming another token than the cost is refused (`IdentityTryingToPayWithWrongTokenError`, 40117).
3. A cost outside the signer's `minimumTokenCost` and `maximumTokenCost` is refused (`IdentityHasNotAgreedToPayRequiredTokenAmountError`, 40116).
4. The signer's gas request must be one the cost offers, and the whole batch must name one payer (40129, 40130).
5. From protocol version 16, a payment in another contract's token must be signed with a key that could transfer that token (20004, 20014; see [Tokens of another contract](#tokens-of-another-contract-contractid)).
6. Against state: a signer whose account for the token is frozen is refused (`IdentityTokenAccountFrozenError`, 40702), and so is one whose balance is below `amount` (`IdentityDoesNotHaveEnoughTokenBalanceError`, 40700).
7. From protocol version 14, a transparent payment that transfers or burns tokens is then refused if the token is paused (`TokenIsPausedError`, 40711).
8. From protocol version 14, for a transfer to a different identity, the contract owner's account for the token is checked next. A frozen recipient is refused (40702) only when the token issuer's `allowTransferToFrozenBalance` is `false`; its default is `true`. For another contract's token, the issuing contract's policy applies, and the recipient remains the document contract's owner.

Every state read is charged, including on refusal. From protocol version 14, the issuer metadata and, for an external token, its contract are read only when the recipient is frozen. A transparent owner self-payment retains the payer freeze and balance checks and makes no transfer, so it performs neither the pause nor recipient checks. A [payment from the shielded pool](../data-model/token-shielded-pools.md#documents-paid-from-the-pool) retains its separate pool validation.

The signer pays: the creator for a create, the owner for a replace, delete, transfer or price update, and the buyer for a purchase. On a type with [`permissions`](permissions.md) a replace, delete, transfer or price update may be signed by an identity the rules grant it, and that identity pays, not the owner.

## `effect`: transfer or burn

- `0`, the default, moves the tokens from the signer to the owner of the contract that holds the document type. When the contract owner performs the action themselves nothing moves, though their balance is still checked.
- `1` burns the tokens from the signer's balance, lowering the token's supply. Only a token of the contract's own can be burned (`TokenPaymentByBurningOnlyAllowedOnInternalTokenError`, 10261, at registration).

A [non-transferable token](../data-model/non-transferable-tokens.md) (protocol version 14) can only be burned: paying the contract owner would move it to another identity, so a cost in the contract's own non-transferable token must set `effect: 1` (`NonTransferableTokenPaymentMustBurnError`, 10280, at registration). Another contract's non-transferable token cannot be charged at all, since it cannot be burned (`TokenNotTransferableError`, 40726, at registration).

## Tokens of another contract: `contractId`

A document type may charge a token another contract defines, for example a shared currency. `contractId` names that contract and `tokenPosition` the token in it. The effect must then be `0`: the tokens go to the owner of the contract holding the document type, not to the token's issuer. At registration the named contract must exist (`DataContractNotFoundError`, 40008) and have a token at that position (`InvalidTokenPositionStateError`, 40009), and it must not be the contract itself: leave `contractId` out for the contract's own tokens (`RedundantDocumentPaidForByTokenWithContractId`, 10275).

From protocol version 16 the action is signed for like a transfer of that token, since that is what paying does. The signing key must be `CRITICAL`, whatever `signatureSecurityLevelRequirement` the document type sets (`InvalidSignaturePublicKeySecurityLevelError`, 20004), and a key with [contract bounds](../sdk/identity-keys.md#contract-bounds) must hold the token inside them (`ContractBoundedKeyOutOfBoundsError`, 20014). A key bound to the document's contract or to its document type does not: users of such an app sign with an unbounded `CRITICAL` key, or with one bound to a [contract group](../data-model/contract-groups.md) that holds both the document type and the token. An app whose users act through a `HIGH` or contract-bound session key should charge a token of its own contract, or make the cost [optional](#optional-costs). A payment from the token's shielded pool is authorized by its proof and asks nothing more of the key.

## Who pays the gas: `gasFeesPaidBy`

From protocol version 14 the contract owner can pay the gas (the storage and processing fees) of an action paid with a token. The cost states what the contract owner offers; the transition's `$tokenPaymentInfo.gasFeesPaidBy` states what the signer asks for. The two resolve like this:

| Cost offers / signer asks | `DocumentOwner` | `PreferContractOwner` | `ContractOwner` |
|---|---|---|---|
| `0` document owner | signer pays | signer pays | refused (40129) |
| `2` prefer contract owner | signer pays | contract owner, if their balance covers it | refused (40129) |
| `1` contract owner | signer pays | contract owner, if their balance covers it | contract owner |

- A signer can always pay for themself, can always state a preference, and can insist on the contract owner only where the cost offers `1`. A request the cost does not cover is refused (`GasFeesPaidByNotAllowedError`, 40129). An action without a token cost offers `0`, and a transition without `$tokenPaymentInfo` asks for `DocumentOwner`.
- A batch has one payer. Transitions of one batch that resolve to different payers are refused (`InconsistentGasFeesPaidByInBatchError`, 40130); a token transition in the batch is never sponsored, so it counts as the signer paying.
- When the contract owner's balance does not cover the gas (and any action fees they would owe), a batch that insisted is refused and charged nothing (`GasSponsorInsufficientBalanceError`, 40222), and a batch that only preferred falls back to the signer.
- A transition that fails validation is never sponsored: its signer pays for the work that ran.
- Storage refunds go to whoever paid for the storage. From protocol version 15 a sponsored action records the contract owner as the owner of the storage it writes, a contested document's vote poll entries included, so deleting or shrinking the document later refunds the contract owner, not the document's owner. A document of a type with a `ttl` is stored without storage flags and refunds nobody, sponsored or not.
- The contract owner still pays the storage fee of each document a sponsored action writes, up to the largest the type allows, and gets back only the part not yet paid out to past epochs, only when the document is deleted or shrinks. A type that offers to pay should bound its documents' size (`maxLength`, `maxItems`, [maxBytes](max-bytes.md)) and price the action to match.
- When a write changes who holds stored data and the contract owner is on either side, the handover is full: the previous holder is refunded for all of it and whoever pays is charged for all of it. That covers a document owner replacing or repricing a document the contract owner holds, a sponsored action on a document its owner paid for, and a transfer or purchase of a document the contract owner holds.
- On a type with [`permissions`](permissions.md) that is the same for every write the document's owner signs. A replace or a price update signed by another identity the rules grant it leaves the storage with whoever holds it, the document's owner or the contract owner: that identity pays for the bytes it adds, and their refund goes to the holder. If the contract owner sponsors that write, it is a sponsored action like any other and the contract owner becomes the holder.
- An ordinary transfer or purchase between two other identities keeps the stored bytes: they move to the new owner, index entries included, and nobody is refunded for them.
- A sponsor also pays any [action fee](action-fees.md) the action charges.
- A sponsor never pays the transition's `userFeeIncrease`: the signer chose it and pays the processing fee it adds, and a batch whose signer cannot is refused and charged nothing (`IdentityInsufficientBalanceError`, 40210).

Before protocol version 14 the key was accepted and stored but not acted on: the signer always paid.

## Optional costs

With `optional: true` a transition may leave `$tokenPaymentInfo` out. It then pays no token, its signer pays the gas in credits as on an action without a token cost, and no sponsorship applies. With `$tokenPaymentInfo` present the token is charged exactly as for a required cost, sponsorship included, and an insufficient token balance is a rejection, never a fallback to credits: the client chooses between token and credits before signing.

Together with `gasFeesPaidBy` this gives a "free usage" pattern: an app hands out tokens, users act for free while their tokens last, and keep going on credits after.

## Rules at registration

- The meta-schema checks the shape (`JsonSchemaError`, 10101): only the six action keys; `tokenPosition` and `amount` required in each cost; values in the ranges above; no other key. Before protocol version 14 it also refuses `optional`.
- Without `contractId`, `tokenPosition` must be a token of this contract (`InvalidTokenPositionError`, 10451).
- With `contractId`: not this contract's own id (10275), no burn (10261), and a contract that exists with a token at that position (40008, 40009). From protocol version 14 that token must be transferable (40726).
- Without `contractId`, from protocol version 14, a non-transferable token must be burned (10280).

## See also

- [Gas paid by the contract owner](../fees/overview.md#gas-paid-by-the-contract-owner) and [Optional token costs](../fees/overview.md#optional-token-costs), the deep dive
- [Action Fees (actionFees)](action-fees.md), fixed credit fees on the same six actions
- [Creation, Transfers and Trading](ownership-and-trading.md), for the actions a type allows
- [Contract-Level Keys and config](contract-config.md), for the contract's `tokens`
- [Contract Keywords overview](../contract-keywords.md), for the conventions of these tables
