# generatedFrom

`generatedFrom` says that the platform generates a string property's value with a system function of other properties of the same document, its params. The functions change the case of a string (`lowercase`, `uppercase`, `capitalize`, `camelCase`, `snakeCase`), or fold a name so that names differing only by case or by look-alike characters read the same (`homographSafeASCII`): reach for that one when a unique index must treat `Bob`, `BOB` and `B0B` as one name. A client may leave the property out, and the platform generates it when the document arrives; a client that sends it has it checked. The check reads only the document being written, so it costs no state reads.

From protocol version 15 an integer property can be generated too, with `sys.tokens.decimals`: the decimals of the token an identifier property names, read from the token's contract. A value read from state is generated when the document is created and kept after (see [Functions that read state](#functions-that-read-state)). From protocol version 17, `sys.random.uniform` is an integer the platform draws at random in the block after the one that creates the document (see [Functions drawn at random](#functions-drawn-at-random)).

| | |
|---|---|
| **Where** | A string property, at the top level or inside an object; from protocol version 15 also an integer property, for `sys.tokens.decimals` and from protocol version 17 for `sys.random.uniform`. Not on a typed array or its `items`, and not beside `$ref` |
| **Value** | `{ "function": <name>, "params": [<path>, ...] }`: a system function, and as many params as it takes, each the dotted path of a property of the same document type (`"profile.display"` for a nested one), 1 to 256 characters (ASCII, as property names are, so as many bytes). `sys.random.uniform` takes none: `params` is `[]` |
| **Default** | Absent: no rule |
| **Since** | protocol version 14; `sys.tokens.decimals` protocol version 15; `sys.random.uniform` protocol version 17 |
| **On update** | Fixed: adding, removing or changing it is refused (`IncompatibleDocumentTypeSchemaError`, 10246); a property an update adds may declare it only when one of its params is new too (`DocumentTypeUpdateError`, 40212), so `sys.random.uniform` can only come with a new document type, and the `minimum` and `maximum` it draws from are fixed as well |
| **Errors** | `DocumentPropertyNotGeneratedError` (10424) on a document, from protocol version 16 `DocumentGeneratedPropertiesTooLargeError` (10435) for a document that leaves out more generated text than the platform writes, and from protocol version 15 `ReferencedEntityNotFoundError` (40120) for a token that does not exist; at registration `JsonSchemaError` (10101) or `InvalidContractStructure` (10231); on update `IncompatibleDocumentTypeSchemaError` (10246) or `DocumentTypeUpdateError` (40212) |

## Example

```json
"handle": {
  "type": "object",
  "indices": [
    { "name": "byNormalizedLabel", "properties": [{ "normalizedLabel": "asc" }], "unique": true }
  ],
  "properties": {
    "label": {
      "type": "string", "pattern": "^[a-zA-Z0-9-]{3,63}$", "maxLength": 63,
      "position": 0
    },
    "normalizedLabel": {
      "type": "string", "maxLength": 63,
      "generatedFrom": {
        "function": "sys.stringTransformations.homographSafeASCII",
        "params": ["label"]
      },
      "position": 1
    }
  },
  "required": ["label", "normalizedLabel"],
  "additionalProperties": false
}
```

A client creates `{ "label": "Bob" }` and the stored document holds `{ "label": "Bob", "normalizedLabel": "b0b" }`. A second handle `{ "label": "B0B" }` generates the same `b0b` and is refused by the unique index. A client that sends `{ "label": "Bob", "normalizedLabel": "b0b" }` gets the same result; one that sends `"normalizedLabel": "bob"` is refused with `DocumentPropertyNotGeneratedError`.

The generated property needs no `pattern` of its own. Every value it can hold is what the function generates from params that passed their own patterns: here `label` admits ASCII letters, digits and `-`, so `normalizedLabel` can only ever hold `a` to `z` without `i`, `l` and `o`, digits and `-`. It keeps `maxLength` because it is indexed, and an indexed string declares one of at most 63.

The DPNS `domain` type declares this rule for `normalizedLabel` and `normalizedParentDomainName` from protocol version 15 (DPNS contract v3). Before it, the type's create data trigger checked the same rule.

## Functions

Functions are system functions, built into the platform and named under `sys.`; any other name is refused at registration. The prefix keeps them apart from functions a contract may bring in a later protocol version. They are grouped in namespaces, and each one declares how many params it takes. The `sys.stringTransformations` functions each take one string:

| Function | Returns | Example |
|---|---|---|
| `sys.stringTransformations.lowercase` | The string with `A` to `Z` lowercased | `Hello World` to `hello world` |
| `sys.stringTransformations.uppercase` | The string with `a` to `z` uppercased | `Hello World` to `HELLO WORLD` |
| `sys.stringTransformations.capitalize` | The first character uppercased and every other lowercased | `hELLO wORLD` to `Hello world` |
| `sys.stringTransformations.camelCase` | The words joined, the first lowercased and every later one capitalized | `Hello World`, `hello_world` and `HelloWorld` to `helloWorld` |
| `sys.stringTransformations.snakeCase` | The words lowercased and joined with `_` | `Hello World`, `helloWorld` and `hello-world` to `hello_world` |
| `sys.stringTransformations.homographSafeASCII` | The string with `A` to `Z` lowercased, then `o` turned into `0` and `i` and `l` into `1` | `Lil-Olive` to `111-011ve` |

The string transformations change ASCII characters only and keep every other character as it is (`Olé` becomes `01é` under `homographSafeASCII`, `OLÉ` becomes `olÉ` under `lowercase`). They use no Unicode tables: Unicode case mappings change between releases of the tools a node is built with, and two nodes that lowercased a character differently would disagree about a document. On ASCII, `homographSafeASCII` is exactly what the DPNS trigger computes.

`camelCase` and `snakeCase` split the string into words. Every ASCII character that is neither a letter nor a digit (a space, `-`, `_`, `.` and so on) separates words and is dropped. A word also starts at an ASCII uppercase letter that follows anything other than another ASCII uppercase letter (`helloWorld` is `hello`, `World`), or that follows one and is followed by an ASCII lowercase letter (`XMLHttpRequest` is `XML`, `Http`, `Request`, so it becomes `xmlHttpRequest` or `xml_http_request`). Characters outside ASCII belong to the word they are in. Every transformation gives back its own output unchanged.

`lowercase`, `uppercase`, `capitalize` and `homographSafeASCII` keep the length of the value, and `camelCase` never lengthens it, but `snakeCase` can: `aBcDeF` becomes `a_bc_de_f`. Give a generated property a `maxLength` that admits what its function can generate from its params' longest value.

The `sys.tokens` functions (protocol version 15) each take one identifier, a token's id, and read the token's configuration:

| Function | Returns | Property |
|---|---|---|
| `sys.tokens.decimals` | The token's decimals, from its conventions, 0 to 255 | An integer property whose `minimum` and `maximum`, when declared, admit 0 to 255, with no `enum`, `const`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf` |

A string transformation refuses nothing; a `sys.tokens` function refuses a token that does not exist (see below). Which characters a value may hold is the job of each param's `pattern`: `homographSafeASCII` resists look-alike names only where that pattern admits ASCII alone, as DPNS's does. A contract that admits other scripts can hold two names that look alike but generate different values.

### Functions that read state

A token's decimals live in its contract and can change (a `Conventions` update by whoever controls them). So a property a `sys.tokens` function generates is generated when the document is created and kept after:

```json
"order": {
  "type": "object",
  "properties": {
    "tokenId": {
      "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
      "contentMediaType": "application/x.dash.dpp.identifier",
      "position": 0
    },
    "price": { "type": "u64", "minimum": 1, "position": 1 },
    "decimals": {
      "type": "u8", "minimum": 0, "maximum": 255,
      "generatedFrom": { "function": "sys.tokens.decimals", "params": ["tokenId"] },
      "position": 2
    }
  },
  "required": ["tokenId", "price", "decimals"],
  "additionalProperties": false
}
```

- **Create.** The platform reads the token named by `tokenId` and writes its decimals into a document that leaves `decimals` out; a sent value must equal them. A token that does not exist refuses the document with `ReferencedEntityNotFoundError` (40120), naming the param.
- **Replace.** While the replace keeps `tokenId`, the document keeps the decimals it holds, whatever the token's decimals are now: a left-out value is the stored one, and a sent one must equal it. A replace that names another token reads that token's decimals, as a create does.
- **Cost.** Each read is billed to the write: the token's contract info, and its contract unless it is the document's own. So is the double SHA-256 that recomputes the token's id from that contract info to check it.
- **Clients.** A client holds no state, so it leaves the property out: the SDK's transition builders remove it, the document checks do not refuse it left out (a `required` naming it included: a client's schema check reads a value the property admits in its place), a client's check of the [`propertyConstraints`](property-constraints.md) rules does not judge a rule reading it, and a proof verifier takes the value from the proved document, where the platform judged it.

Here `price` is per whole token at the order's `decimals`, so a later change of the token's decimals does not reprice the order.

### Functions drawn at random

The `sys.random` functions take no params. The platform draws their value from the random seed of the block that creates the document: a threshold signature that the validators of the block make once the block is committed, so nobody can compute it before the document is part of the chain. The next block carries that signature, the seed, and draws the values from it before it does anything else.

| Function | Returns | Property |
|---|---|---|
| `sys.random.uniform` | An integer drawn uniformly from the property's `minimum` to its `maximum`, both included | An integer property of at most 64 bits declaring both a `minimum` and a `maximum` inside its type, the `minimum` not above the `maximum`, with no `enum`, `const`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf`, so every value drawn passes its schema |

```json
"card": {
  "type": "object",
  "documentsMutable": false,
  "properties": {
    "name": { "type": "string", "maxLength": 32, "position": 0 },
    "rarity": {
      "type": "u8", "minimum": 1, "maximum": 100,
      "generatedFrom": { "function": "sys.random.uniform", "params": [] },
      "position": 1
    }
  },
  "indices": [{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }],
  "required": ["name"],
  "additionalProperties": false
}
```

- **Create.** The document is stored without the property, and a sent value is refused with `DocumentPropertyNotGeneratedError` (10424): a client cannot pick it. The next block writes the drawn value into the document and enters it into the indexes that hold the property. A document deleted in the block that created it is skipped.
- **Pending.** A document that lacks a property its type draws waits for its draw, or has lost it (see below): in Rust, `DocumentTypeBasicMethods::pending_random_properties` names the properties it waits for; `SDK.documentGetPendingRandomValues` in Swift and `sdk.documents.pendingRandomValues` in Kotlin fetch a document with their names. Until then the document is in no index that holds the property, so a query, a count or a ranking by one of these indexes leaves it out. Every such index says so with [`skipIfAbsent`](indexes.md#skipifabsent), naming the property: `"skipIfAbsent": ["rarity"]`. The other optional properties of the index keep their meaning when only the drawn one is named. The values of a document are drawn together, so an index holding several names at least one of them. A skip property is a property of the document itself, so a value drawn inside an object can only be in an index that also holds one outside it.
- **A value that cannot be written.** Every document is drawn on its own. Where the values of one cannot be encoded, or the database refuses its write, everything that write did is undone, the document stays without the values for good, and the others are drawn all the same. Every node leaves out the same document, reports it in its log and counts it (`abci_failed_random_draws_total`), each time it runs the block. A client tells by the document alone: one that still waits in a state later than that of the block that created it has lost its values. `wait_for_random_values` then fails with an error of its own, `RandomValuesNotWritten`. Any other error while drawing, such as one of the storage, stops the node.
- **Replace.** The document keeps the value drawn for it: a left-out value is the stored one, and a sent one must equal it. While the document waits, the property stays absent and a sent value is refused. A replace never draws again.
- **Prices and sales.** A pending document can be priced, sold and transferred like any other: the sale of an unopened item. The seed is public shortly before the next block, so a seller may still change the price, and a buyer may still choose, knowing the value. An application that must not allow it waits for the drawn value.
- **Cost.** The create pays for the draw: the bytes the value adds to the document; the document's entries in each index holding the property, at what Drive's fee estimation gives for inserting them without reading state; and two fees of the schedule's `random_draw` group, one for each unit of draw work and a flat one for the seed, which the whole chain waits for. The flat one is not raised by the user fee increase, counts against the budget of the signing key beforehand when the signer pays the gas, and is left out when the batch is refused: no block waits for its seed then. The draw work is part of the insert, whose processing a refused batch pays for the creates before the refused item, without their storage. A change of the document before its draw pays what its entries then take more, when it makes a value beside the drawn one longer.
- **Draw work.** The next block draws before it does anything else, so what a block may ask for is limited. The work of a document is one unit for each 500 elements its lists may have or part of them, a property counting as ten elements, and one for each value drawn. So up to 50 properties without lists are one unit. Each reference its indexes take a value through (`cardId.name`) is one unit too, since the draw reads the referenced document. That one's type may hold at most 200 properties or 2,000 list elements together, or registration refuses the index. For each entry it has in an index holding a drawn property, it is one unit and one for each property of the index. For each entry in any other index, which the draw refreshes because an entry commits to the document it points at, it is one unit and one for each four properties of the index or part of them. Either way an entry takes one more for each two rankings of the index or part of them, every level and axis it ranks being one. So a type with one drawn value takes 2 units, 4 with an index on it, and 10 with three further indexes of up to four properties that rank nothing; overlapping windows and lists multiply the entries. A type whose documents take more than 64 units is refused at registration, and a block takes creates up to 192 units together. A create that finds no room waits for a later block. A batch whose creates take more than 192 units by themselves would wait for ever, so it is refused (`RandomDrawWorkExceededError`, 10436).
- **When a create waits.** A create that does not fit in the block, that comes in the block handing the chain over to another validator quorum, or in the block activating protocol version 17, is not refused: the proposer leaves it for a later block. Such creates also come after every other state transition in the mempool, whatever user fee increase they pay, and the increase orders them only among themselves. So they wait for as long as other transitions fill the blocks, and are the first to leave a mempool that is full.
- **Clients.** As for a value read from state: the SDK's transition builders remove the property, the document checks do not refuse it left out (a client's schema check reads the `minimum` in its place), and a proof verifier takes the value from the proved document. The proof of a create shows the document without the value until the next block. The proof of a batch shows the state its items leave, so each document it created is there with or without its value in the same way. Every create of a batch is drawn and paid for by itself, and a batch that a later item undoes asks for nothing. An application need not wait for it: `wait_for_random_values` of the SDK (`sdk.documents.waitForRandomValues` in JavaScript and Kotlin, `SDK.documentWaitForRandomValues` in Swift, `dash_sdk_document_wait_for_random_values` over the FFI) takes the seed as soon as the quorum has signed it, which is before the next block, checks it with the key that verified the document's proof, refuses a seed of any other block than the one the proof is about, and computes the values the next block will write. Such early values hold once the next block is committed. An application must not show them as final before that: it fetches the document again when that block is there and compares it. It asks for them right after the create: asked later about a document that lost its values, the function can only tell if the document says when it was created (`$createdAt` or `$createdAtBlockHeight`). Where the network runs a protocol version newer than the SDK knows, it fails while the document still waits: the values are then read after the next block.

A document waits for its value between two blocks, so the property may not be listed in `required` (nor carry `requiredSince`), and every object holding it must be, without `requiredSince`, so that the document has the object the value goes into.

A value nothing can refuse once it is drawn may not be read by anything that judges a write, which would judge the document before its draw, nor feed anything that has to stay within bounds. So registration also refuses the function:

- on an [indexOnly](index-only.md) type, which keeps no document, on a type that keeps history (`documentsKeepHistory`), which would keep the document without its value, and on a type with a contested index anywhere, since a contested document waits in its contest and the one a contest awards would never be drawn;
- on a property in an index that does not leave out a document waiting for its draw (`skipIfAbsent`), which the draw would have to move from the missing value to the drawn one. An index can skip only on a property declared outside any object, and can rank no level above the one it skips on. So a value drawn inside an object can be indexed only beside one drawn outside it, and no ranking can stand above a drawn value;
- on a property in a unique index, where two drawn values could collide, and on a property summed or averaged, by `documentsSummable` or an index's `summable` or `averageable`, which has to be required; an ordinary index may hold it, but not one that sums or averages another property, since the draw adds the document's value to the group of the drawn value;
- in an index the create could not prepay the draw's entries for: an `integerRange` index on the property, which files one value in more windows than another, an index skipping documents on another stored property a replace or a moderator's change in the same block could add before the draw (`skipIfAbsent`, or a typed array), and an `integerRange` index whose source a replace could move into more windows; a property is safe there when the type's documents are immutable, or the type lists it `immutable`, and no moderator may change it;
- on a type whose moderators delete documents keeping a record of them (`deleteKeepsRecord`, on by default): a restore puts a removed document back as it was, still waiting if it was removed before the draw, and nothing draws it after;
- on a property a reference declared on the type reads (a `where` value, a `findBy` source, a function's params, a key id), or an `encryptedFor` names as a key;
- on a property a rule reads: a [`propertyConstraints`](property-constraints.md) or `deleteConstraints` rule (`$old.` included), an `immutable` entry's condition or `retractedWhen`, a permission's `when`, a role's `where`, and a `countOf` keyed by it;
- on a property another type reads through a reference: a `where` entry comparing it, a rule's `referenced` operand, a derived index property (`cardId.rarity`), a lookup's key or a `chooseFirst` order, since the draw moves nothing they wrote or judged before it.

The property and every object holding it are declared in place, as for a `sys.tokens` function.

## Params

For now a param is always a property of the same document, written as its dotted path: a string property for the string transformations, an identifier property (one carrying `refersTo` included) for the token functions. The form leaves room to add, in a later protocol version, literals (`{ "const": ... }`), system values such as `"$ownerId"` and nested calls, without changing what parses today.

## How it works

- **Generated on arrival.** When a document create or replace, or the values of an [index-only](index-only.md) delete, leaves the property out and supplies every param, the platform writes the generated value into the document before anything reads it: contest detection, the schema validation, the indexes and the stored document all see it. A property the document sends is left as sent. A generated value then goes through the property's own schema like a sent one, so any bound it declares, such as `maxLength`, should admit every value the function can generate from its params.
- **A limit on what the platform writes.** From protocol version 16 the values the platform writes into one document take at most 65,535 bytes together (`max_document_generated_bytes`). Each value counts as the longer of itself and the text it is generated from, because generating it reads all of that text. The platform adds them up in the document type's order before it writes any, and a document over the limit is refused with `DocumentGeneratedPropertiesTooLargeError` (10435), which names the document type and the first property that passes the limit; nothing is written and the transition pays for the refusal like any other. A value the document sends is not counted, so sending some of the values brings the rest under the limit, as long as the transition still fits its own size limit (also 65,535 bytes). The SDK's transition builders send every generated string value, so with them it is the transition size that bounds a document; a document too large for either needs shorter source values.
- **Checked after the JSON schema.** Wherever a document's properties are validated, on every create and replace included and in a client that validates a document before sending it, the property must hold what the function generates from its params, and must be absent when a param is. A document that repeats a key in an object on the way to the property or to a param is refused too, since the value it holds there would be ambiguous. A property that breaks this refuses the transition with `DocumentPropertyNotGeneratedError` (10424), which names the document type, the property, the function and its params. A schema error on any of the values is reported first, except for a `sys.tokens` function, whose value the platform checks earlier, while it builds the write (see [Functions that read state](#functions-that-read-state)): its refusal comes before any schema error.
- **Absent params.** A property one of whose params is absent must be absent too. To make the params required in effect, list the generated property in `required`: a document without them then fails the schema.
- **Replace.** A replace is judged on the whole new document. Leave the property out to have it generated from the new params; a stale value sent with changed params is refused.
- **Read from state.** A `sys.tokens` value is written or checked while the platform builds the write, before the rest, and kept from the document's creation: see [Functions that read state](#functions-that-read-state).
- **Drawn at random.** A `sys.random` property is absent from a created document, and drawn in the next block: see [Functions drawn at random](#functions-drawn-at-random).
- **Transfers, purchases and deletes by id** do not change the data and are not judged. An index-only delete is: its values are generated and checked like a create's, so a stale value, or one without its params, refuses it.

For a string transformation, the SDK's transition builders generate the property from the document's params, replacing any value the document holds and leaving it out when a param is absent, so a transition built from a document carries the value the platform would generate, and contest detection sees it. A document fetched, edited and sent back through them therefore carries the value of its new params, not the stale one. The property-constraint pre-checks of the JavaScript and FFI SDKs judge the document the same way. A client that validates a document it built, before building a transition, should generate it first (in Rust, `DocumentTypeBasicMethods::regenerate_generated_properties`) or set the value; otherwise the local check reports the property missing. The proof a client verifies after a create or replace is checked against the document with the generated value, as the platform stored it. A `sys.tokens` property is the exception: the builders and `regenerate_generated_properties` remove it rather than guess a value from state, as described under [Functions that read state](#functions-that-read-state).

## Rules at registration

- The keyword is allowed only on a string property (from protocol version 15 also an integer property, for `sys.tokens.decimals`, whose `minimum` and `maximum` admit 0 to 255 and which declares no `enum`, `const`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf`, and from protocol version 17 for `sys.random.uniform`, as described under [Functions drawn at random](#functions-drawn-at-random)), and not beside `$ref`, whose definition replaces every keyword written next to it (declare it in the definition instead). On any other property, a typed array and its `items` included, the meta-schema refuses it (`JsonSchemaError`, 10101).
- `function` must name a system function, and `params` must list 1 to 16 params, as many as the function takes (none for `sys.random.uniform`, whose `params` is `[]`). The meta-schema refuses an unknown function or an empty or overlong list (`JsonSchemaError`, 10101); it does not know `sys.random.uniform` before protocol version 17, and a transition carrying typed definitions that use the function is not active at an earlier version.
- Every param must name another string property of the same document type (an identifier property for a `sys.tokens` function; not an object, not a system property, not the declaring property), and that property may not be generated itself.
- A `sys.tokens` function is refused on an [indexOnly](index-only.md) type, whose deletes send their values again where a kept value could not be checked, on a property in a contested index, since a client, which leaves the property out, could not tell whether its document joins a contest, and on a property inside an object declaring `const` or `enum`, which compare the whole object, the value included (to allow some tokens only, declare `enum` on the token property). The property and every object holding it are declared in place, without a `$ref`: a client checks its document with a value the property admits in place of the one it leaves out, and a `$ref` would bring in schemas, the definition's own references and the keywords beside it included, that registration does not judge.
- Neither the declaring property nor a param may be [transient](transient.md) or sit inside a transient object: a transient value is never stored.
- Every param must sit inside every object that holds the declaring property: a top-level property may take any param, but `profile.normalized` must take params inside `profile`. A document that supplies the params then always holds the object the platform writes the value into.
- On a contract update, a new property may declare `generatedFrom` only when one of its params is new too. Documents stored before the update were never generated, so a new generated property whose params all existed is refused (`DocumentTypeUpdateError`, 40212), and so is any new `sys.random` property, which has none. The `minimum` and `maximum` of a `sys.random` property may not change either (40212): a document waiting for its draw is drawn from the range its creator read.

The meta-schema (from protocol version 15, the native schema check) refuses the shape errors of the first two rules with `JsonSchemaError` (10101). The parser refuses a function with the wrong number of params, an integer property that cannot hold every value `sys.tokens.decimals` generates, and a declaration that breaks the param rules (the third to sixth), with `InvalidContractStructure` (10231). The update rule refuses with `DocumentTypeUpdateError` (40212).

## See also

- [Generated Properties](../data-model/documents.md#generated-properties-generatedfrom), the deep dive
- [Property Schemas](property-schemas.md), for `pattern` and `required`
- [Indexes (indices)](indexes.md), for the unique index that usually reads the generated property
- [Contract Keywords overview](../contract-keywords.md), for the conventions of these tables
