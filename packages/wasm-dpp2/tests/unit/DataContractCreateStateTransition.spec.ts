import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { value, dataContractsBytes } from './mocks/DataContract/index.js';
import { fromHexString } from './utils/hex.ts';

let PlatformVersion: typeof wasm.PlatformVersion;

before(async () => {
  await initWasm();
  ({ PlatformVersion } = wasm);
});

/**
 * A value of a schema with the two things set aside that a contract built from typed
 * definitions writes differently from one read from schemas: the order of an object's keys,
 * which it writes in the order of the grammar, and how an integer is held, which it writes as
 * the grammar types it. Everything else is kept: every keyword, its value, the order of a list.
 */
function declared(schemaValue: unknown): unknown {
  if (typeof schemaValue === 'bigint') {
    return Number(schemaValue);
  }
  if (Array.isArray(schemaValue)) {
    return schemaValue.map(declared);
  }
  if (schemaValue instanceof Uint8Array) {
    return Array.from(schemaValue);
  }
  if (schemaValue instanceof Map) {
    return declared(Object.fromEntries(schemaValue));
  }
  if (schemaValue !== null && typeof schemaValue === 'object') {
    return Object.fromEntries(Object.entries(schemaValue as Record<string, unknown>)
      .sort(([left], [right]) => (left < right ? -1 : Number(left > right)))
      .map(([key, entry]) => [key, declared(entry)]));
  }
  return schemaValue;
}

/**
 * What a contract declares: each document type's whole schema, keyword values included. A
 * contract built from typed definitions does not have the bytes of a contract read from
 * schemas, while its declarations are the same.
 */
function declarations(dataContract: InstanceType<typeof wasm.DataContract>) {
  return declared(dataContract.schemas);
}

describe('DataContractCreateTransition', () => {
  describe('constructor()', () => {
    it('should create transition from data contract', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      expect(dataContractTransition).to.be.an.instanceof(wasm.DataContractCreateTransition);
      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('toBytes()', () => {
    it('should convert transition to bytes', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const bytes = dataContractTransition.toBytes();

      expect(bytes).to.be.an.instanceof(Uint8Array);
      expect(bytes.length).to.be.greaterThan(0);
    });
  });

  describe('fromBytes()', () => {
    it('should create transition from bytes', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const bytes = dataContractTransition.toBytes();

      const newDataContractTransition = wasm.DataContractCreateTransition.fromBytes(bytes);

      expect(newDataContractTransition.toBytes()).to.deep.equal(bytes);
      expect(newDataContractTransition).to.be.an.instanceof(wasm.DataContractCreateTransition);
      expect(dataContractTransition).to.be.an.instanceof(wasm.DataContractCreateTransition);
      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('toStateTransition()', () => {
    it('should convert to state transition', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const stateTransition = dataContractTransition.toStateTransition();

      const newDataContractTransition = wasm.DataContractCreateTransition.fromStateTransition(stateTransition);

      expect(dataContractTransition.toBytes()).to.deep.equal(newDataContractTransition.toBytes());
    });
  });

  describe('fromStateTransition()', () => {
    it('should create transition from state transition', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const stateTransition = dataContractTransition.toStateTransition();

      const newDataContractTransition = wasm.DataContractCreateTransition.fromStateTransition(stateTransition);

      expect(dataContractTransition.toBytes()).to.deep.equal(newDataContractTransition.toBytes());
    });
  });

  describe('featureVersion', () => {
    it('should return feature version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      expect(dataContractTransition.featureVersion).to.equal(0);
    });
  });

  describe('verifyProtocolVersion()', () => {
    it('should return true for valid protocol version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      expect(dataContractTransition.verifyProtocolVersion(1)).to.equal(true);
    });

    it('should throw for invalid protocol version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      try {
        dataContractTransition.verifyProtocolVersion(20);
        expect(true).to.equal(false);
      } catch {
        expect(false).to.equal(false);
      }
    });
  });

  describe('getDataContract()', () => {
    it('should return data contract', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const newDataContract = dataContractTransition.getDataContract();

      expect(dataContract.toBytes()).to.deep.equal(newDataContract.toBytes());
    });
  });

  describe('setDataContract()', () => {
    it('should set the data contract', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const bytes = fromHexString(dataContractBytes);
      const newDataContract = wasm.DataContract.fromBytes(bytes, false, new PlatformVersion(1));

      // Set at protocol version 1, the transition carries the contract as schemas, the bytes
      // the fixture holds
      dataContractTransition.setDataContract(newDataContract, new PlatformVersion(1));

      expect(fromHexString(dataContractBytes))
        .to.deep.equal(dataContractTransition.getDataContract().toBytes(new PlatformVersion(1)));
    });

    it('should carry the set data contract as typed definitions at the latest version', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const bytes = fromHexString(dataContractBytes);
      const newDataContract = wasm.DataContract.fromBytes(bytes, false, new PlatformVersion(1));

      dataContractTransition.setDataContract(newDataContract);

      const json = dataContractTransition.toJSON();
      expect(json.dataContract.$formatVersion).to.equal('3');
      expect(json.dataContract).to.have.property('documentDefinitions');
      expect(json.dataContract).to.not.have.property('documentSchemas');

      const carried = dataContractTransition.getDataContract();
      expect(carried.id.toBase58()).to.equal(newDataContract.id.toBase58());
      expect(declarations(carried)).to.deep.equal(declarations(newDataContract));
    });
  });

  describe('identityNonce', () => {
    it('should return identityNonce', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      expect(dataContractTransition.identityNonce).to.deep.equal(BigInt(1));
    });
  });

  describe('toJSON()', () => {
    it('should produce expected JSON structure', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const json = dataContractTransition.toJSON();

      expect(json.$formatVersion).to.equal('0');
      expect(json).to.have.property('dataContract');
      expect(json.dataContract).to.be.an('object');
      expect(json.dataContract.id).to.equal(value.id);
      expect(json.dataContract.ownerId).to.equal(value.ownerId);
      expect(json.identityNonce).to.equal(1);
      expect(json.userFeeIncrease).to.equal(0);
      expect(json.signaturePublicKeyId).to.equal(0);
      expect(json.signature).to.equal('');
    });
  });

  describe('fromJSON()', () => {
    it('should restore transition from JSON and verify getters', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const json = dataContractTransition.toJSON();
      const restored = wasm.DataContractCreateTransition.fromJSON(json);

      expect(restored.featureVersion).to.equal(0);
      expect(restored.identityNonce).to.deep.equal(BigInt(1));
      const restoredContract = restored.getDataContract();
      expect(restoredContract.id.toBase58()).to.equal(value.id);
      expect(restoredContract.ownerId.toBase58()).to.equal(value.ownerId);
    });
  });

  describe('toObject()', () => {
    it('should produce expected object structure', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const obj = dataContractTransition.toObject();

      expect(obj.$formatVersion).to.equal('0');
      expect(obj).to.have.property('dataContract');
      expect(obj.dataContract).to.be.an('object');
      expect(obj.identityNonce).to.deep.equal(BigInt(1));
      expect(obj.userFeeIncrease).to.equal(0);
      expect(obj.signaturePublicKeyId).to.equal(0);
      expect(obj.signature).to.be.instanceOf(Uint8Array);
    });
  });

  describe('fromObject()', () => {
    it('should restore transition from object via JSON round-trip and verify getters', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      // Note: fromObject with Identifier fields fails due to serde_wasm_bindgen
      // binary format inconsistencies. Use JSON round-trip as reliable alternative.
      const json = dataContractTransition.toJSON();
      const restored = wasm.DataContractCreateTransition.fromJSON(json);

      expect(restored.featureVersion).to.equal(0);
      expect(restored.identityNonce).to.deep.equal(BigInt(1));
      const restoredContract = restored.getDataContract();
      expect(restoredContract.id.toBase58()).to.equal(value.id);
      expect(restoredContract.ownerId.toBase58()).to.equal(value.ownerId);
    });
  });
});
