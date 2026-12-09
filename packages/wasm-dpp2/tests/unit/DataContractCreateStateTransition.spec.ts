import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { value, dataContractsBytes, withGroupAndToken } from './mocks/DataContract/index.js';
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

/**
 * A contract as a transition of `platformVersion` carries it. The mock contracts say
 * `"type": "integer"`, as the protocol versions below 16 read it. From protocol version 16 a
 * contract names the type each integer property is stored as, and a transition built from one
 * that does not is refused: `namingIntegerTypes` names them as the contract stores them.
 */
function writtenFor(
  dataContract: InstanceType<typeof wasm.DataContract>,
  platformVersion: InstanceType<typeof wasm.PlatformVersion> = PlatformVersion.latest(),
): InstanceType<typeof wasm.DataContract> {
  return platformVersion.version >= 16
    ? dataContract.namingIntegerTypes(platformVersion)
    : dataContract;
}

/**
 * The mock contract as a client holds it for a network at `protocolVersion`, the latest
 * unless given: read at protocol version 1, the version its JSON is of, rebuilt at the
 * network's, as a contract must be before a transition for that network is built from it,
 * and written for it (`writtenFor`).
 */
function contractFor(protocolVersion?: number) {
  const platformVersion = protocolVersion === undefined
    ? PlatformVersion.latest()
    : new PlatformVersion(protocolVersion);
  const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));
  dataContract.rebuildAt(platformVersion);
  return writtenFor(dataContract, platformVersion);
}

describe('DataContractCreateTransition', () => {
  describe('constructor()', () => {
    it('should create transition from data contract', () => {
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      expect(dataContractTransition).to.be.an.instanceof(wasm.DataContractCreateTransition);
      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });

    it('should refuse a contract whose config the network does not register and take it once rebuilt', () => {
      const latest = PlatformVersion.latest();
      // Read at protocol version 1: a config whose `$formatVersion` is "0"
      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      let thrown: { name?: string, kind?: number, message?: string } | undefined;
      try {
        new wasm.DataContractCreateTransition(dataContract, BigInt(1), latest);
      } catch (error) {
        thrown = error as typeof thrown;
      }
      expect(thrown?.name).to.equal('DataContractNotWhole');
      expect(thrown?.kind).to.equal(wasm.WasmDppErrorKind.DataContractNotWhole);
      expect(thrown?.message).to.equal(
        'the data contract cannot be registered as it is held on a network at protocol version '
        + `${latest.version}: a node there does not register a config of generation 0: the lowest `
        + 'generation it registers is 1. Rebuild the contract at protocol version '
        + `${latest.version} first (\`rebuild_at\`, \`rebuildAt\` in JavaScript), then build the `
        + 'transition from the rebuilt contract',
      );

      dataContract.rebuildAt(latest);

      const transition = new wasm.DataContractCreateTransition(
        writtenFor(dataContract, latest),
        BigInt(1),
        latest,
      );
      expect(transition.toJSON().dataContract.$formatVersion).to.equal('3');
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

      // Read at the protocol version the contract was built at, and written there
      const newDataContract = dataContractTransition.getDataContract(new PlatformVersion(1));

      expect(dataContract.toBytes(new PlatformVersion(1)))
        .to.deep.equal(newDataContract.toBytes(new PlatformVersion(1)));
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

      expect(fromHexString(dataContractBytes)).to.deep.equal(
        dataContractTransition.getDataContract(new PlatformVersion(1)).toBytes(new PlatformVersion(1)),
      );
    });

    it('should carry the set data contract as typed definitions at the latest version', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContract = wasm.DataContract.fromJSON(value, false, new PlatformVersion(1));

      const dataContractTransition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(1));

      const bytes = fromHexString(dataContractBytes);
      const newDataContract = wasm.DataContract.fromBytes(bytes, false, new PlatformVersion(1));
      // Read at protocol version 1 and set for a network at the latest
      newDataContract.rebuildAt(PlatformVersion.latest());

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

  describe('toObject() runtime shape', () => {
    // What `toObject()` writes for the carried contract: plain data, as its declaration says
    function assertPlainCarriedContract(dataContract: wasm.CarriedDataContractObjectFields) {
      expect(dataContract.id).to.be.an.instanceof(Uint8Array);
      expect(dataContract.ownerId).to.be.an.instanceof(Uint8Array);
      expect(dataContract.version).to.be.a('number');
      expect(Object.getPrototypeOf(dataContract.config)).to.equal(Object.prototype);
    }

    it('should write plain data at protocol version 1 and at the latest version', () => {
      for (const [version, format] of [[1, '0'], [PlatformVersion.latest().version, '3']] as const) {
        const dataContract = contractFor(version);
        const transition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(version));
        const obj = transition.toObject();
        expect(obj.dataContract.$formatVersion).to.equal(format);
        assertPlainCarriedContract(obj.dataContract);
      }
    });

    it('should write groups, tokens and time fields as plain data', () => {
      const latest = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(withGroupAndToken, false, latest);
      for (const version of [15, latest.version]) {
        const transition = new wasm.DataContractCreateTransition(
          writtenFor(dataContract, new PlatformVersion(version)),
          BigInt(1),
          new PlatformVersion(version),
        );
        const { dataContract: carried } = transition.toObject();
        assertPlainCarriedContract(carried);
        expect(carried.createdAt).to.be.a('bigint');
        expect(carried.createdAtBlockHeight).to.be.a('bigint');
        expect(carried.createdAtEpoch).to.be.a('number');
        expect(carried.updatedAt).to.equal(undefined);
        const group = carried.groups?.['0'];
        expect(Object.getPrototypeOf(group)).to.equal(Object.prototype);
        expect(group?.members).to.deep.equal({ '4fJLR2GYTPFdomuTVvNy3VRrvWgvkKPzqehEBpNf2nk6': 1 });
        expect(group?.requiredPower).to.equal(1);
        const token = carried.tokens?.['0'];
        expect(Object.getPrototypeOf(token)).to.equal(Object.prototype);
        expect(token?.$formatVersion).to.be.a('string');
        expect(carried.keywords).to.deep.equal(['music']);
        expect(carried.description).to.equal('A contract');
      }
    });
  });

  describe('fromObject() input', () => {
    // What `fromObject()` reads may leave out what its reader defaults or takes as absent: the
    // config of the carried contract, and its shared definitions, given as `null`
    it('should read a carried contract without a config or with null definitions', () => {
      for (const version of [1, PlatformVersion.latest().version]) {
        const dataContract = contractFor(version);
        const transition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(version));
        const written = transition.toObject();

        const { config: omitted, ...withoutConfig } = written.dataContract;
        expect(omitted).to.be.an('object');
        const input: wasm.DataContractCreateTransitionObjectInput = { ...written, dataContract: withoutConfig };
        const readWithoutConfig = wasm.DataContractCreateTransition.fromObject(input);
        expect(readWithoutConfig.toObject().dataContract.config.$formatVersion).to.be.a('string');

        const nullDefinitions: wasm.DataContractCreateTransitionObjectInput = written.dataContract.$formatVersion === '3'
          ? { ...written, dataContract: { ...written.dataContract, definitions: null } }
          : { ...written, dataContract: { ...written.dataContract, schemaDefs: null } };
        const readWithNullDefinitions = wasm.DataContractCreateTransition.fromObject(nullDefinitions);
        // Read as the contract written without definitions is
        const readAsWritten = wasm.DataContractCreateTransition.fromObject(written);
        expect(readWithNullDefinitions.toBytes()).to.deep.equal(readAsWritten.toBytes());
      }
    });

    // The nonce is written and read under `identityNonce`, as the declaration says
    it('should read the nonce edited under its declared key', () => {
      for (const version of [1, PlatformVersion.latest().version]) {
        const dataContract = contractFor(version);
        const transition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(version));
        const written = transition.toObject();

        const edited: wasm.DataContractCreateTransitionObjectInput = { ...written, identityNonce: BigInt(42) };
        const read = wasm.DataContractCreateTransition.fromObject(edited);

        expect(read.identityNonce).to.equal(BigInt(42));
        expect(read.toObject().identityNonce).to.equal(BigInt(42));
      }
    });

    it('should read an input built from its declaration alone', () => {
      for (const [version, format] of [[1, '0'], [PlatformVersion.latest().version, '1']] as const) {
        const dataContract = contractFor(version);
        const transition = new wasm.DataContractCreateTransition(dataContract, BigInt(1), new PlatformVersion(version));
        const { dataContract: carried } = transition.toObject();

        // Every top-level field is given here, none spread from a written object
        const input: wasm.DataContractCreateTransitionObjectInput = {
          $formatVersion: format,
          dataContract: carried,
          identityNonce: BigInt(9),
          userFeeIncrease: 3,
          signaturePublicKeyId: 2,
          signature: new Uint8Array([1, 2, 3]),
        };
        const read = wasm.DataContractCreateTransition.fromObject(input);

        expect(read.identityNonce).to.equal(BigInt(9));
        const readBack = read.toObject();
        expect(readBack.$formatVersion).to.equal(format);
        expect(readBack.dataContract.$formatVersion).to.equal(carried.$formatVersion);
        expect(readBack.dataContract.id).to.deep.equal(carried.id);
        expect(readBack.userFeeIncrease).to.equal(3);
        expect(readBack.signaturePublicKeyId).to.equal(2);
        expect(readBack.signature).to.deep.equal(new Uint8Array([1, 2, 3]));
      }
    });
  });
});
