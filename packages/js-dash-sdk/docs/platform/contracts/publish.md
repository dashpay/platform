**Usage**: `client.platform.contracts.publish(contract, identity)`
**Description**: This method will sign and broadcast any valid contract.

Parameters:

| parameters                | type      | required       | Description                                                                     |
|---------------------------|-----------|----------------|---------------------------------------------------------------------------------|
| **contract**              | Contract  | yes            | A valid [created contract](../contracts/create.md)                     |
| **identity**              | Identity  | yes            | A valid [registered `application` identity](../identities/register.md) |

**Example**:
```js
const identityId = '';// Your identity identifier.
const identity = await client.platform.identities.get(identityId);
// See the contract.create documentation for more on how to create a dataContract
const contract = await client.platform.contracts.create(contractDefinitions, identity);
await client.platform.contracts.publish(contract, identity);
```

**Protocol version**: without a `driveProtocolVersion` option the client builds the create
transition for the protocol version the network reports it runs. A transition carries the contract
in the format of that version, and is refused before anything is signed when that format cannot
hold the whole contract: the contract signed must be the one you wrote. A network before protocol
version 9 cannot hold tokens, groups, keywords, a description or `sizedIntegerTypes`, and a
contract created with `contracts.create` takes `sizedIntegerTypes` from the client's latest
protocol version. To publish to such a network, create the client with a trusted
`driveProtocolVersion` (`new Dash.Client({ network, driveProtocolVersion: 8 })`) before you
create the contract, so the contract is created for that version too. Otherwise `publish`
rejects with an error such as:

```
Not supported Error: a contract transition built at protocol version 8 carries contract config version 0, which has no `sizedIntegerTypes`: the contract signed would read every integer property as a 64-bit integer
```

Returns : DataContractCreateTransition.
