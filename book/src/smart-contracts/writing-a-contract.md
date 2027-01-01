# Writing a Contract

A contract is a Cargo workspace with one crate for each module. The crates are `no_std` and
depend on `dash-sdk-contract`. Start one with:

```sh
cargo install --git https://github.com/dashpay/platform --tag <release> cargo-dash-contract
rustup target add wasm32-unknown-unknown
cargo dash-contract new counter
cd counter && cargo dash-contract test
```

`packages/dash-contract-example` is a larger one, with two modules, a predicate and calls between
two contracts.

## Documents

`#[persistent]` stores the values of a struct as documents:

```rust
#[persistent(collection = "score", write = "contract")]
#[index(name = "byClass", fields(class), count, sum = "points")]
pub struct Score {
    #[document_id]
    pub id: DocumentId,
    #[field(position = 0, min_chars = 1, max_chars = 63)]
    pub class: String,
    #[field(position = 1, min = 0, max = 1_000_000)]
    pub points: i64,
    #[field(position = 2, immutable)]
    pub player: IdentityId,
}
```

The attributes write the [document type](../contract-keywords.md) the contract is created with.
They declare its rules; Platform enforces them, on the contract as on everybody else. What has no
option is set by a function named in `configure`, by the names of the schema.

`write` says who creates documents of the type, and becomes
[`creationRestrictionMode`](../contract-keywords/ownership-and-trading.md#creationrestrictionmode):

| `write` | Who creates | Mode |
|---|---|---|
| `"anyone"` (the default) | every identity, and the contract | 0 |
| `"owner"` | the contract's owner, and the contract | 1 |
| `"contract"` | the contract's code alone | 2 |

A document the contract creates is owned by the contract, whatever the mode. The contract
replaces, deletes and transfers the documents it owns, and never one that belongs to a user.
A user can hand it a document of one of its `transferable` types with a plain transfer to the id
of the contract. A document of the contract that somebody buys, on a type that is for sale, is paid
into the bucket `main`; its price is set by whom the `permissions` of the type name, as code cannot.

`Context` reads and writes them:

```rust
ctx.documents::<Score>().get(id)?;                       // Option<Score>
ctx.documents::<Score>().load(id)?;                      // Score, or the call fails
ctx.documents::<Score>().by_class().eq(class).fetch()?;  // Vec<Score>
ctx.documents::<Score>().by_class().eq(class).count_and_sum()?;

ctx.documents_mut::<Score>().insert(score)?;             // DocumentId
ctx.documents_mut::<Score>().edit(id, |score| { score.points += 1; Ok(()) })?;
ctx.documents_mut::<Score>().delete(id)?;
```

`storage_payer` says who pays for the storage of what the code writes, and is refunded when it is
gone: `"call"` (the default) is the signer, or the bucket of a scheduled call, and `"contract"` is the
contract, out of its bucket `main`. One write can choose for itself:

```rust
ctx.documents_mut::<Score>().paid_by(StoragePayer::Contract).insert(score)?;
```

The capability `credits` is needed for that. The payer can change: whoever writes a document last pays
for all of it, and who paid before is refunded. If `main` holds too little, the call fails. See
[what to look out for](#what-to-look-out-for) before a contract pays for what others make it store.

Each index gives a method of its name, which offers what the index can answer and nothing it
cannot. A count or a sum is one read of the index, however many documents it covers.

`query()` takes any other question Platform's indexes answer: groups, the best of a
[ranked index](../contract-keywords/ranked.md), one window of a
[time range index](../contract-keywords/time-range.md), or the documents whose list contains an element:

```rust
ctx.documents::<Review>()
    .query()
    .window("$createdAt", WindowSelection::Newest, None)
    .group_by("place")
    .limit(10)
    .ranking(Select::Count, false)?;                     // the ten most reviewed places today
```

A question no index answers fails the call. `MemoryHost` and `Compiled` count and rank by walking the
documents and refuse windows; whether an index answers shows in a `Sandbox`. In a call, an `in`
condition cannot pin a ranking, and only a ranking takes an `offset`.

An entry that takes `&mut self` holds the document while its body runs. If the body also changes the
same document by its id, the host refuses to write over that change, and the call fails.

A `singleton` type has one document, which only the code writes. `ctx.singleton::<T>().load()`
returns the default until it is stored.

A value is stored when `insert` or `edit` says so, or when an entry that takes `&mut self`
returns `Ok`. Changing any other value changes nothing. Everything stored is public: a private
Rust field is a document property like any other.

## Methods

`#[entry]` lets others call a function:

```rust
#[entry(name = "score.create", callers(identities), deposits(credits))]
pub fn create(ctx: &mut Context, class: String) -> Result<DocumentId> { .. }

impl Score {
    /// The first argument of `score.add` is the id of the score.
    #[entry(name = "score.add")]
    pub fn add(&mut self, ctx: &mut Context, points: i64) -> Result<()> { .. }
}
```

`callers` allows `identities`, other `contracts` and `jobs`, which are the scheduled calls of the
contract itself, all of them if absent. A scheduled call of another contract needs `contracts`.
`deposits` says what may be given with a call; without it the network refuses a call that gives
something. `while_frozen` keeps a method callable while the contract has frozen itself.

An argument or a result is anything of `ContractType`: integers, `bool`, `f64`, `String`, byte
arrays, identifiers, `Option`, `Vec`, and a struct or an enum without data that derives it.

### Who is calling

| | |
|---|---|
| `ctx.caller()` | who called this method: an identity, a contract or a scheduled call |
| `ctx.calling_identity()?` | that identity, or an error for any other caller |
| `ctx.signer()` | who signed the transaction, however many contracts are in between. `None` in a scheduled call |
| `ctx.require_owner()?` | fails unless the contract's owner calls directly |
| `ctx.require_role(role)?` | fails unless the calling identity holds the role: `$contractOwner`, a [group](../data-model/contract-groups.md) as `#<position>`, or a shared role as `@<name>` |

Authorize by the caller. A contract in between can make a user sign for something the user did
not mean, and the signer does not tell.

### Errors

A method that returns an error, panics, or asks for something Platform refuses ends the whole
transaction, and nothing it did is kept. A contract never sees a refusal, so it cannot catch
one. What may be absent is a value and no error: `get` returns an `Option`, `cancel_job` a `bool`.

```rust
pub const OUT_OF_RANGE: Error = Error::new(1, "the points are out of range");
ensure!((0..=limit).contains(&points), OUT_OF_RANGE);
```

The code and the message are in the error the caller gets and in the receipt.

The caller also chooses what a call may cost (`maxUnits`, `maxFee`), and so can let it fail if it
takes the more expensive way. Where the caller may not like what the code decides, make both ways
cost about the same, or let anybody make that call.

Arithmetic that overflows panics, in what is deployed as in a test: the build turns the checks on
whatever the profile says. Use `checked_add` and its like to return an error of your own, and
`wrapping_add` where you mean to wrap. The checks cost units in code that does little but arithmetic,
such as that of elliptic curves. For a dependency whose own tests cover that, turn them off in the
workspace with `overflow-checks = false` under `[profile.release.package.<name>]`.

## Credits and tokens

A contract holds credits and tokens in named **buckets**. `main` is the one a deposit goes to
unless the method says otherwise.

```rust
use dash_sdk_contract::assets::{contract, identity};

ctx.main_bucket().balance(Asset::Credits)?;
ctx.bucket_mut("prizes").pay(identity(winner), credits(1_000))?;
ctx.bucket_mut("prizes").pay_many(Asset::Credits, winners)?;   // up to 100 of (recipient, amount)
ctx.bucket_mut("prizes").pull(tokens(token, 5))?;   // from the signer, within a right
let own = contract(ctx.contract_id());
ctx.own_token_mut(0).mint(own, 100)?;
ctx.token(token).is_frozen(holder)?;
ctx.token(token).is_paused()?;
```

A caller hands something over in two ways. A **deposit** is given with the call, whatever the
code does. A **right** lets the code take up to an amount in this call; a contract that calls
another one passes on only the rights it names.

`own_token_mut` acts on a token of the contract itself, by the token's own rules: it mints, burns,
freezes, pauses, sets the price anybody can buy at, and changes the most units there can be and who
has which power. Name `$contractId` in the token's configuration as the identity that may do so. What
a direct purchase pays goes to the contract's owner. Changing what a token is raises the version of the
data contract, so an update its owner signed before is refused; leave such a change to methods only
the owner can call. The names of the token, how it is given out over
time and how it can be traded are changed by an identity only.

The issuer of a token can freeze what one identity holds or pause the token for everybody. A payment
that this stops ends the whole call, so code that pays many people in a foreign token asks
`is_frozen` and `is_paused` first. A frozen identity can still receive if the token's configuration
says so. What a contract holds cannot be frozen, only paused.

Only contracts whose manifest lists the capability may ask for these. See
[the workspace file](deploying.md#the-workspace).

## Modules and other contracts

A version has up to 32 modules, each with a memory of its own. They call each other's
`#[entry(internal)]` functions through an `#[interface]`:

```rust
#[interface]
pub trait Points {
    fn add_points(current: i64, delta: i64, limit: i64) -> i64;
}

Points::module("points").add_points(ctx, current, delta, limit)?;
```

A contract calls a method of another one in the same way, with `ScoreBoard::contract(id)`. The
call always runs the other contract's active version, so its author can change what it does.
Neither modules nor contracts can call back into one that is still running.

## Deciding what users write

A **predicate** judges writes of users to documents of a type, as a part of the user's own
transaction:

```rust
#[predicate(actions(create, replace), max_units = 1_000_000)]
pub fn polite(ctx: &Context, write: &Write<Comment>) -> Result<()> {
    let Some(comment) = &write.new else { return Ok(()) };
    ensure!(!shouts(&comment.text), SHOUTING);
    Ok(())
}
```

It reads and cannot write. The writer pays for it, and has to hold the price of `max_units` for
the write to be admitted, so keep it small. What the predicate reads from Drive counts against
the same amount, and so does [loading its module](execution.md#what-it-costs), 30,000 units and about
seven for each byte. Put predicates into a small module of their own. An error refuses the write with `DocumentRefusedByContractError` (41618); a
panic or an exhausted limit does with `ContractCallFailedError` (41605). While the contract cannot
run, because it is frozen or the network has paused smart contracts, the writes it judges are
refused.

A [gas sponsor](../fees/overview.md) pays for a write that is let through and never
for a refused one. So the signer of a sponsored write that a predicate judges needs enough credits
to pay for a refusal, or the write is not admitted (`IdentityInsufficientBalanceError`, 40210).

A predicate does not see everything that changes a document of its type:

- The contract's own writes. Its methods check what they write.
- Items of one batch are each judged by the state before the batch.
- Erasing a deleted document's history, the actions of moderators, the expiry of a document's
  time to live, the award of a contested document, and a document that a reference of another
  one consumes.

Use the rules of the document type where they can say it, such as
[`propertyConstraints`](../contract-keywords/property-constraints.md),
[`permissions`](../contract-keywords/permissions.md) and
[`refersTo`](../contract-keywords/refers-to.md). They need no code, cost less, hold for the
contract too, and clients check them before sending.

## Scheduled calls

```rust
ctx.schedule(
    Job::new("round.close", closes_at_ms, 50_000_000)
        .argument(round)?
        .paid_from("jobs")
        .on_failure(OnFailure::Retry { attempts: 3, interval_ms: 60_000, then: AfterRetries::Skip }),
)?;
```

The call runs in the first block from that time on that has room for it, never before. How late that
is depends on what others scheduled. Its arguments take up to 16 KiB. The bucket pays for it then.
If the bucket cannot pay the most the call may cost, or the method no longer takes scheduled calls,
the job is removed, and the bucket pays for finding that out as far as it can. While either contract
is frozen the job waits, and then goes on with the next run that is due. A contract that froze
itself still gets the calls it scheduled of its own `while_frozen` methods, so one of them can end
the freeze. `every` repeats the call. `cancellable_by` names an identity that may cancel it, beside
the contract.

A job that is not due yet and one that failed are ordinary states, so make the called method
check that it still has something to do.

## Testing

`dash-contract-test` tests a contract in three ways, each slower than the one before:

| | What runs | Shows |
|---|---|---|
| `MemoryHost::serve` | your functions, as ordinary Rust | whether the logic is right |
| `Compiled` | the built modules in DashVM | the same as WebAssembly, and the computation units |
| `Sandbox` (feature `platform`) | signed transactions on a Platform of its own | what the network does, rules and fees included |

The first two run against a `MemoryHost`. `MemoryHost::for_package(package())` holds a document to
its schema and its unique indexes, and the code to its capabilities; `MemoryHost::new()` takes
anything. `Compiled` also checks who may call a method and with which deposits. Neither knows
another rule of Platform. Before you deploy, run each method once in a `Sandbox`. Its receipts say what the calls
cost, which is what to derive `maxFee` from.

## What to look out for

- **Bounds.** Everything a caller can make grow, such as a list you walk, ends in a call that
  costs too much to succeed. Use the counts and sums of an index, and pages.
- **Storage the contract pays for.** Whoever can call a method that stores something at the contract's
  expense can empty `main` with it, as a refund is less than the price, and the contract stands still
  when `main` is empty. Limit who can do that and how often, or take a deposit for it. Keep what
  belongs to users in another bucket than `main`.
- **Time.** `ctx.block()` has the block's time, which moves in steps. Proposers choose which
  transactions a block has and in which order.
- **Aliases.** Two arguments can name the same document. A method that moves something from one to
  the other has to check that they differ.
- **Floats.** `f64` arithmetic gives the same result on every node. Decimal amounts do
  not belong in it all the same.
- **Updates.** A new version finds the documents of the old one. A document type changes only as
  [data contracts](../data-model/data-contracts.md) allow; give new properties a meaning when they
  are absent.
