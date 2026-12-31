# Fee Shares

A document type can charge an `owner` part for an action on its documents ([`actionFees`](../contract-keywords/action-fees.md)). Those parts collect in the contract's **owner pot**, and without fee shares only the contract owner can claim it. With fee shares a contract divides that pot into up to 1,000,000 shares held by identities. Each holder claims what its own shares earned, and can hand shares on or sell them at a price it sets.

Use it when the income of a contract belongs to more than one party: founders, investors, a partner who built part of the app. The split is then a rule of the contract, and nobody has to trust the owner to pay.

Fee shares exist from protocol version 16, which arrives with Platform 5.2 ([Updating Apps for Protocol Version 16](../sdk/protocol-version-16-upgrade.md)). An earlier protocol version refuses a contract that declares them, and a batch with a `share` item, as not active (`StateTransitionNotActiveError`, 10603), without a fee.

The words this chapter uses:

| Word | Meaning |
|---|---|
| **share** | One of the equal parts the owner pot is divided into. A contract has a fixed number of them |
| **holding** | What one identity holds of one contract: a number of shares, and the credits those shares earned and it has not claimed |
| **offer** | A holder's standing statement that some of its shares are for sale at a price per share |
| **owner pot** | The credits the `owner` parts of the contract's action fees have collected and nobody has claimed yet |
| **claim** | The state transition that pays a holding what it is owed, out of the owner pot |

## Declaring fee shares

A contract declares its fee shares in `feeShares`, a key of its [`config`](../contract-keywords/contract-config.md#feeshares). The declaration needs config version 3. This is the whole config of a contract with three holders:

```json
"config": {
  "$formatVersion": "3",
  "canBeDeleted": false,
  "readonly": false,
  "keepsHistory": false,
  "documentsKeepHistoryContractDefault": false,
  "documentsMutableContractDefault": true,
  "documentsCanBeDeletedContractDefault": true,
  "sizedIntegerTypes": true,
  "feeShares": {
    "$formatVersion": "0",
    "total": 1000000,
    "lockedUntil": 1814400000000,
    "allocations": [
      { "identity": "CEdQs3fgYcjH7RTEoTSQT3dwqz5BH1W5wiPm52jwKvzK", "shares": 600000 },
      {
        "identity": "DExjoWfFfQ6YC5QCp7JrRYdFjHCCuC4BjreMHYwBeGee",
        "shares": 300000,
        "release": {
          "type": "gradual",
          "start": 1798761600000,
          "firstRelease": 1830297600000,
          "end": 1924992000000
        }
      },
      { "identity": "34SGZvK7YyfqYKKWAfiuD2h3M9AP2pothHj2gPEvhv2P", "shares": 100000 }
    ]
  }
}
```

The contract owner (`CEdQ…`) gets 600,000 shares, partner A (`DExj…`) 300,000 that are released over four years, and partner B (`34SG…`) 100,000. No share moves before 1 July 2027 (`lockedUntil`). The examples below use this contract. Its one document type charges an owner part of 5,000 credits for each document created, at `fixed` pricing:

```json
"post": {
  "type": "object",
  "actionFees": {
    "pricing": "fixed",
    "create": { "owner": 5000 }
  },
  "properties": {
    "text": { "type": "string", "minLength": 1, "maxLength": 280, "maxBytes": 560, "position": 0 }
  },
  "required": ["text"],
  "additionalProperties": false
}
```

The keys of a declaration:

| Key | Value | Meaning |
|---|---|---|
| `$formatVersion` | `"0"` | The version of the declaration itself |
| `total` | 1 to 1,000,000 | How many shares the owner pot is divided into |
| `lockedUntil` | block time in milliseconds, optional | Before this time no share of the contract moves. See [The lock and the release rule](#the-lock-and-the-release-rule) |
| `allocations` | 1 to 64 entries | Who holds the shares at the start |
| `allocations[].identity` | identifier | The identity that gets the shares |
| `allocations[].shares` | 1 or more | How many it gets |
| `allocations[].release` | object, optional | A rule that frees these shares over time. Its only kind is `"type": "gradual"`, with `start`, `firstRelease` and `end` in milliseconds |

The rules a declaration must keep:

- `total` is from 1 to 1,000,000.
- There are 1 to 64 allocations, each of at least one share, and no identity appears twice.
- The allocations add up to `total` exactly. Every share has a holder from the start.
- A release rule has `start <= firstRelease <= end`.
- Every time (`lockedUntil`, `start`, `firstRelease` and `end`) is from 1,000,000,000,000 (9 September 2001) to 9,999,999,999,999 (20 November 2286).

A declaration that breaks one of them is refused without a fee (`InvalidContractFeeSharesError`, 10906). Its message says which rule. Every identity an allocation names must exist, or the block refuses the contract with a fee (`ContractFeeShareIdentityNotFoundError`, 41125). The owner signed the transition and is not looked up.

A client library that reads a declaration from JSON refuses a key it does not know. A misspelled `lockedUntil` or `release` therefore cannot leave the contract without its lock.

**Every time is in milliseconds.** The range above is there to catch another unit: a time of today written in seconds, microseconds or nanoseconds lies outside it, and the declaration is refused. It does not catch a wrong date. A lock in the past locks nothing, and one in the wrong year locks the shares until then. Neither can be corrected afterwards, so check the four times before registering.

**A declaration is made once and never changed.** A contract declares its fee shares when it is created, or one update adds them to a contract that has none. After that every update has to carry the same declaration, written the same way: the same allocations in another order count as a change. An update that changes or removes it is refused with a fee (`DataContractConfigUpdateError`, 40002). Nothing creates or destroys a share later, so no holder is ever diluted.

When the contract is stored, Platform writes one holding for each allocation. The create or update pays the storage for them. The declaration is only the starting point: who holds what afterwards is state, read with the [queries](#queries).

An update that adds fee shares hands the credits already in the owner pot to the holders. An owner who wants them claims the pot before sending that update.

## How earnings are counted

No state transition could pay a million holders at once. So every holding is paid on its own, when its holder claims, and three numbers say how much:

- **Received** is everything the owner pot ever took in: the credits in the pot now, plus everything the holders were paid out of it so far (**paid out**).
- **The index** is what one share has earned so far: `received / total`, rounded down.
- **A holding is owed** `unclaimed + shares * (index - settled index)`.

A holding stores three values: its `shares`, the `settledIndex` (the index when the holding was last brought up to date) and `unclaimed` (the credits it had earned by then and has not claimed). A holding the declaration creates starts at a settled index of 0 with nothing unclaimed.

**Settling** a holding brings it up to date: what its shares earned since its settled index is added to `unclaimed`, and its settled index becomes the index. No credits move. Platform settles a holding before its number of shares changes, so what the shares earned stays with whoever held them at the time.

**A claim** pays a holding everything it is owed. The credits leave the owner pot for the holder's balance, paid out grows by the same amount, and the holding is left settled with nothing unclaimed.

**The remainder stays in the pot.** The index is rounded down, so up to `total - 1` credits, less than one credit per share, are owed to nobody yet. They wait in the pot and count again when more fees arrive. All holdings together are therefore never owed more than the pot holds.

Paid out and the index only grow, for the contract's whole life, and credits that were claimed can come back as fees. Both are 128 bits wide. Every amount of credits is 64 bits.

### A worked example

The contract above has 1,000,000 shares: the owner holds 600,000, A 300,000 and B 100,000. Each post pays 5,000 credits into the owner pot.

| Step | Owner pot | Paid out | Index | What happens |
|---|---|---|---|---|
| 2,469 posts are created | 12,345,000 | 0 | 12 | 12,345,000 credits arrived. 345,000 of them are less than one credit per share and wait |
| A claims | 8,745,000 | 3,600,000 | 12 | A is paid 300,000 x 12 = 3,600,000 |
| The owner claims | 1,545,000 | 10,800,000 | 12 | The owner is paid 600,000 x 12 = 7,200,000 |
| B claims | 345,000 | 12,000,000 | 12 | B is paid 100,000 x 12 = 1,200,000. Nobody is owed anything now |
| 131 more posts are created | 1,000,000 | 12,000,000 | 13 | 655,000 more arrived. Received is 13,000,000 |
| The owner claims again | 400,000 | 12,600,000 | 13 | The owner is paid 600,000 x (13 - 12) = 600,000 |

A and B are still owed 300,000 and 100,000, which is exactly what the pot holds. The order of the claims does not change what anybody gets. The owner pot plus paid out changes only when fees arrive.

## Claiming

A holder claims with the `ContractFeeClaim` state transition, naming the `owner` pot. It is the same transition that pays the owner pot of a contract without fee shares; see [Fee Pots and the Claim](contract-moderation.md#fee-pots-and-the-claim) for the transition itself.

```json
{
  "$formatVersion": "0",
  "ownerId": "DExjoWfFfQ6YC5QCp7JrRYdFjHCCuC4BjreMHYwBeGee",
  "dataContractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
  "identityContractNonce": 1,
  "pot": "owner",
  "userFeeIncrease": 0,
  "signaturePublicKeyId": 2,
  "signature": "1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NTU1NQ="
}
```

`ownerId` is the identity that signs and is paid, here partner A. On a contract that declares fee shares:

- The signer is paid what its own holding is owed. Nobody else is paid.
- A holder claims whenever it is owed something. The rule that a pot is paid out at most once per epoch does not apply, and the pot's last claim is neither read nor written.
- The contract owner has no claim beyond the shares it holds.
- A signer without a holding is refused (`ContractFeeClaimNotAllowedError`, 41113). A holding that is owed nothing is refused (`ContractFeesNothingToClaimError`, 41112). Both are refused with a fee.
- A holding with no shares left is removed by the claim that pays its last unclaimed credits.
- The claimant pays the gas of its own claim. Read what the holding is owed first, with [`getContractFeeShareHolding`](#getcontractfeeshareholding): a claim is worth sending when that is more than its gas.

The moderators pot of such a contract is claimed as on any other contract.

## Transferring

A holder hands shares to another identity with a `share` item of a batch state transition, action `transfer`:

```json
{
  "$transition": "share",
  "$action": "transfer",
  "$formatVersion": "0",
  "$baseFormatVersion": "0",
  "$identity-contract-nonce": 14,
  "$dataContractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
  "recipientId": "8oyQNCqAe9NuJKWrKR8V8EN3hZuAijhi7YyWERCdafXg",
  "shares": 100000
}
```

The signer of the batch is the sender. A transfer first settles both holdings at the index, then moves the shares. No credits move.

- What the shares earned before the transfer stays with the sender, as unclaimed credits it can claim at any time.
- The recipient earns from the transfer on. A recipient without a holding gets one, settled at the index.
- A sender left with no shares and nothing unclaimed has its holding removed. One with unclaimed credits keeps it until it claims.
- The sender pays the gas, which includes the storage of a new holding. No action fee and no token cost applies.

Example: the pot has taken in 12,345,000 credits and nobody has claimed, so the index is 12. The owner transfers 100,000 shares to an identity that holds none.

| | Shares | Settled index | Unclaimed | Owed at index 12 |
|---|---|---|---|---|
| Owner, before | 600,000 | 0 | 0 | 7,200,000 |
| Owner, after | 500,000 | 12 | 7,200,000 | 7,200,000 |
| Recipient, before | no holding | | | 0 |
| Recipient, after | 100,000 | 12 | 0 | 0 |

When 655,000 more credits arrive the index is 13. The owner is then owed 7,700,000 and the recipient 100,000.

The rules of a transfer:

| Rule | Error | Refused |
|---|---|---|
| 1 to 1,000,000 shares | `InvalidFeeShareAmountError` (10907) | without a fee |
| The recipient is not the signer | `FeeShareTransferToOurselfError` (10908) | without a fee |
| The contract exists | `DataContractNotPresentError` (10400) | with a fee |
| The contract declares fee shares | `ContractFeeSharesNotDeclaredError` (41126) | with a fee |
| The block time has reached `lockedUntil` | `ContractFeeSharesLockedError` (41128) | with a fee |
| The signer holds at least that many shares | `FeeShareHoldingInsufficientError` (41127) | with a fee |
| The shares are among the signer's [free shares](#the-lock-and-the-release-rule) | `FeeSharesNotReleasedError` (41129) | with a fee |
| The recipient is an existing identity | `RecipientIdentityDoesNotExistError` (40216) | with a fee |

## Selling

A holder sells shares by making an offer. A buyer then buys from that offer. There is no other way to trade on Platform: no bids, and no order book.

### Making an offer: `setPrice`

```json
{
  "$transition": "share",
  "$action": "setPrice",
  "$formatVersion": "0",
  "$baseFormatVersion": "0",
  "$identity-contract-nonce": 15,
  "$dataContractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
  "offer": { "shares": 200000, "pricePerShare": 1000 }
}
```

The signer offers 200,000 of its shares at 1,000 credits each. In JSON a credit amount above 9,007,199,254,740,991 is written as a string.

- An identity has at most one offer per contract. A new `setPrice` replaces it.
- The offered shares stay in the seller's holding and keep earning for the seller until they are sold.
- An offer holds no credits and reserves nothing. It is the seller's stated price.

The rules of an offer:

| Rule | Error | Refused |
|---|---|---|
| 1 to 1,000,000 shares | `InvalidFeeShareAmountError` (10907) | without a fee |
| At least 1 credit per share, and the whole offer costs at most 9,223,372,036,854,775,807 credits | `InvalidFeeSharePriceError` (10909) | without a fee |
| The contract exists and declares fee shares | 10400, 41126 | with a fee |
| The block time has reached `lockedUntil` | `ContractFeeSharesLockedError` (41128) | with a fee |
| The signer holds at least the shares it offers | `FeeShareHoldingInsufficientError` (41127) | with a fee |
| The offer is of no more than the signer's [free shares](#the-lock-and-the-release-rule) | `FeeSharesNotReleasedError` (41129) | with a fee |

### Withdrawing an offer

A `setPrice` without an offer withdraws the one the signer has:

```json
{
  "$transition": "share",
  "$action": "setPrice",
  "$formatVersion": "0",
  "$baseFormatVersion": "0",
  "$identity-contract-nonce": 16,
  "$dataContractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
  "offer": null
}
```

It is refused with a fee when the signer has no offer (`FeeShareOfferNotFoundError`, 41130). A withdrawal is allowed at any time, also before `lockedUntil`.

### Buying: `purchase`

```json
{
  "$transition": "share",
  "$action": "purchase",
  "$formatVersion": "0",
  "$baseFormatVersion": "0",
  "$identity-contract-nonce": 3,
  "$dataContractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
  "sellerId": "CEdQs3fgYcjH7RTEoTSQT3dwqz5BH1W5wiPm52jwKvzK",
  "shares": 50000,
  "totalAgreedPrice": 60000000
}
```

The signer buys 50,000 shares from the offer of `sellerId` and agrees to pay at most 60,000,000 credits for them in total.

A purchase settles both holdings at the index, moves the shares as a transfer does, moves the price from the buyer's balance to the seller's, and lowers the offer by what was bought. An offer with nothing left is removed.

**The buyer pays the seller's price.** The price charged is `shares * pricePerShare`, read from the offer when the purchase executes. `totalAgreedPrice` is only the buyer's limit:

- If the shares cost less than the buyer agreed to, the buyer pays the lower amount.
- If they cost more, the purchase is refused (`FeeSharePurchasePriceTooLowError`, 41132).

A seller can change its price while a purchase waits. The buyer then pays the new price when it is within `totalAgreedPrice`, and never more than `totalAgreedPrice`.

A client sets `totalAgreedPrice` to the most its user agreed to pay, which is normally the price it showed. It never takes it from an offer fetched at signing time. A limit above the price shown is room for the seller to raise the price.

**A buyer may take any part of an offer.** The rest stays for sale at the same price.

Example: the index is 12 and the owner offers 200,000 shares at 1,000 credits each. An identity that holds none sends the purchase above.

| | Shares | Settled index | Unclaimed | Offer | Balance |
|---|---|---|---|---|---|
| Owner, after its `setPrice` | 600,000 | 0 | 0 | 200,000 at 1,000 | unchanged but for its gas |
| Owner, after the purchase | 550,000 | 12 | 7,200,000 | 150,000 at 1,000 | 50,000,000 more |
| Buyer, before | no holding | | | none | |
| Buyer, after | 50,000 | 12 | 0 | none | 50,000,000 and its gas less |

The buyer is charged 50,000 x 1,000 = 50,000,000 credits, not the 60,000,000 it agreed to. The 7,200,000 credits the owner's shares earned before the sale stay the owner's. Had the owner raised its price to 1,100 credits before the purchase executed, the buyer would have paid 55,000,000, which is still within what it agreed to. At 1,201 credits the shares would have cost 60,050,000 and the purchase would have been refused.

The rules of a purchase:

| Rule | Error | Refused |
|---|---|---|
| 1 to 1,000,000 shares | `InvalidFeeShareAmountError` (10907) | without a fee |
| The seller is not the signer | `FeeSharePurchaseFromOurselfError` (10911) | without a fee |
| `totalAgreedPrice` is at least 1 credit per share and at most 9,223,372,036,854,775,807 credits | `InvalidFeeShareAgreedPriceError` (10910) | without a fee |
| The buyer's balance covers the price | `IdentityInsufficientBalanceError` (40210) | without a fee, or with a fee as a later item of a batch |
| The contract exists and declares fee shares | 10400, 41126 | with a fee |
| The seller has an offer | `FeeShareOfferNotFoundError` (41130) | with a fee |
| The offer covers the shares | `FeeShareOfferInsufficientError` (41131) | with a fee |
| The shares cost no more than `totalAgreedPrice` | `FeeSharePurchasePriceTooLowError` (41132) | with a fee |
| The block time has reached `lockedUntil` | `ContractFeeSharesLockedError` (41128) | with a fee |
| The seller holds the shares, and they are among its free shares | 41127, 41129, both naming the seller | with a fee |

The buyer pays the gas, which includes the storage of a new holding. No action fee and no token cost applies, and the gas of a `share` item is never paid by the contract owner as a sponsor. When the key that signs has a credit budget, the price counts against it (`IdentityPublicKeyBudgetExceededError`, 40218, refused as an unaffordable price is).

### An offer never covers more shares than its seller has free

This one rule ties an offer to its seller. **Free shares** are the shares an identity holds, less the ones a release rule still locks (see the next section).

- `setPrice` refuses an offer of more than the signer's free shares.
- A transfer or a purchase that leaves the seller with fewer free shares than it offers lowers the offer to that number. At 0 the offer is removed.

In the example the owner has 550,000 shares and an offer of 150,000 after the sale. If it then transfers 450,000 shares away, 100,000 are left and the offer is lowered to 100,000. If it transfers all 550,000, the offer is removed.

The consequence: shares a seller receives later, or that are released later, are never sold under an offer it made before. It has to offer them with a new `setPrice`.

## The lock and the release rule

Two rules of the declaration say when a share may move. They bind a transfer, an offer and a purchase alike. Otherwise a locked share could be sold by transferring it and being paid elsewhere. "Now" is always the time of the block. A locked share earns like any other, and its holder can claim.

**The contract-wide lock.** `lockedUntil` is a time before which no share of the contract is transferred, offered or bought (`ContractFeeSharesLockedError`, 41128). From that time on the lock is over for good. A contract without `lockedUntil` has no such lock. No offer can be made during the lock, so a purchase sent then finds none and is refused for that (`FeeShareOfferNotFoundError`, 41130).

**The gradual release.** An allocation may carry a `release` rule, which frees its shares over time:

- before `firstRelease`, none of the allocation's shares is free;
- from `firstRelease` to `end`, the free part is `shares * (now - start) / (end - start)`, rounded down;
- from `end`, all of them are free.

The rule belongs to the identity the allocation names, and only to the number of shares of that allocation. An identity's **free shares** are what it holds less what its own allocation still locks. So:

- shares that changed hands are free for good, and no rule follows them to the new holder;
- shares an original holder receives from somebody else are free on top of what its rule has released;
- an identity the declaration allocates nothing to has nothing locked.

Moving more than the free shares is refused (`FeeSharesNotReleasedError`, 41129). The locked number is computed from the contract each time, which is possible because a declaration never changes. A holding stores no dates.

Example: partner A's 300,000 shares, with `start` on 1 January 2027, `firstRelease` on 1 January 2028 and `end` on 1 January 2031. From start to end is 1,461 days.

| Block time | Days since `start` | Free | Locked |
|---|---|---|---|
| 1 January 2027 (`start`) | 0 | 0 | 300,000 |
| 31 December 2027, one millisecond before `firstRelease` | just under 365 | 0 | 300,000 |
| 1 January 2028 (`firstRelease`) | 365 | 74,948 | 225,052 |
| 1 January 2029 | 731 | 150,102 | 149,898 |
| 1 January 2031 (`end`) | 1,461 | 300,000 | 0 |

On 1 January 2028 the free part is 300,000 x 365 / 1,461 = 74,948.66, rounded down to 74,948. If the owner had transferred 10,000 shares to A by then, A would hold 310,000 and could move 84,948 of them.

The two rules are separate. In the example contract the lock ends on 1 July 2027, but A still cannot move a share before 1 January 2028. The owner and partner B have no release rule and can move all their shares from 1 July 2027.

## What the contract owner pays

On a contract without fee shares the contract owner never pays the `owner` part of an action fee: it would only come back through the owner pot. On a contract with fee shares the pot belongs to the holders, so the owner pays it like everybody else.

| Who pays the action fee | Contract without fee shares | Contract with fee shares |
|---|---|---|
| Anyone but the contract owner | owner part and moderators part | owner part and moderators part |
| The contract owner, as the signer | moderators part only | owner part and moderators part |
| The contract owner, as the [gas sponsor](../contract-keywords/token-cost.md#who-pays-the-gas-gasfeespaidby) | moderators part only | owner part and moderators part |

An owner that holds 600,000 of 1,000,000 shares is owed 60% of what it paid back through its holding, less the rounding of the index. A contract owner that sponsors gas has to hold enough credits for the gas and both parts of each fee it sponsors.

A holder who pays an action fee pays it in full as well.

## What check tx judges and what only a block judges

A node judges a state transition twice: in check tx, when the transition arrives and again while it waits in the mempool, and in the block that executes it. Check tx reads less state than a block. So some rules refuse a transition before it is broadcast further, and others only in the block, where the refusal costs a fee.

| Rule | Check tx | Block |
|---|---|---|
| Fee shares are active (10603) | refuses | left out, no fee |
| The key that signs is `CRITICAL` (20004, see [Signing keys](#signing-keys)) | refuses | left out, no fee |
| The declaration's own rules (10906) | refuses | left out, no fee |
| The rules of a `share` item that need no state (10907 to 10911) | refuses | left out, no fee |
| A buyer's balance covers the price (40210) | refuses | left out, no fee. As a later item of a batch: refused with a fee |
| The key that signs is not bound to another contract, a document type or a contract group (20014, see [Signing keys](#signing-keys)) | refuses | refused with a fee |
| The contract exists (10400) and declares fee shares (41126) | refuses | refused with a fee |
| A purchase: the seller's offer exists, covers the shares and costs no more than agreed (41130, 41131, 41132) | refuses | refused with a fee |
| A claim: the signer has a holding (41113) and is owed something (41112) | refuses | refused with a fee |
| A transfer, an offer or a purchase: the contract-wide lock (41128), the holder's shares (41127), the release rule (41129) | admits | refused with a fee |
| A transfer: the recipient exists (40216) | admits | refused with a fee |
| A withdrawal: the signer has an offer (41130) | admits | refused with a fee |
| A contract create or update: every allocated identity exists (41125) | admits | refused with a fee |
| A contract update: the declaration is unchanged (40002) | admits | refused with a fee |

"Left out" means a proposer does not put the transition in a block, and validators reject a block that holds it: nobody is charged and the nonce is not used. A refusal with a fee stays in the block, uses the signer's nonce and changes nothing else.

Three consequences worth knowing:

- **A transfer or an offer the lock forbids is admitted by check tx and then costs a fee in the block.** A client checks the lock and the free shares itself before it signs. The lock needs only the contract and the block time. The free shares also need the signer's holding as it is now ([`getContractFeeShareHolding`](#getcontractfeeshareholding)), because earlier transfers and sales lowered it. In a batch, a client also counts what the items before it move.
- **A purchase follows the offer while it waits.** Check tx reads the seller's offer when the purchase arrives and on every recheck. If the offer was withdrawn, used up or priced above what the buyer agreed to, the purchase leaves the mempool with the error a block would give. A block that still holds it refuses it with a fee.
- **Check tx holds a buyer to the price it reads then,** not to the whole `totalAgreedPrice`. If the seller raises its price within what the buyer agreed to while the purchase waits, and the buyer's balance does not cover the new price, the block refuses the purchase without a fee. This holds for a purchase that is the only item of its batch, or the first one.

In a batch of several items, check tx judges each item against the committed state. The block judges each item against the state the items before it left ([Atomic Multi-Item Batches](../state-transitions/atomic-batches.md)). Two things follow for a client that builds one:

- **Each item carries its own nonce.** The items of one contract, whatever their kind, carry increasing nonces in the order of the batch. A batch that breaks the order is refused without a fee (`NonIncreasingBatchNonceError`, 10429).
- **What the signer can pay is judged item by item.** If the first item costs more than the signer's balance or the budget of its key (40210, 40218), the batch is left out without a fee. If a later item does, the batch is refused with a fee: the items before it are undone and the nonce of the first item is used.

## Signing keys

A batch that carries a `share` item is signed with a `CRITICAL` key. A weaker key and the `MASTER` key are refused without a fee (`InvalidSignaturePublicKeySecurityLevelError`, 20004).

| Batch | Key purpose |
|---|---|
| One `transfer` and nothing else | `AUTHENTICATION` or `TRANSFER` |
| One `setPrice` or one `purchase` and nothing else | `AUTHENTICATION` |
| Several items | `AUTHENTICATION` |

A key bound to the whole contract may sign. A key bound to another contract, to one document type or to a contract group may not (`ContractBoundedKeyOutOfBoundsError`, 20014). Check tx refuses such a batch, and a block that holds one refuses it with a fee.

A claim is signed with a `CRITICAL` `AUTHENTICATION` key, as on every contract.

## Limits

| Limit | Value | Where it applies |
|---|---|---|
| Shares of a contract | 1,000,000 | `total`, and the `shares` of a transfer, an offer and a purchase (`SystemLimits::max_contract_fee_shares`) |
| Allocations of a declaration | 64 | `allocations` (`SystemLimits::max_contract_fee_share_allocations`) |
| A time of a declaration, in milliseconds | 1,000,000,000,000 to 9,999,999,999,999 | `lockedUntil`, `start`, `firstRelease`, `end` (`SystemLimits::min_contract_fee_share_time_ms`, `max_contract_fee_share_time_ms`) |
| Offers of one identity per contract | 1 | a new offer replaces the old one |
| Price per share | at least 1 credit | `pricePerShare` |
| Price of a whole offer, and an agreed total | at most 9,223,372,036,854,775,807 credits | `shares * pricePerShare`, `totalAgreedPrice` |
| Items in one batch | 10 | all kinds together (`SystemLimits::max_transitions_in_documents_batch`) |
| Holders or offers in one page of a query | 100 | `getContractFeeShareHolders`, `getContractFeeShareOffers` |

The number of holdings of a contract is not limited to its number of shares: a holding with no shares stays until its unclaimed credits are claimed.

## The `share` item on the wire

An item of a V1 batch starts with one byte for its kind: `00` a document item, `01` a token item, `02` a `share` item. A V0 batch holds document items only, so its items have no kind byte and it cannot carry a `share` item. A `share` item continues with one byte for its action: `00` `transfer`, `01` `setPrice`, `02` `purchase`. Numbers are variable-length integers, so the length of an item depends on its values.

These are the bytes of the four JSON items shown above. The transfer of 100,000 shares is 74 bytes:

```text
02                         kind: share
00                         action: transfer
00                         format version of the transfer
00                         format version of the base
0e                         the signer's nonce for the contract: 14
52 53 0c cb ... 8b 55 2d   contract id, 32 bytes
74 0a 4c f4 ... 83 65 13   recipient id, 32 bytes
fc 00 01 86 a0             100,000 shares
```

The `setPrice` of 200,000 shares at 1,000 credits each is 46 bytes:

```text
02                         kind: share
01                         action: setPrice
00                         format version of the setPrice
00                         format version of the base
0f                         the signer's nonce for the contract: 15
52 53 0c cb ... 8b 55 2d   contract id, 32 bytes
01                         an offer follows
fc 00 03 0d 40             200,000 shares
fb 03 e8                   1,000 credits per share
```

The withdrawal is 38 bytes. It ends with `00`, no offer, where the `setPrice` above has `01` and the offer:

```text
02                         kind: share
01                         action: setPrice
00                         format version of the setPrice
00                         format version of the base
10                         the signer's nonce for the contract: 16
52 53 0c cb ... 8b 55 2d   contract id, 32 bytes
00                         no offer: a withdrawal
```

The purchase of 50,000 shares for at most 60,000,000 credits is 77 bytes:

```text
02                         kind: share
02                         action: purchase
00                         format version of the purchase
00                         format version of the base
03                         the signer's nonce for the contract: 3
52 53 0c cb ... 8b 55 2d   contract id, 32 bytes
a6 ee 46 f9 ... cf b6 20   seller id, 32 bytes
fb c3 50                   50,000 shares
fc 03 93 87 00             60,000,000 credits agreed to in total
```

In JSON, `$transition` names the kind and `$action` the action. `$identity-contract-nonce` and `$dataContractId` are the base every `share` item has, with its own version in `$baseFormatVersion`.

## Queries

Three queries read fee shares. Each takes `prove`, and answers with the values or with a proof of them. Each refuses a contract that does not exist, and a node below protocol version 16 refuses all three. The messages below are abridged from `platform.proto`.

### `getContractFeeShareHolding`

One identity's holding, with the owner pot and paid out. The three say what the holding is owed; the number of shares the contract has is in the contract (`config.feeShares.total`).

```proto
message GetContractFeeShareHoldingRequestV0 {
  bytes contract_id = 1;
  bytes identity_id = 2;
  bool prove = 3;
}

message ContractFeeShareHolding {
  uint32 shares = 1;
  bytes settled_index = 2;     // 16 bytes, a big-endian 128-bit number
  uint64 unclaimed = 3;
}

message ContractFeeShareHoldingState {
  ContractFeeShareHolding holding = 1;  // unset: the identity holds none
  uint64 pot_credits = 2;               // the credits in the owner pot
  optional bytes paid_out = 3;          // 16 bytes, a big-endian 128-bit number
                                        // unset: the contract declares no fee shares
}
```

The response is a `ContractFeeShareHoldingState` or a `Proof`, with the response metadata. For partner A after the worked example above it holds: `shares` 300,000, `settled_index` 12, `unclaimed` 0, `pot_credits` 400,000 and `paid_out` 12,600,000. A client computes what A is owed from them: the index is (400,000 + 12,600,000) / 1,000,000 = 13, so A is owed 0 + 300,000 x (13 - 12) = 300,000 credits.

### `getContractFeeShareHolders`

The holdings of a contract, page by page, in identity id order. A holding with no shares left and credits still to claim is listed too.

```proto
message GetContractFeeShareHoldersRequestV0 {
  bytes contract_id = 1;
  optional bytes start_after = 2;  // an identity id; unset for the first page
  optional uint32 limit = 3;       // 1 to 100; unset asks for 100
  bool prove = 4;
}

message ContractFeeShareHolder {
  bytes identity_id = 1;
  ContractFeeShareHolding holding = 2;
}
```

The response is a list of `ContractFeeShareHolder` or a `Proof`, with the response metadata. A page with fewer holders than its limit is the last one. To read the next page, pass the last identity id of this page as `start_after`. A proof shows that the page is complete, so a node cannot leave a holder out. A limit of 0 or above 100 is refused.

### `getContractFeeShareOffers`

The open offers of a contract, page by page, in the order of the seller's identity id.

```proto
message GetContractFeeShareOffersRequestV0 {
  bytes contract_id = 1;
  optional bytes start_after = 2;  // an identity id; unset for the first page
  optional uint32 limit = 3;       // 1 to 100; unset asks for 100
  bool prove = 4;
}

message ContractFeeShareOffer {
  bytes seller_id = 1;
  uint32 shares = 2;
  uint64 price_per_share = 3;
}
```

The response is a list of `ContractFeeShareOffer` or a `Proof`, with the response metadata. Pages work as those of `getContractFeeShareHolders` do. The offers are **not sorted by price**: a client that wants the cheapest one reads every page.

To read the offer of one seller, ask for a page of 1 that starts right before the seller's id. The page holds the first offer at or after that id, so compare its `seller_id`: only when it is the seller's is the offer the seller's. A later seller's offer, or an empty page, shows that the seller has none.

An offer can change or be gone by the time a purchase executes. See [Buying: `purchase`](#buying-purchase) for how `totalAgreedPrice` protects the buyer.

### What an empty answer means

| Case | `getContractFeeShareHolding` | `getContractFeeShareHolders`, `getContractFeeShareOffers` |
|---|---|---|
| The contract does not exist | refused | refused |
| The contract declares no fee shares | no `holding`, no `paid_out`, and the pot's credits | an empty page |
| The contract declares them and the identity holds none | no `holding`; `paid_out` is set, 0 at first | not applicable |
| `start_after` is past the last holder or seller | not applicable | an empty page |
| The contract declares them and nobody offers any | not applicable | an empty page of offers |

`paid_out` tells a contract without fee shares from an identity without a holding: it is written with the first holdings and never removed.

An identity's own offer is also in the proof of its `setPrice`, and the seller's offer is in the proof of a purchase.

## Proofs

A client that waits for a state transition gets a proof of state. For fee shares the proof is of a fixed set of keys, which follow from the transition and its signer alone. A key that holds nothing is proved absent.

| Transition | The proof shows | Result |
|---|---|---|
| A claim of an owner pot | the claimant's balance and holding, the owner pot, paid out, and the pot's last claim | `VerifiedContractFeeShareClaim`, with what the holding is owed in that state |
| `transfer` | the holdings of the sender and of the recipient, and the sender's offer | `VerifiedContractFeeShareTransfer` |
| `setPrice` | the signer's offer | `VerifiedContractFeeShareOffer` |
| `purchase` | the holdings and the balances of the buyer and of the seller, and the seller's offer | `VerifiedContractFeeSharePurchase` |

The result of the transfer in the example above, as JSON:

```json
{
  "VerifiedContractFeeShareTransfer": {
    "contractId": "6YMt6pKqUnwUijfAULcLUzKpzaaCj8qMqWX2NW1b84bN",
    "senderId": "CEdQs3fgYcjH7RTEoTSQT3dwqz5BH1W5wiPm52jwKvzK",
    "senderHolding": { "shares": 500000, "settledIndex": 12, "unclaimed": 7200000 },
    "senderOffer": null,
    "recipientId": "8oyQNCqAe9NuJKWrKR8V8EN3hZuAijhi7YyWERCdafXg",
    "recipientHolding": { "shares": 100000, "settledIndex": 12, "unclaimed": 0 }
  }
}
```

**A proof shows the affected state. It is not evidence that the transition executed.** The proof says what the keys hold at the block it is of. It names no nonce and no amount moved, and a later transition changes the same keys again:

- after a claim a holding is owed 0, but so is a holding that earned nothing since an earlier claim, and a fee that reaches the pot later in the same block makes it owed something again;
- a transfer leaves two holdings settled at one index, and so does any later transfer or claim of either;
- an offer may have been replaced, bought from or lowered since.

Whether the transition executed is what the receipt of its transaction says. What the block moved is the difference between the state before the block and this state. See [Waiting for results](../evo-sdk/state-transitions.md#waiting-for-results).

Two more things to know about the proof of a claim:

- From protocol version 16 the claim of an owner pot is proved with the same five keys on every contract, with or without fee shares. An update may add fee shares in the very block that pays the pot out, and the keys must not depend on which version of the contract a client holds.
- A client verifies the proof with its own copy of the contract. A copy from before the declaration cannot say how many shares there are. The proof then reads as the payout of a whole pot (`VerifiedContractFeeClaim`) when the pot was paid out whole before the declaration, and is refused otherwise, with a message that the contract is from before the fee shares. In both cases the client fetches the contract again and verifies the same proof again.

A batch of several items is proved as the state each item's keys hold after the whole batch.

Where the values live in state:

```text
[40] PreFundedSpecializedBalances -> [64] owner fee pots -> <contract id>   the owner pot, credits

[64] DataContractDocuments -> <contract id> -> [2] -> [80] fee shares
    ├── [H] holdings -> <identity id>   shares (4 bytes) | settled index (16 bytes) | unclaimed (8 bytes)
    ├── [O] offers   -> <seller id>     shares (4 bytes) | price per share (8 bytes)
    └── [P] paid out                    16 bytes
```

The fee shares tree holds no credits. The credits stay in the owner pot until a claim moves them to a balance.

## Errors

A refusal **with a fee** stays in the block: the signer pays for the work and its nonce is used. A refusal **without a fee** never enters a block: nobody is charged and the nonce stays free.

| Code | Error | When | Refused |
|---|---|---|---|
| 10603 | `StateTransitionNotActiveError` | A contract declaring fee shares, or a batch with a `share` item, before protocol version 16 | without a fee |
| 10906 | `InvalidContractFeeSharesError` | A declaration breaks one of its rules | without a fee |
| 10907 | `InvalidFeeShareAmountError` | A `share` item names 0 shares or more than 1,000,000 | without a fee |
| 10908 | `FeeShareTransferToOurselfError` | A transfer to the identity that signs it | without a fee |
| 10909 | `InvalidFeeSharePriceError` | An offer at 0 credits per share, or costing as a whole more credits than exist | without a fee |
| 10910 | `InvalidFeeShareAgreedPriceError` | A purchase agreeing to less than 1 credit per share, or to more credits than exist | without a fee |
| 10911 | `FeeSharePurchaseFromOurselfError` | A purchase from the identity that signs it | without a fee |
| 20004 | `InvalidSignaturePublicKeySecurityLevelError` | A batch with a `share` item signed with a key that is not `CRITICAL` | without a fee |
| 10429 | `NonIncreasingBatchNonceError` | Two items of one contract whose nonces do not increase in the order of the batch | without a fee |
| 40210 | `IdentityInsufficientBalanceError` | A buyer whose balance does not cover the price | without a fee, or with a fee as a later item of a batch |
| 40218 | `IdentityPublicKeyBudgetExceededError` | A price above the credit budget of the key that signs | without a fee, or with a fee as a later item of a batch |
| 10400 | `DataContractNotPresentError` | A `share` item or a claim names a contract that does not exist | with a fee |
| 20014 | `ContractBoundedKeyOutOfBoundsError` | A batch with a `share` item signed with a key bound to another contract, to one document type or to a contract group | with a fee |
| 40002 | `DataContractConfigUpdateError` | An update changes or removes a declaration | with a fee |
| 40216 | `RecipientIdentityDoesNotExistError` | A transfer to an identity that does not exist | with a fee |
| 41112 | `ContractFeesNothingToClaimError` | A claim of a holding that is owed nothing | with a fee |
| 41113 | `ContractFeeClaimNotAllowedError` | A claim by an identity without a holding | with a fee |
| 41125 | `ContractFeeShareIdentityNotFoundError` | A declaration gives shares to an identity that does not exist | with a fee |
| 41126 | `ContractFeeSharesNotDeclaredError` | A `share` item on a contract that declares no fee shares | with a fee |
| 41127 | `FeeShareHoldingInsufficientError` | More shares than their holder holds: the signer of a transfer or an offer, the seller of a purchase | with a fee |
| 41128 | `ContractFeeSharesLockedError` | A transfer, an offer or a purchase before `lockedUntil` | with a fee |
| 41129 | `FeeSharesNotReleasedError` | Shares a release rule still locks | with a fee |
| 41130 | `FeeShareOfferNotFoundError` | A purchase from an identity without an offer, or a withdrawal without an offer | with a fee |
| 41131 | `FeeShareOfferInsufficientError` | A purchase of more shares than the offer covers | with a fee |
| 41132 | `FeeSharePurchasePriceTooLowError` | The shares cost more at the seller's price than the buyer agreed to | with a fee |

In a batch of several items, an item refused with a fee undoes the items before it. The signer pays, and the nonce of the first item is used. A later item the signer cannot pay for (40210, 40218) is refused this way too.

## What fee shares do not do

- **A declaration cannot be changed.** Not the total, not who got what, not a lock or a release rule, and it cannot be removed. Declare what should hold for the life of the contract.
- **No shares are created or destroyed.** The total is fixed.
- **No bids and no order book.** A seller names a price and a buyer takes it or does not. Platform matches nothing.
- **No list of all offers sorted by price.** An offer is stored under its seller and nowhere else. Whether shares should be listed on the [token marketplace](token-marketplace.md) is an open design question ([#8133](https://github.com/dashpay/platform/issues/8133)).
- **A share is not a token.** It has no token id, is not held in a token balance, cannot be frozen, burned or shielded, and no token transition acts on it. It is a ledger of its own inside the contract.
- **The moderators pot is not shared.** Fee shares divide the owner pot only.
- **Nothing is paid automatically.** A holder is paid when it claims.

## Client support

This chapter describes what a node accepts and answers. Every SDK has the three queries and the four operations, from Platform 5.2.

| Operation | Rust SDK (`dash-sdk`) | JavaScript (`js-evo-sdk`, `sdk.contracts`) | Swift, Kotlin and React Native |
|---|---|---|---|
| Claim | `Identity::claim_contract_fees`, with the `Owner` pot | `claimFees` | `claimContractFees` |
| Transfer | `Sdk::fee_share_transfer` | `transferFeeShares` | `transferFeeShares` |
| Offer, and withdraw the offer | `Sdk::fee_share_set_price` | `offerFeeShares`, `withdrawFeeShareOffer` | `offerFeeShares`, `withdrawFeeShareOffer` |
| Buy | `Sdk::fee_share_purchase` | `purchaseFeeShares` | `purchaseFeeShares` |

- **Reading one seller's offer.** `Sdk::fetch_contract_fee_share_offer` in Rust, `feeShareOffer` in `js-evo-sdk`, and `contractFeeShareOffer` in Swift and React Native (`contractFeeShares.offer` in Kotlin) ask for the page of one and compare the seller for you.
- **What a holding is owed.** The mobile SDKs give it for the wallet's own identities, in `feeShareOwed` of `contractFeeClaimEligibility`. In JavaScript, `owed(contract)` of the state that `feeShareHolding` returns computes it.
- **What a call returns.** A write returns the state its proof shows: the holdings, the offer and, for a purchase, the balances. In JavaScript the calls that transfer, offer, withdraw and buy return the result of the wait: that state is in `result`, and `executionProved` says whether the transition executed. No call names the amount a claim paid, because no proof shows it.
- **A write that may have been sent.** When a call fails after the transition was signed, it may still execute. Do not send it again by itself: read the holding and the offer first, and remember that they show the state, not whether this transition executed.

## See also

- [Action Fees (actionFees)](../contract-keywords/action-fees.md), for the fees that fill the owner pot
- [Contract-Level Keys and config](../contract-keywords/contract-config.md#feeshares), for `config.feeShares`
- [Fee Pots and the Claim](contract-moderation.md#fee-pots-and-the-claim), for the claim transition and the moderators pot
- [Atomic Multi-Item Batches](../state-transitions/atomic-batches.md), for batches of several items
- [Error Codes](../error-handling/error-codes.md)
