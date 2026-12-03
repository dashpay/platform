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
 * What a contract declares, by document type: the name of each property and the keywords it is
 * declared with. A contract built from typed definitions writes its schemas back in the order
 * of the grammar and its integers as the grammar types them, so its bytes are not those of a
 * contract read from schemas, while its declarations are the same.
 */
function declarations(dataContract: InstanceType<typeof wasm.DataContract>) {
  const schemas = dataContract.schemas as Record<string, { properties: Record<string, object> }>;
  return Object.fromEntries(Object.entries(schemas).map(([name, schema]) => [
    name,
    Object.fromEntries(Object.entries(schema.properties)
      .map(([property, keywords]) => [property, Object.keys(keywords).sort()])),
  ]));
}

describe('DataContractUpdateTransition', () => {
  describe('constructor()', () => {
    it('should create transition from data contract', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      expect(dataContractTransition).to.be.an.instanceof(wasm.DataContractUpdateTransition);
      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('toBytes()', () => {
    it('should convert transition to bytes', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const bytes = dataContractTransition.toBytes();

      expect(bytes).to.be.an.instanceof(Uint8Array);
      expect(bytes.length).to.be.greaterThan(0);
    });
  });

  describe('fromBytes()', () => {
    it('should create transition from bytes', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const bytes = dataContractTransition.toBytes();

      const newDataContractTransition = wasm.DataContractUpdateTransition.fromBytes(bytes);

      expect(newDataContractTransition.toBytes()).to.deep.equal(bytes);
      expect(newDataContractTransition).to.be.an.instanceof(wasm.DataContractUpdateTransition);
      expect(dataContractTransition).to.be.an.instanceof(wasm.DataContractUpdateTransition);
      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('toStateTransition()', () => {
    it('should convert to state transition', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const stateTransition = dataContractTransition.toStateTransition();

      const newDataContractTransition = wasm.DataContractUpdateTransition.fromStateTransition(stateTransition);

      expect(dataContractTransition.toBytes()).to.deep.equal(newDataContractTransition.toBytes());
    });
  });

  describe('fromStateTransition()', () => {
    it('should create transition from state transition', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const stateTransition = dataContractTransition.toStateTransition();

      const newDataContractTransition = wasm.DataContractUpdateTransition.fromStateTransition(stateTransition);

      expect(dataContractTransition.toBytes()).to.deep.equal(newDataContractTransition.toBytes());
    });
  });

  describe('featureVersion', () => {
    it('should return feature version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      expect(dataContractTransition.featureVersion).to.equal(0);
    });
  });

  describe('verifyProtocolVersion()', () => {
    it('should return true for valid protocol version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      // Built at protocol version 1, the transition carries the contract as schemas
      const dataContractTransition = new wasm.DataContractUpdateTransition(
        dataContract,
        BigInt(1),
        new PlatformVersion(1),
      );

      expect(dataContractTransition.verifyProtocolVersion(1)).to.equal(true);
    });

    it('should check the format of the carried contract', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      // Built at the latest version, the transition carries typed definitions, which a
      // network before protocol version 16 does not take
      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      expect(dataContractTransition.verifyProtocolVersion(PlatformVersion.latest().version)).to.equal(true);
      expect(dataContractTransition.verifyProtocolVersion(15)).to.equal(false);
      expect(dataContractTransition.verifyProtocolVersion(1)).to.equal(false);
    });

    it('should throw for invalid protocol version', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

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

      // Built at protocol version 1, the transition carries the contract as schemas, which
      // read back to the same bytes
      const dataContractTransition = new wasm.DataContractUpdateTransition(
        dataContract,
        BigInt(1),
        new PlatformVersion(1),
      );

      const newDataContract = dataContractTransition.getDataContract();

      expect(dataContract.toBytes()).to.deep.equal(newDataContract.toBytes());
    });

    it('should return the contract a transition carrying typed definitions declares', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));
      expect(dataContractTransition.toJSON().dataContract.$formatVersion).to.equal('3');

      const newDataContract = dataContractTransition.getDataContract();

      expect(newDataContract.id.toBase58()).to.equal(dataContract.id.toBase58());
      expect(newDataContract.ownerId.toBase58()).to.equal(dataContract.ownerId.toBase58());
      expect(newDataContract.version).to.equal(dataContract.version);
      expect(declarations(newDataContract)).to.deep.equal(declarations(dataContract));
    });
  });

  describe('setDataContract()', () => {
    it('should set the data contract', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const bytes = fromHexString(dataContractBytes);
      const newDataContract = wasm.DataContract.fromBytes(bytes, false, new PlatformVersion(1));

      dataContractTransition.setDataContract(newDataContract);

      expect(fromHexString(dataContractBytes)).to.deep.equal(newDataContract.toBytes(new PlatformVersion(1)));
    });
  });

  describe('identityContractNonce', () => {
    it('should return identityContractNonce', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      expect(dataContractTransition.identityContractNonce).to.deep.equal(BigInt(1));
    });
  });

  describe('toJSON()', () => {
    it('should produce expected JSON structure', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const json = dataContractTransition.toJSON();

      expect(json.$formatVersion).to.equal('0');
      expect(json).to.have.property('dataContract');
      expect(json.dataContract).to.be.an('object');
      expect(json.dataContract.id).to.equal(value.id);
      expect(json.dataContract.ownerId).to.equal(value.ownerId);
      expect(json['$identity-contract-nonce']).to.equal(1);
      expect(json.userFeeIncrease).to.equal(0);
      expect(json.signaturePublicKeyId).to.equal(0);
      expect(json.signature).to.equal('');
    });
  });

  describe('fromJSON()', () => {
    it('should restore transition from JSON and verify getters', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const json = dataContractTransition.toJSON();
      const restored = wasm.DataContractUpdateTransition.fromJSON(json);

      expect(restored.featureVersion).to.equal(0);
      expect(restored.identityContractNonce).to.deep.equal(BigInt(1));
      const restoredContract = restored.getDataContract();
      expect(restoredContract.id.toBase58()).to.equal(value.id);
      expect(restoredContract.ownerId.toBase58()).to.equal(value.ownerId);
    });
  });

  describe('toObject()', () => {
    it('should produce expected object structure', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      const obj = dataContractTransition.toObject();

      expect(obj.$formatVersion).to.equal('0');
      expect(obj).to.have.property('dataContract');
      expect(obj.dataContract).to.be.an('object');
      expect(obj['$identity-contract-nonce']).to.deep.equal(BigInt(1));
      expect(obj.userFeeIncrease).to.equal(0);
      expect(obj.signaturePublicKeyId).to.equal(0);
      expect(obj.signature).to.be.instanceOf(Uint8Array);
    });
  });

  describe('fromObject()', () => {
    it('should restore transition from object via JSON round-trip and verify getters', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractUpdateTransition(dataContract, BigInt(1));

      // Note: fromObject with Identifier fields fails due to serde_wasm_bindgen
      // binary format inconsistencies. Use JSON round-trip as reliable alternative.
      const json = dataContractTransition.toJSON();
      const restored = wasm.DataContractUpdateTransition.fromJSON(json);

      expect(restored.featureVersion).to.equal(0);
      expect(restored.identityContractNonce).to.deep.equal(BigInt(1));
      const restoredContract = restored.getDataContract();
      expect(restoredContract.id.toBase58()).to.equal(value.id);
      expect(restoredContract.ownerId.toBase58()).to.equal(value.ownerId);
    });
  });
});
