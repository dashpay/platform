const crypto = require('crypto');
const { DashPlatformProtocol } = require('@dashevo/wasm-dpp');
const generateRandomIdentifier = require('@dashevo/wasm-dpp/lib/test/utils/generateRandomIdentifierAsync');
const { expect } = require('chai');
const schema = require('../../schema/v1/key-exchange-contract-documents.json');

describe('Key Exchange Contract', () => {
  it('should register the private schema', async () => {
    const dpp = new DashPlatformProtocol(
      { generate: () => crypto.randomBytes(32) },
    );
    const owner = await generateRandomIdentifier();
    expect(() => dpp.dataContract.create(owner, BigInt(1), schema)).not.to.throw();
  });

  it('should have only the private exchange type and no public indexes', () => {
    expect(Object.keys(schema)).to.deep.equal(['keyExchange']);
    expect(schema.keyExchange.private).to.deep.equal({ entrySize: 5120, buckets: 256 });
    expect(schema.keyExchange).not.to.have.property('indices');
    expect(schema.keyExchange.requiresIdentityDecryptionBoundedKey).to.equal(2);
    expect(schema.keyExchange.documentsMutable).to.equal(false);
    expect(schema.keyExchange.canBeDeleted).to.equal(false);
  });

  it('should describe only the exchange identifier inside the encrypted payload', () => {
    const { properties, required, additionalProperties } = schema.keyExchange;
    expect(Object.keys(properties)).to.deep.equal(['exchangeId']);
    expect(required).to.deep.equal(['exchangeId']);
    expect(additionalProperties).to.equal(false);
    expect(properties.exchangeId).to.include({
      position: 0,
      type: 'array',
      byteArray: true,
      minItems: 32,
      maxItems: 32,
    });
  });
});
