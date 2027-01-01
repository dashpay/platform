# Property Schemas

Each entry of a document type's `properties` is a property schema: JSON Schema (draft 2020-12), limited to the keywords in this chapter, plus three Platform keywords that say how a value is stored (`position`, `byteArray` and `contentMediaType`). The schema is checked when the contract is registered, and every created or replaced document is validated against it. Platform keywords with more to them, such as [`maxBytes`](max-bytes.md), [`refersTo`](refers-to.md), [`distinctFrom`](distinct-from.md), [`encryptedFor`](encrypted-for.md), [`generatedFrom`](generated-from.md), [`requiredSince`](required-since.md) and a typed array's [`items`](typed-arrays.md), have chapters of their own.

| Keyword | Applies to | On update |
|---|---|---|
| [`type`](#type) | every property | Fixed |
| [`position`](#position) | every property | Fixed |
| [`minLength`, `maxLength`, `pattern`, `format`](#strings) | strings | Loosened or removed only |
| [`minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `multipleOf`](#numbers) | integers and numbers | Loosened or removed only, keeping an integer's width; `multipleOf` fixed |
| [`enum`, `const`](#enum-and-const) | any | `enum` may gain values; `const` may be removed |
| [`byteArray`, `contentMediaType`](#byte-arrays-and-identifiers) | byte arrays | Fixed |
| [`"identifier"`, `"bytes"` and `size`](#shorthands-identifier-and-bytes) | identifiers and fixed-size byte arrays | Switching to or from the long form is no change; otherwise as the long form |
| [`minItems`, `maxItems`, `uniqueItems`, `contains`](#arrays) | arrays | Loosened or removed only; `contains` fixed |
| [`properties`, `required`, `additionalProperties`, `minProperties`, `maxProperties`, `dependentRequired`](#objects) | objects | Members may be added; the rest fixed, except `dependentRequired` may lose entries |
| [`$ref`](#ref) | any | Fixed |
| [`$id`, `$comment`, `description`, `examples`](#annotations) | any | Free (`$id` may only be added) |

Each section gives the error a contract update gets for breaking its rules. Most are refused with `IncompatibleDocumentTypeSchemaError` (10246), from the comparison of the old and new schemas; a change to how a value is stored is refused with `DocumentTypeUpdateError` (40212).

## How property schemas are checked

When a contract is registered or updated:

- From protocol version 14, a property written with a [shorthand](#shorthands-identifier-and-bytes) is read as the long form it stands for. Every check below sees the long form; before protocol version 16 the contract is stored as it was sent, from 16 a transition carries the long form.
- The schema is checked against the document meta-schema. A keyword the meta-schema does not allow where it is written, or a value of the wrong shape, is refused with `JsonSchemaError` (10101).
- The parser reads each property's type and bounds, and refuses what the meta-schema cannot express (`InvalidContractStructure`, 10231).
- The schema is compiled for validating documents. A `pattern` that is not a valid regular expression, or a `format` the validator does not know, is refused here (`JsonSchemaError`, 10101).

When a document is created or replaced:

1. Every string and byte array value is at most 5120 bytes, whatever the schema allows (`DocumentFieldMaxSizeExceededError`, 10417). From protocol version 16 a type an elected moderation team can clear takes 64,000 bytes instead (see [Contract Moderation](../data-model/contract-moderation.md#larger-values-on-elected-moderation)). From protocol version 14 a value nested more than 256 levels deep is refused as well (`ValueError`, 10103).
2. The document's properties are validated against the schema. Each failure is reported as a `JsonSchemaError` (10101) naming the keyword and the property.
3. Platform's own checks, which JSON Schema cannot express, come next: [`maxBytes`](max-bytes.md) and [`propertyConstraints`](property-constraints.md) among them.

A transfer, a price update and a purchase carry no property values, so they are not validated against the schema again.

The schema also decides how each value is stored, since a stored document holds no property names or type tags:

| Property | Stored as |
|---|---|
| an integer type (`u8` to `i64`) | 1, 2, 4 or 8 bytes, as the type it names (see [Integer types](#integer-types)) |
| `number` | 8 bytes, a 64-bit floating point number |
| `boolean` | 1 byte |
| `string` | a length prefix, then the UTF-8 bytes |
| byte array with `minItems` equal to `maxItems` | the bytes, with no prefix |
| any other byte array | a length prefix, then the bytes |
| identifier | 32 bytes |
| `object` | a length prefix, then its members |
| typed array | an element count, then the elements (see [Typed Arrays](typed-arrays.md)) |

An optional property adds one byte in front that says whether it is present. See [Document Serialization](../serialization/document-serialization.md#value-encoding-by-type) for the exact encoding.

## `type`

| | |
|---|---|
| **Where** | Every property; also the elements of a typed array |
| **Value** | One of `"string"`, `"number"`, `"boolean"`, `"object"`, `"array"`, or an [integer type](#integer-types): `"u8"`, `"u16"`, `"u32"`, `"u64"`, `"i8"`, `"i16"`, `"i32"`, `"i64"` (from protocol version 16; before it, `"integer"`); from protocol version 14 also the [shorthands](#shorthands-identifier-and-bytes) `"identifier"` and `"bytes"` |
| **Since** | protocol version 1 |
| **On update** | Fixed (`IncompatibleDocumentTypeSchemaError`, 10246), except that a shorthand and its long form are the same type |
| **Errors** | `JsonSchemaError` (10101): a document value of another type |

`type` is a single name. A list of types, and `"null"`, are refused at registration: every stored value needs one known encoding.

### Integer types

From protocol version 16 a property that holds a whole number names the type it is stored as:

| `type` | Stored as | Values |
|---|---|---|
| `u8` | 1 byte, unsigned | 0 to 255 |
| `u16` | 2 bytes, unsigned | 0 to 65535 |
| `u32` | 4 bytes, unsigned | 0 to 4294967295 |
| `u64` | 8 bytes, unsigned | 0 to 18446744073709551615 |
| `i8` | 1 byte, signed | -128 to 127 |
| `i16` | 2 bytes, signed | -32768 to 32767 |
| `i32` | 4 bytes, signed | -2147483648 to 2147483647 |
| `i64` | 8 bytes, signed | -9223372036854775808 to 9223372036854775807 |

```json
"rating": { "type": "u8", "minimum": 1, "maximum": 5, "position": 2 }
```

- The type is the one named. Nothing is read off `minimum`, `maximum` or `enum`, and the contract's `sizedIntegerTypes` does not change it.
- `minimum`, `maximum`, `const` and each member of an `enum` must be whole numbers inside the type, or the contract is refused at registration.
- A document may send the value as any integer that fits the type. A value outside its range, and a number written with a fraction (`5.0`), is refused as a value of the wrong `type` (`JsonSchemaError`, 10101).
- The elements of a typed array name their type the same way.
- Inside a [`contains`](#arrays) schema, which stores nothing, `"integer"` is still written, and means any whole number.

**Before protocol version 16** a property declared `"type": "integer"`, and the type was read off its bounds, when the contract's config had `sizedIntegerTypes` on (the default from protocol version 9; see [Contract-Level Keys and config](contract-config.md)):

| `minimum` | `maximum` | Stored as |
|---|---|---|
| 0 or more | up to 255 | `u8` |
| 0 or more | up to 65535 | `u16` |
| 0 or more | up to 4294967295 | `u32` |
| 0 or more | higher | `u64` |
| below 0 | both bounds within -128 to 127 | `i8` |
| below 0 | both bounds within -32768 to 32767 | `i16` |
| below 0 | both bounds within -2147483648 to 2147483647 | `i32` |
| below 0 | otherwise | `i64` |

With only a `minimum`, the integer was a `u64` when the minimum was 0 or more, and an `i64` otherwise. With only a `maximum`, it took the unsigned type the maximum gives. With neither, an `enum` of integers picked the type from its smallest and largest members; without one, the integer was an `i64`. `exclusiveMinimum` and `exclusiveMaximum` did not affect the type. With `sizedIntegerTypes` off, every integer was an `i64`.

A contract written that way is not edited by hand:

- The contracts already registered are rewritten by the first block of protocol version 16: each integer property names the type it was stored as, and is stored as that type still.
- A contract source is rewritten with `DataContract::naming_integer_types` (Rust), or `DocumentType::schema_naming_integer_types` for one document schema. Registering a contract whose schema still says `"type": "integer"` for a stored value is refused, and the refusal says the type the bounds gave.
- An update of a registered contract names the type each existing integer property has. Naming another one is a change of `type`, which is refused.

An `array` is one of two things:

- a **byte array**, with `byteArray: true`: a string of bytes, such as a hash or an [identifier](#byte-arrays-and-identifiers);
- from protocol version 14, a **typed array**, with an `items` schema: a list of values of one scalar type. See [Typed Arrays](typed-arrays.md).

An array that is neither is refused.

## `position`

| | |
|---|---|
| **Where** | Every property, at every level. Not on the elements of a typed array. |
| **Value** | An integer, 0 or more |
| **Since** | protocol version 1 |
| **On update** | Fixed (10246) |
| **Errors** | `MissingPositionsInDocumentTypePropertiesError` (10411) at registration; for an object's members, `InvalidContractStructure` (10231) from protocol version 15 |

A document is stored with its values one after another and no property names. `position` is the property's place in that sequence.

- The top-level properties of a document type must use the positions 0, 1, 2 and so on, with no gap and no number used twice (10411). A top-level property without a `position` is refused.
- The members of an object need a `position` too, but inside an object the stored order is the order its `properties` map lists them in, at every protocol version. From protocol version 15:
  - A new contract's objects must list their members at consecutive integer positions in map order: no gap, no number used twice, and no value such as `1.0` (`InvalidContractStructure`, 10231). The same holds for an object, a document type or a `$defs` definition that an update adds. Number them from 0; an object whose positions start higher, as DPNS's `records` (`identity` at 1), is accepted. In those objects the two orders agree, so their members are stored as a document type's own properties are.
  - A `$ref` such a contract or update gains in a storage schema (a property, an object's member or a `$defs` definition) points into the contract's `$defs` (`#/$defs/...`), at a schema whose objects, and those its own `$ref`s reach, are listed the same way (10231). A `$ref` only the document validator reads, such as one inside an array's `contains`, does not decide how a document is stored and is not held to this rule.
  - A schema a contract gains reached through `$ref`s deeper than the parse admits, or a `$ref` it gains that reaches the schema it is written in, that the document type parser can not follow or follows to no property schema (a map with a `type`), or that is not text, is refused (10231): the parse refuses each in a document type, and in a contract with only tokens, whose `$defs` no parse reads, no document type could ever read what such a `$ref` reaches. A contract with only tokens may have stored a cycle or a chain of any length before protocol version 15: an update that keeps it is accepted, and the members it gives the schemas on the cycle or chain are still judged, each schema from its own depth, whatever path reaches it. A schema it stored deeper than the parse admits stays only as it was. A `$ref` a contract keeps that pointed at nothing as stored, and reaches a schema once an update writes one there, reaches a schema the contract gains, held to the same rules.
  - A contract registered earlier may list an object's members out of position order, or with gaps, repeated or non-integer positions. It is stored, and read, in its map order, and stays updatable.

  Before protocol version 15 nested positions were not checked beyond being there.
- A property that takes its schema from a [`$ref`](#ref) writes its `position` next to the `$ref`. A position inside the definition is not read for it.
- A property added by a contract update takes the next free position. An existing position can never change, or stored documents would be read in the wrong order. A member added to an object is listed after the object's existing members in its `properties` map, since that is the order they are stored in. From protocol version 15 it also takes the object's next free position (one above the highest integer position its members have), the existing members keep their order, and the members one update adds follow one another. The same holds for an object a property keeps taking from a `$ref`, as the update rewrites its definition. When a stored position reads as no integer (a value past every integer, which registration before protocol version 15 accepted), the object has no next free position: the members an update adds still come after its existing ones and follow one another, from any position. An update that breaks this is refused by the first check that finds it. The walk of each document type runs first: it refuses an object it reaches inline or through a `$ref` it keeps with `DocumentTypeUpdateError` (40212), and an object a `$ref` it gains points at whose members are not at consecutive positions with `InvalidContractStructure` (10231). The walk of each `$defs` definition against the one stored runs after, and refuses with `DataContractUpdateActionNotAllowedError` (40004). So a definition a `$ref` reaches can still be refused with 40004, when the type's walk accepts what it reads there.

## Strings

| | |
|---|---|
| **Keywords** | `minLength`, `maxLength`, `pattern`, `format` |
| **Where** | Properties of type `string`, and the string elements of a typed array |
| **Value** | `minLength`, `maxLength`: an integer, 0 or more, counting characters. `pattern`: a regular expression. `format`: the name of a JSON Schema format, such as `"uri"` |
| **Since** | protocol version 1 |
| **On update** | `maxLength` may be raised or removed, and `minLength` lowered or removed. `pattern` and `format` may be removed. None of them may be added, and no other change is allowed (10246). |
| **Errors** | `JsonSchemaError` (10101) |

```json
"username": {
  "type": "string",
  "minLength": 3,
  "maxLength": 63,
  "pattern": "^[a-zA-Z0-9_]+$",
  "position": 0
}
```

A `username` is 3 to 63 letters, digits or underscores.

- `minLength` and `maxLength` count characters, and a character takes 1 to 4 bytes in UTF-8. To cap the stored size, add [`maxBytes`](max-bytes.md). Whatever `maxLength` says, no single string may exceed 5120 bytes (10417), or 64,000 from protocol version 16 on a type an elected moderation team can clear (see [Contract Moderation](../data-model/contract-moderation.md#larger-values-on-elected-moderation)).
- `pattern` is written in the syntax of Rust's `regex` crate, which has no lookaround and no backreferences. A pattern that does not compile is refused at registration (10101).
- From protocol version 15 a contract holds at most 32 patterns across its document schemas and `$defs`, a contested index's `regexPattern`s counted with them and one in `$defs` counted once for each document type (`InvalidContractStructure`, 10231). Before any is compiled:
  - each pattern is at most 256 bytes long as written;
  - the patterns take at most 4096 bytes together, one in `$defs` counted once for each document type;
  - a pattern that matches case-insensitively (`(?i)`) may fold at most 4096 code points, as its syntax shows. A class naming a Unicode property, and a negated or Perl class inside a bracketed class, count as every code point; a range counts the code points it spans, once more for each bracketed class around it. `(?i)^[a-z0-9-]{3,63}$` is well within it, `(?i)\p{L}` is not.

  Then each must compile to at most 128 KiB. Compiling a pattern takes memory in proportion to its compiled size, and time in proportion to its compiled size, its length and, under case-insensitive matching, the code points its classes span: a bounded repetition of a Unicode class such as `\pL{20}` compiles to far more than `\pL+` beside a `maxLength`. A long repetition of a small class goes over the limit too: `^[a-z]{0,1000}$` is accepted and `^[a-z]{0,2000}$` is refused.
- Before protocol version 15 a node's mempool accepts less than a block does. It holds a contract to these limits, and refuses a schema declaring `format: regex`, a `patternProperties`, and, in a contract holding a pattern, a `$ref` that is not `#/$defs/` followed by a definition's name or an `$id` that is not a plain name. A contract a block accepts may so be refused when it is submitted. From protocol version 15 the mempool holds patterns to what a block does.
- `format` is checked on every document. The validator knows `date-time`, `date`, `time`, `email`, `idn-email`, `hostname`, `ipv4`, `ipv6`, `uri` and `regex`. Any other format, `uuid` and `uri-reference` included, is refused at registration (10101).
- A string with `pattern` or `format` must declare a `maxLength` of at most 50000, so that matching stays cheap.
- From protocol version 16 a document pays for matching its texts against `pattern`, by the bytes of each text and the size of the pattern, and a transition whose documents would be charged more than 50,000,000 credits for it is refused (`DocumentPatternMatchFeeLimitExceededError`, 10436). A part under a counted repetition counts once for each time it may occur, so `^[a-z]{0,1000}$` is charged about 120 times what `^[a-z]*$` with `"maxLength": 1000` is. See [Matching a document's texts against patterns](../fees/overview.md#matching-a-documents-texts-against-patterns).
- A string used in an index needs a `maxLength` of at most 63 (`InvalidIndexedPropertyConstraintError`, 10205). See [Indexes](indexes.md).

## Numbers

| | |
|---|---|
| **Keywords** | `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `multipleOf` |
| **Where** | Properties of an integer type or of type `number`, and such elements of a typed array |
| **Value** | A number. On an integer property, and an integer element of a typed array, `minimum` and `maximum` are whole numbers inside its type. |
| **Since** | protocol version 1 |
| **On update** | `maximum` and `exclusiveMaximum` may be raised or removed, and `minimum` and `exclusiveMinimum` lowered or removed, within the property's integer type. None may be added, and `multipleOf` is fixed (10246). |
| **Errors** | `JsonSchemaError` (10101) |

```json
"rating": { "type": "u8", "minimum": 1, "maximum": 5, "position": 2 }
```

A `rating` is a whole number from 1 to 5, stored in the one byte of its type.

A `number` is always stored in 8 bytes. An integer is stored as the type it names (see [Integer types](#integer-types)); its bounds narrow the values a document may send and never change how they are stored.

Stored documents and index entries hold each integer as its type, so a contract update may not change the type. A bound may move within the type: raising `maximum` or adding an `enum` value past it is refused at registration, as in a new contract.

In an index, an integer property is keyed so that the keys sort as the numbers do: an unsigned integer by its big-endian bytes, and a signed one by its big-endian bytes with the sign bit flipped, which puts the negative values first. Before protocol version 14 an unsigned integer was keyed with its top bit flipped as well, so the values from the middle of its range up (128 and above, for one byte) sorted below the others in range queries, ordering, counts and sums. The first block of protocol version 14 moves the keys stored that way to their new keys. Three kinds of keys keep the earlier encoding: the values of a contested index in the paths of its vote poll, which the masternodes' votes point at, so the contested values of an unsigned property are listed in that order; the system timestamps and heights, whose values never reach the flipped bit; and the values of an unsigned property that ends a `rangeSummable` index, in every index of the document type. That index keeps a sum in every node of the tree holding those values, and values of both signs whose sums fit in the earlier order can leave the signed 64-bit range in every balanced tree of the new order (an update before protocol version 14 can make a summed property unsigned while it holds negative values, so its type does not rule them out), so the property is keyed the earlier way at every protocol version, and its order stays as it was.

## `enum` and `const`

| | |
|---|---|
| **Where** | Any property. `enum` also on the string, integer, number and boolean elements of a typed array; `const` never on elements. |
| **Value** | `enum`: an array of one or more values, none repeated. `const`: one value. |
| **Since** | protocol version 1 |
| **On update** | `enum` may gain values but not lose one; the keyword may be removed, not added. `const` may be removed, not added or changed (10246). An `enum` value that changes an integer's width is refused (`DocumentTypeUpdateError`, 40212). |
| **Errors** | `JsonSchemaError` (10101) |

```json
"status": { "type": "string", "enum": ["open", "closed", "archived"], "position": 3 }
```

`enum` lists the values a property may take and `const` the one value it must take. Both only narrow what documents may hold, so an update may widen them (more `enum` values, or no keyword at all) but never narrow them, which could leave stored documents invalid. On an integer without bounds, `enum` also sets the stored width (see [Numbers](#numbers)).

## Byte arrays and identifiers

| | |
|---|---|
| **Keywords** | `byteArray`, `contentMediaType` |
| **Where** | Properties of type `array`, and the array elements of a typed array |
| **Value** | `byteArray`: `true`, the only value. `contentMediaType`: `"application/x.dash.dpp.identifier"` makes the byte array an identifier. |
| **Since** | protocol version 1 |
| **On update** | Fixed (10246). The length bounds follow the rules of [Arrays](#arrays), but a byte array may not switch between a fixed and a variable length, or change its fixed length (`DocumentTypeUpdateError`, 40212). |
| **Errors** | `JsonSchemaError` (10101) |

```json
"authorId": {
  "type": "array",
  "byteArray": true,
  "minItems": 32,
  "maxItems": 32,
  "contentMediaType": "application/x.dash.dpp.identifier",
  "position": 1
}
```

`authorId` is an identifier: the 32-byte id of an identity, a document, a contract or a token.

- `byteArray: true` makes an array a string of bytes. Its `minItems` and `maxItems` count bytes. When the two are equal the bytes are stored as they are; otherwise they carry a length prefix.
- `contentMediaType: "application/x.dash.dpp.identifier"` makes a byte array an identifier. It must come with `byteArray: true`, `minItems: 32` and `maxItems: 32`, and it may not carry `uniqueItems`. An identifier is shown in base58, and it is the kind of property [`distinctFrom`](distinct-from.md) and most [`refersTo`](refers-to.md) targets are declared on.
- A byte array used in an index needs a `maxItems` of at most 255 (`InvalidIndexedPropertyConstraintError`, 10205).
- On a typed array, `contentMediaType` belongs on the `items`, not on the array.
- From protocol version 14, an identifier and a byte array of fixed length can each be written in one keyword; see [Shorthands](#shorthands-identifier-and-bytes).

## Shorthands: `identifier` and `bytes`

| | |
|---|---|
| **Keywords** | `"type": "identifier"`; `"type": "bytes"` with `size` |
| **Where** | Every property, at every level, the elements of a typed array, and the definitions in `schemaDefs` |
| **Value** | `size`: an integer from 1 to 5120 |
| **Since** | protocol version 14 |
| **On update** | Rewriting a property or a definition from the shorthand to its long form, or back, is no change. Any other change follows the rules of the long form. |
| **Errors** | `InvalidContractStructure` (10231) at registration; `JsonSchemaError` (10101) before protocol version 14 |

Each shorthand stands for a byte array written in full:

| Shorthand | Stands for |
|---|---|
| `"type": "identifier"` | `"type": "array", "byteArray": true, "minItems": 32, "maxItems": 32, "contentMediaType": "application/x.dash.dpp.identifier"` |
| `"type": "bytes", "size": n` | `"type": "array", "byteArray": true, "minItems": n, "maxItems": n` |

Written in full, a payment's recipient and the hash of the transaction that paid it are:

```json
"recipientId": {
  "type": "array",
  "byteArray": true,
  "minItems": 32,
  "maxItems": 32,
  "contentMediaType": "application/x.dash.dpp.identifier",
  "position": 1
},
"txHash": {
  "type": "array",
  "byteArray": true,
  "minItems": 32,
  "maxItems": 32,
  "position": 2
}
```

With the shorthands they are:

```json
"recipientId": { "type": "identifier", "position": 1 },
"txHash": { "type": "bytes", "size": 32, "position": 2 }
```

The two spellings are the same property: a value is validated, indexed and stored exactly as under the long form, in the same bytes.

- Before protocol version 16 the contract is stored, and read back, exactly as it was sent. From 16 a contract transition carries typed definitions, which have no shorthand: the SDK writes each one as its long form, and a fetched contract shows that. The platform reads a shorthand as its long form wherever it reads a schema: the meta-schema check, the parser, the schema documents are validated against, and the comparison a contract update is judged by.
- A shorthand takes every keyword its long form takes: `position`, a [`refersTo`](refers-to.md) or [`distinctFrom`](distinct-from.md) on an identifier, an [`encryptedFor`](encrypted-for.md) on bytes, and the rest. It may be a member of an object, the `items` of a [typed array](typed-arrays.md), or a definition a [`$ref`](#ref) names.
- A shorthand does not repeat what it says. `byteArray`, `minItems`, `maxItems` or `contentMediaType` beside it is refused (10231), and so is `size` on an identifier, which is always 32 bytes. `bytes` needs a `size` (10231); a byte array of variable length is written in full.
- `size` is at least 1 and at most 5120 (`max_field_value_size`), so that the property can be filled on any document type (10231; from protocol version 16 the SDK makes this check). This is the shorthand's limit, not the most a value may hold: a type an elected moderation team can clear takes values of up to 64,000 bytes from protocol version 16, and declares a larger fixed size in the long form, with `byteArray: true` and equal `minItems` and `maxItems`. A byte array used in an index needs a `size` of at most 255 (`InvalidIndexedPropertyConstraintError`, 10205).
- An error about a property written with a shorthand names the long form, since that is what was checked: `minItems` and `maxItems` stand for `size`, and `"type": "array"`, `byteArray` and `contentMediaType` for `identifier`. An update changing a `size` from 32 to 20, for example, is refused for changing the property's `minItems` and `maxItems` (`DocumentTypeUpdateError`, 40212), and one turning an `identifier` into `bytes` at `/properties/<name>/contentMediaType` (10246).
- The fee for validating the schema at registration is charged on the long form, as for a contract written in full. The contract's storage is charged on the bytes sent.
- Before protocol version 14 neither `identifier` nor `bytes` is a type the meta-schema knows, and a contract writing one is refused (10101).

## Arrays

| | |
|---|---|
| **Keywords** | `minItems`, `maxItems`, `uniqueItems`, `contains` |
| **Where** | Properties of type `array`. `minItems` and `maxItems` also on byte array elements of a typed array. |
| **Value** | `minItems`, `maxItems`: an integer, 0 or more. `uniqueItems`: a boolean. `contains`: a schema. |
| **Since** | protocol version 1 |
| **On update** | `maxItems` may be raised or removed and `minItems` lowered or removed (10246), within the byte array rule above (40212); a typed array keeps its `maxItems`. `uniqueItems` may be removed or set to `false`, not added (10246). `contains` is fixed (10246). |
| **Errors** | `JsonSchemaError` (10101) |

- `minItems` and `maxItems` count bytes on a byte array and elements on a typed array. A typed array must declare `maxItems`, at most 1024.
- `uniqueItems: true` on a typed array refuses a document that repeats an element. On a plain byte array it refuses a repeated byte. It is refused on an identifier, and on the elements of a typed array.
- `contains` is the JSON Schema keyword: at least one element must match the schema it holds.

## Objects

| | |
|---|---|
| **Keywords** | `properties`, `required`, `additionalProperties`, `minProperties`, `maxProperties`, `dependentRequired` |
| **Where** | Properties of type `object` |
| **Value** | The same as at the top of a document type: see [Document Shape](document-shape.md) |
| **Since** | protocol version 1 |
| **On update** | Members may be added, never removed (10246). They are added after the existing ones in the `properties` map, and from protocol version 15 at the object's next free positions: an update that reorders the members, or adds one before them in the map or at another position, is refused (by the first check that finds it: 40212 from the walk of a document type, 10231 when a `$ref` it gains points at members not at consecutive positions, 40004 from the walk of the `$defs`). `required` follows the rules of the type's own `required` from protocol version 15 (10276), and may not name more members than `maxProperties` allows; before, it is fixed (10246). The lists of an object a contract gains are held to what a document can meet (see [Document Shape](document-shape.md#required)). `additionalProperties` is fixed; `dependentRequired` may lose entries, not gain them (10246). `minProperties` and `maxProperties` are fixed (10246). |
| **Errors** | `JsonSchemaError` (10101) |

```json
"records": {
  "type": "object",
  "properties": {
    "identity": { "type": "identifier", "position": 0 }
  },
  "minProperties": 1,
  "additionalProperties": false,
  "position": 5
}
```

An object groups members under one property, as DPNS groups a name's records.

- An object declares `properties`, 1 to 100 members each with a `position`, and `additionalProperties: false`, unless it takes its schema from a [`$ref`](#ref).
- Its `required` names the members every value of the object must hold. A member the object's `required` names is stored without a presence byte (unless it carries `requiredSince`), so on update, as for the type's own properties, a member keeps its requiredness and nothing leaves the list. From protocol version 15 a member added by an update may join the list with [`requiredSince`](required-since.md#members-of-an-object); before, the list is fixed and an added member is optional.
- The members are stored in the order of the object's `properties` map, at every protocol version. From protocol version 15 a new object must list them at consecutive positions (see [`position`](#position)), so the two orders agree. An update adds members after the existing ones; from protocol version 15 one that reorders them or puts a member before them is refused (40212). Tools that rewrite a schema's maps in another key order (sorting them, or putting integer-like keys first) produce such an update.
- Under an [immutable](mutability.md) property, in a type whose moderators change fields (`moderatorAbilities.changeFields`), or inside an object declaring a whole-object `const` or `enum`, a member is added only as optional (10276). A document stored before would have to add a required one: on replace, which changes the immutable property or may break the constraint, and on a moderator's change, which checks the whole document again but can not add the member. From protocol version 16, on a type with `permissions` whose rules grant `replace`, a required member also needs those rules to cover the object ([Updating a type with permissions](permissions.md#updating-a-type-with-permissions)).
- An object is stored with its members inline. An object cannot be indexed, but a member can: an index names it by its dotted path, such as `records.identity`.

## `$ref`

| | |
|---|---|
| **Where** | Any property, except the elements of a typed array |
| **Value** | `"#/$defs/<name>"`: a definition in the contract's `schemaDefs` |
| **Since** | protocol version 1 |
| **On update** | Fixed (10246) |
| **Errors** | `InvalidJsonSchemaRefError` (10207) at registration |

`$ref` lets several document types share one schema, written once in the contract's `schemaDefs`:

```json
"schemaDefs": {
  "address": {
    "type": "object",
    "properties": {
      "street": { "type": "string", "maxLength": 100, "position": 0 },
      "city": { "type": "string", "maxLength": 50, "position": 1 }
    },
    "required": ["street", "city"],
    "additionalProperties": false
  }
}
```

A property of any document type of the contract then reads `"shippingAddress": { "$ref": "#/$defs/address", "position": 2 }`.

- Only local references, starting with `#`, are allowed. The platform places `schemaDefs` under `$defs` in every document type (see [`$schema` and `$defs`](document-shape.md#schema-and-defs)).
- A reference that does not resolve, or that leads back to itself, is refused (10207).
- The property keeps its own `position`; the definition supplies everything else.
- A definition may be written with a [shorthand](#shorthands-identifier-and-bytes): `"schemaDefs": { "owner": { "type": "identifier" } }`.
- The `$ref` itself cannot change on update. The definition it points at can, under the rules of the keywords it holds (`IncompatibleDataContractSchemaError`, 10213). An object definition's members follow the rules of [Objects](#objects) in every type that references it: members only after the existing ones.
- Requiredness through a `$ref` comes from the `required` written beside it. On update that list can not change (10276), nor can the `required` lists in `properties` written beside a `$ref` (10246). A definition's own `required` lists, at any depth of the definition, are not read for storage (a member only they list is stored as optional) and are fixed. So through a `$ref`, members can only be added as optional.

## Annotations

| | |
|---|---|
| **Keywords** | `$id`, `$comment`, `description`, `examples` |
| **Where** | Any property. `$comment` and `description` also on the elements of a typed array. |
| **Value** | `$id`: a string starting with `#`. `$comment`, `description`: a string. `examples`: an array of values. |
| **Since** | protocol version 1 |
| **On update** | `$comment`, `description` and `examples`: free. `$id`: may be added, not removed or changed (10246). |
| **Errors** | none |

Notes for people and tools reading the contract. They do not change what a document may hold.

## See also

- [Document Shape](document-shape.md), for the keywords at the top of a document type
- [Typed Arrays](typed-arrays.md), for arrays of values
- [maxBytes](max-bytes.md), for capping a string's size in bytes
- [Document Serialization](../serialization/document-serialization.md), for the stored form of every type
- [Indexes](indexes.md), for the limits on indexed properties
- [Error Codes](../error-handling/error-codes.md)
