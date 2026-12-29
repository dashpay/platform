import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import {
  json, object, id, ownerId,
} from './mocks/DataContract/index.js';
import { fromHexString } from './utils/hex.ts';

let PlatformVersion: typeof wasm.PlatformVersion;

before(async () => {
  await initWasm();
  ({ PlatformVersion } = wasm);
});

let dataContractsBytes: string[];

describe('DataContract', () => {
  before(async () => {
    dataContractsBytes = [
      '003662bb61e17fae3ea294cf603197fb0aab6d51180bd8b6104c4944a62fe2d97f00000000000101000001000000000000000000000000000000000000000000000000000000000000000000010a7769746864726177616c1607120b6465736372697074696f6e12805769746864726177616c20646f63756d656e7420746f20747261636b20756e6465726c79696e67207769746864726177616c207472616e73616374696f6e732e205769746864726177616c732073686f756c6420626520637265617465642077697468204964656e746974795769746864726177616c5472616e736974696f6e12176372656174696f6e5265737472696374696f6e4d6f6465020212047479706512066f626a6563741207696e64696365731504160312046e616d65120e6964656e74697479537461747573120a70726f70657274696573150316011208246f776e6572496412036173631601120673746174757312036173631601120a2463726561746564417412036173631206756e697175651300160312046e616d65120e6964656e74697479526563656e74120a70726f70657274696573150316011208246f776e6572496412036173631601120a2475706461746564417412036173631601120673746174757312036173631206756e697175651300160312046e616d651207706f6f6c696e67120a70726f70657274696573150416011206737461747573120361736316011207706f6f6c696e6712036173631601120e636f72654665655065724279746512036173631601120a2475706461746564417412036173631206756e697175651300160312046e616d65120b7472616e73616374696f6e120a70726f706572746965731502160112067374617475731203617363160112107472616e73616374696f6e496e64657812036173631206756e697175651300120a70726f70657274696573160712107472616e73616374696f6e496e64657816041204747970651207696e7465676572120b6465736372697074696f6e127953657175656e7469616c20696e646578206f6620617373657420756e6c6f636b20287769746864726177616c29207472616e73616374696f6e2e20506f70756c61746564207768656e2061207769746864726177616c20706f6f6c656420696e746f207769746864726177616c207472616e73616374696f6e12076d696e696d756d02011208706f736974696f6e020012157472616e73616374696f6e5369676e48656967687416041204747970651207696e7465676572120b6465736372697074696f6e122f54686520436f726520686569676874206f6e207768696368207472616e73616374696f6e20776173207369676e656412076d696e696d756d02011208706f736974696f6e02011206616d6f756e7416041204747970651207696e7465676572120b6465736372697074696f6e121a54686520616d6f756e7420746f2062652077697468647261776e12076d696e696d756d02fb03e81208706f736974696f6e0202120e636f72654665655065724279746516051204747970651207696e7465676572120b6465736372697074696f6e1250546869732069732074686520666565207468617420796f75206172652077696c6c696e6720746f207370656e6420666f722074686973207472616e73616374696f6e20696e2044756666732f4279746512076d696e696d756d020112076d6178696d756d02fcffffffff1208706f736974696f6e02031207706f6f6c696e6716041204747970651207696e7465676572120b6465736372697074696f6e124e5468697320696e6469636174656420746865206c6576656c20617420776869636820506c6174666f726d2073686f756c642074727920746f20706f6f6c2074686973207472616e73616374696f6e1204656e756d15030200020102021208706f736974696f6e0204120c6f75747075745363726970741605120474797065120561727261791209627974654172726179130112086d696e4974656d73021712086d61784974656d7302191208706f736974696f6e0205120673746174757316041204747970651207696e74656765721204656e756d150502000201020202030204120b6465736372697074696f6e124330202d2050656e64696e672c2031202d205369676e65642c2032202d2042726f61646361737465642c2033202d20436f6d706c6574652c2034202d20457870697265641208706f736974696f6e020612146164646974696f6e616c50726f706572746965731300120872657175697265641507120a24637265617465644174120a247570646174656441741206616d6f756e74120e636f7265466565506572427974651207706f6f6c696e67120c6f75747075745363726970741206737461747573',
    ];
  });

  describe('constructor()', () => {
    it('should allow to create DataContract from schema without full validation', () => {
      const dataContract = new wasm.DataContract({
        ownerId: object.ownerId,
        identityNonce: BigInt(2),
        schemas: object.documentSchemas,
        definitions: null,
        fullValidation: false,
      });

      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });

    it('should allow to create DataContract from schema with full validation', () => {
      const dataContract = new wasm.DataContract({
        ownerId: object.ownerId,
        identityNonce: BigInt(2),
        schemas: object.documentSchemas,
        definitions: null,
        fullValidation: true,
      });

      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('fromJSON()', () => {
    it('should allow to create DataContract from value with full validation and without platform version', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      expect(dataContract).to.be.an.instanceof(wasm.DataContract);
    });
  });

  describe('namingIntegerTypes()', () => {
    // The `type` each property of the withdrawal type declares, by name
    function types(dataContract: InstanceType<typeof wasm.DataContract>): Record<string, unknown> {
      const { properties } = (dataContract.toJSON() as {
        documentSchemas: { withdrawal: { properties: Record<string, { type: unknown }> } },
      }).documentSchemas.withdrawal;
      return Object.fromEntries(Object.entries(properties).map(([name, property]) => [name, property.type]));
    }

    it('should name the type each integer property is stored as', () => {
      const latest = PlatformVersion.latest();
      // Built with the default config, which sizes an integer by its bounds
      const dataContract = new wasm.DataContract({
        ownerId: object.ownerId,
        identityNonce: BigInt(2),
        schemas: object.documentSchemas,
        definitions: null,
        fullValidation: false,
      });
      expect(types(dataContract).coreFeePerByte).to.equal('integer');

      const named = dataContract.namingIntegerTypes(latest);

      expect(types(named)).to.deep.equal({
        transactionIndex: 'u64',
        transactionSignHeight: 'u64',
        amount: 'u64',
        coreFeePerByte: 'u32',
        pooling: 'u8',
        outputScript: 'array',
        status: 'u8',
      });
      expect(named.id.toBase58()).to.equal(dataContract.id.toBase58());
      // Naming again changes nothing
      expect(types(named.namingIntegerTypes(latest))).to.deep.equal(types(named));
    });

    it('should name every integer i64 in a contract that does not size them', () => {
      // Read at protocol version 1, whose config has no `sizedIntegerTypes`
      const dataContract = wasm.DataContract.fromJSON(json, false, new PlatformVersion(1));

      const named = dataContract.namingIntegerTypes(PlatformVersion.latest());

      expect(types(named).coreFeePerByte).to.equal('i64');
      expect(types(named).pooling).to.equal('i64');
    });

    it('should let a contract written before be carried by a transition of the latest version', () => {
      const latest = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, false, latest);
      // The config a network at the latest version registers, which is checked first
      dataContract.rebuildAt(latest);

      expect(() => new wasm.DataContractCreateTransition(dataContract, BigInt(1), latest))
        .to.throw(/names no type a value is stored as/);

      const transition = new wasm.DataContractCreateTransition(
        dataContract.namingIntegerTypes(latest),
        BigInt(1),
        latest,
      );
      expect(transition.toJSON().dataContract.$formatVersion).to.equal('3');
    });

    it('should refuse to name integer types below protocol version 16', () => {
      const version15 = new PlatformVersion(15);
      const dataContract = wasm.DataContract.fromJSON(json, false, version15);

      expect(() => dataContract.namingIntegerTypes(version15)).to.throw();
    });
  });

  describe('fromBytes()', () => {
    it('should allow to convert DataContract to bytes and from bytes', () => {
      const [dataContractBytes] = dataContractsBytes;

      // Written at the protocol version it is built at: the fixture holds protocol version
      // 1's bytes
      const dataContract = wasm.DataContract.fromJSON(json, true, new PlatformVersion(1));

      expect(dataContract.toBytes(new PlatformVersion(1))).to.deep.equal(fromHexString(dataContractBytes));

      const dataContractFromBytes = wasm.DataContract.fromBytes(
        dataContract.toBytes(new PlatformVersion(1)),
        false,
        new PlatformVersion(1),
      );

      expect(dataContract).to.be.an.instanceof(wasm.DataContract);

      expect(dataContractFromBytes.toBytes(new PlatformVersion(1))).to.deep.equal(fromHexString(dataContractBytes));
    });

    it('should allow to create DataContract from bytes without full validation', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContractFromBytes = wasm.DataContract.fromBytes(
        fromHexString(dataContractBytes),
        false,
        new PlatformVersion(1),
      );
      const dataContractFromValue = wasm.DataContract.fromJSON(json, true, new PlatformVersion(1));

      expect(dataContractFromBytes.toObject(new PlatformVersion(1)))
        .to.deep.equal(dataContractFromValue.toObject(new PlatformVersion(1)));
    });

    it('should allow to create DataContract from bytes with full validation and without version', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContractFromBytes = wasm.DataContract.fromBytes(
        fromHexString(dataContractBytes),
        true,
      );
      const dataContractFromValue = wasm.DataContract.fromJSON(json, true);

      expect(dataContractFromBytes.toObject()).to.deep.equal(dataContractFromValue.toObject());
    });
  });

  describe('fromObject()', () => {
    it('should allow to create DataContract from object produced by toObject', () => {
      const originalContract = wasm.DataContract.fromJSON(json, true, new PlatformVersion(1));
      const objectRepresentation = originalContract.toObject(new PlatformVersion(1));

      const reconstructedContract = wasm.DataContract.fromObject(
        objectRepresentation,
        true,
        new PlatformVersion(1),
      );

      expect(reconstructedContract.toObject(new PlatformVersion(1))).to.deep.equal(
        objectRepresentation,
      );
    });
  });

  describe('toBase64()', () => {
    it('should allow to convert DataContract to base64 and from base64', () => {
      const [dataContractBytes] = dataContractsBytes;

      const dataContract = wasm.DataContract.fromBytes(
        fromHexString(dataContractBytes),
        true,
        new PlatformVersion(1),
      );

      const base64 = dataContract.toBase64(new PlatformVersion(1));
      const bytes = dataContract.toBytes(new PlatformVersion(1));
      const bytesFromBase64 = Buffer.from(base64, 'base64');

      expect(bytesFromBase64).to.deep.equal(Buffer.from(bytes));

      const dataContractFromBase64 = wasm.DataContract.fromBase64(
        base64,
        true,
        new PlatformVersion(1),
      );

      expect(dataContractFromBase64.toBytes(new PlatformVersion(1))).to.deep.equal(bytes);
    });
  });

  describe('toJSON()', () => {
    it('should allow to get json', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true, new PlatformVersion(1));

      expect(dataContract.toJSON(new PlatformVersion(1))).to.deep.equal(json);
    });
  });

  describe('schemas', () => {
    it('should allow to get schemas', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      const { schemas } = dataContract;

      expect(schemas).to.deep.equal(object.documentSchemas);
    });
  });

  describe('version', () => {
    it('should allow to get version', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      expect(dataContract.version).to.deep.equal(json.version);
    });

    it('should allow to set version', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      dataContract.version = 20;

      expect(dataContract.version).to.equal(20);
    });
  });

  describe('id', () => {
    it('should allow to get id', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      expect(dataContract.id.toBase58()).to.deep.equal(id);
    });

    it('should allow to set id', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      dataContract.id = new wasm.Identifier('7ckT6Y19HnjfqoPFmfL995i4z2HwgZ8UttNmP99LtCBH');

      expect(dataContract.id.toBase58()).to.deep.equal('7ckT6Y19HnjfqoPFmfL995i4z2HwgZ8UttNmP99LtCBH');
    });
  });

  describe('ownerId', () => {
    it('should allow to get owner id', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      expect(dataContract.ownerId.toBase58()).to.deep.equal(ownerId);
    });

    it('should allow to set owner id', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      dataContract.ownerId = new wasm.Identifier('3bx13Wd5k4LwHAvXJrayc5HdKPyiccKWYECPQGGYfnVL');

      expect(dataContract.ownerId.toBase58()).to.deep.equal(
        '3bx13Wd5k4LwHAvXJrayc5HdKPyiccKWYECPQGGYfnVL',
      );
    });
  });

  describe('config', () => {
    it('should allow to get config', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      const { config } = dataContract;

      expect(config).to.deep.equal(object.config);
    });
  });

  describe('setConfig()', () => {
    it('should allow to set config', () => {
      // Edited at the protocol version it is read at: one of protocol versions 1 to 8 is
      // held in another structure than one read at 9 or later.
      const dataContract = wasm.DataContract.fromJSON(json, true, new PlatformVersion(1));

      const oldConfig = dataContract.config;

      const newConfig = { ...oldConfig, canBeDeleted: !oldConfig.canBeDeleted };

      dataContract.setConfig(newConfig, new PlatformVersion(1));

      expect(dataContract.config).to.deep.equal(newConfig);
    });

    it('should throw and leave the contract unchanged when its schemas do not build under the config', () => {
      const platformVersion = PlatformVersion.latest();
      // A version 0 config does not size integer properties, so `maximum: 1.5` reads as a
      // 64-bit integer's bound; sized, it is no integer bound at all.
      const dataContract = wasm.DataContract.fromJSON({
        ...json,
        documentSchemas: {
          note: {
            type: 'object',
            properties: {
              rating: { type: 'integer', maximum: 1.5, position: 0 },
            },
            additionalProperties: false,
          },
        },
      }, true, platformVersion);

      const configBefore = dataContract.config;
      const jsonBefore = dataContract.toJSON(platformVersion);
      const bytesBefore = dataContract.toBytes(platformVersion);

      expect(() => dataContract.setConfig(
        { ...configBefore, sizedIntegerTypes: true },
        platformVersion,
      )).to.throw().with.property('name', 'Protocol');

      expect(dataContract.config).to.deep.equal(configBefore);
      expect(dataContract.toJSON(platformVersion)).to.deep.equal(jsonBefore);
      expect(dataContract.toBytes(platformVersion)).to.deep.equal(bytesBefore);
    });

    it('should keep the values of the fields a config leaves out', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      dataContract.setConfig({ keepsHistory: true, documentsMutableContractDefault: false }, platformVersion);
      const configBefore = dataContract.config;
      expect(configBefore.keepsHistory).to.equal(true);
      expect(configBefore.documentsMutableContractDefault).to.equal(false);

      // Only the field to change: every other keeps its value, not its default
      dataContract.setConfig({ canBeDeleted: true }, platformVersion);

      expect(dataContract.config).to.deep.equal({ ...configBefore, canBeDeleted: true });
    });

    it('should take an undefined field as one left out, and null as a field to remove', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const moderation = {
        banlist: true, suspensions: false, moderators: { $type: 'contractOwner' }, warnings: false,
      };
      dataContract.setConfig({ moderation }, platformVersion);
      const moderated = dataContract.config;
      expect(moderated.moderation).to.be.an('object');

      // An option the caller never set: the declaration stays
      const options: { moderation?: object } = {};
      dataContract.setConfig({ canBeDeleted: true, moderation: options.moderation }, platformVersion);
      expect(dataContract.config).to.deep.equal({ ...moderated, canBeDeleted: true });

      // A record is one whatever its prototype: an instance of a class, a record with a
      // prototype of its own or with none. An unset field of each is a field left out
      class Settings {
        readonly = true;

        moderation: object | undefined = undefined;
      }
      const inheriting = Object.assign(Object.create({ inherited: true }), {
        readonly: false, moderation: undefined,
      });
      const bare = Object.assign(Object.create(null), { readonly: true, moderation: undefined });
      [new Settings(), inheriting, bare].forEach((record) => {
        dataContract.setConfig(record, platformVersion);
        expect(dataContract.config).to.deep.equal({
          ...moderated, canBeDeleted: true, readonly: record.readonly,
        });
      });
      dataContract.setConfig({ readonly: false }, platformVersion);

      // An explicit null removes it
      dataContract.setConfig({ moderation: null }, platformVersion);
      expect(dataContract.config.moderation ?? null).to.equal(null);
      expect(dataContract.config.canBeDeleted).to.equal(true);
    });

    it('should set, read back and remove fee shares', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const feeShares: wasm.ContractFeeShares = {
        $formatVersion: '0',
        total: 100,
        lockedUntil: 1798761600000,
        allocations: [
          { identity: ownerId, shares: 60 },
          {
            identity: id,
            shares: 40,
            release: {
              type: 'gradual', start: 1798761600000, firstRelease: 1830297600000, end: 1924992000000,
            },
          },
        ],
      };

      dataContract.setConfig({ feeShares }, platformVersion);

      // JSON keeps the declaration as given; the config holds bytes and bigint times
      const inJson = dataContract.toJSON(platformVersion) as { config: { feeShares: object } };
      expect(inJson.config.feeShares).to.deep.equal(feeShares);
      const { config } = dataContract;
      expect(config.$formatVersion).to.equal('3');
      expect(config.feeShares!.lockedUntil).to.equal(BigInt(1798761600000));
      expect(config.feeShares!.allocations[1].identity).to.be.an.instanceof(Uint8Array);
      expect(config.feeShares!.allocations[1].release!.end).to.equal(BigInt(1924992000000));

      // What the config gives is taken back
      dataContract.setConfig(config, platformVersion);
      expect(dataContract.config).to.deep.equal(config);

      dataContract.setConfig({ feeShares: null }, platformVersion);
      expect(dataContract.config.feeShares).to.equal(undefined);
    });

    it('should keep a fee shares time past the safe integers exact through JSON', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const lockedUntil = BigInt(Number.MAX_SAFE_INTEGER) + BigInt(1);
      dataContract.setConfig({
        feeShares: {
          $formatVersion: '0',
          total: 1,
          lockedUntil,
          allocations: [{ identity: ownerId, shares: 1 }],
        },
      }, platformVersion);

      const { config } = dataContract.toJSON(platformVersion) as {
        config: { feeShares: wasm.ContractFeeShares },
      };
      expect(config.feeShares.lockedUntil).to.equal('9007199254740992');

      dataContract.setConfig({ feeShares: config.feeShares }, platformVersion);
      expect(dataContract.config.feeShares!.lockedUntil).to.equal(lockedUntil);
    });

    it('should refuse a misspelled key of fee shares rather than drop it', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const feeShares = {
        $formatVersion: '0' as const,
        total: 1,
        lockedUntill: 1798761600000,
        allocations: [{ identity: ownerId, shares: 1 }],
      };

      expect(() => dataContract.setConfig({ feeShares }, platformVersion)).to.throw(/lockedUntill/);
      expect(dataContract.config.feeShares).to.equal(undefined);
    });

    it('should refuse an array or a Map of settings, and leave the contract usable after a refusal', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const configBefore = dataContract.config;

      // Not records: what can be iterated is a list to the reader, and is refused
      [[['canBeDeleted', true]], new Map([['canBeDeleted', true]])].forEach((notARecord) => {
        expect(() => dataContract.setConfig(notARecord as never, platformVersion))
          .to.throw(/must be a record of settings/);
        expect(dataContract.config).to.deep.equal(configBefore);
      });

      // An entry named `__proto__` is an entry of the patch, which the config passes over
      const withProtoEntry = JSON.parse('{ "__proto__": { "canBeDeleted": true }, "readonly": true }');
      dataContract.setConfig(withProtoEntry, platformVersion);
      expect(dataContract.config).to.deep.equal({ ...configBefore, readonly: true });

      // A field whose getter throws is an error, after which the contract still answers
      const throwing = Object.defineProperty({}, 'canBeDeleted', {
        enumerable: true,
        get() { throw new Error('unreadable'); },
      });
      expect(() => dataContract.setConfig(throwing, platformVersion)).to.throw();
      expect(dataContract.config).to.deep.equal({ ...configBefore, readonly: true });
      dataContract.setConfig({ readonly: false }, platformVersion);
      expect(dataContract.config).to.deep.equal(configBefore);

      // A record with an iterator of its own is a list to the reader too, and refused
      const iterable = {
        canBeDeleted: true,
        * [Symbol.iterator]() { yield ['canBeDeleted', true]; },
      };
      expect(() => dataContract.setConfig(iterable as never, platformVersion))
        .to.throw(/must be a record of settings/);
      expect(dataContract.config).to.deep.equal(configBefore);

      // An object that cannot be asked is an error, after which the contract still answers:
      // a proxy that has been revoked, and one that says once that it can be iterated and
      // throws when asked again
      const { proxy: revoked, revoke } = Proxy.revocable({}, {});
      revoke();
      let asked = 0;
      const askedOnce = new Proxy({}, {
        has(target, key) {
          if (key !== Symbol.iterator) {
            return key in target;
          }
          asked += 1;
          if (asked > 1) {
            throw new Error('asked again');
          }
          return true;
        },
      });
      [revoked, askedOnce].forEach((unreadable) => {
        expect(() => dataContract.setConfig(unreadable as never, platformVersion)).to.throw();
        expect(dataContract.config).to.deep.equal(configBefore);
      });
      expect(asked).to.equal(1);

      // A field that the getter of an earlier one removes is a field left out
      const removing: Record<string, unknown> = {};
      Object.defineProperty(removing, 'readonly', {
        enumerable: true,
        get() {
          delete removing.canBeDeleted;
          return true;
        },
      });
      removing.canBeDeleted = true;
      dataContract.setConfig(removing, platformVersion);
      expect(dataContract.config).to.deep.equal({ ...configBefore, readonly: true });
    });

    it('should keep the generation of a config given back, and raise it only for a field that needs it', () => {
      // A contract registered at protocol version 1 to 8 holds a config of generation 0. Its
      // document types and the format of its documents follow that generation, so an edit
      // that asks for nothing newer leaves it.
      const platformVersion = PlatformVersion.latest();
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const configBefore = dataContract.config;
      expect(configBefore.$formatVersion).to.equal('0');

      dataContract.setConfig({ ...configBefore, canBeDeleted: !configBefore.canBeDeleted }, platformVersion);

      expect(dataContract.config).to.deep.equal({ ...configBefore, canBeDeleted: !configBefore.canBeDeleted });

      dataContract.setConfig({ sizedIntegerTypes: true }, platformVersion);

      expect(dataContract.config.$formatVersion).to.equal('1');
      expect(dataContract.config.sizedIntegerTypes).to.equal(true);
      expect(dataContract.config.canBeDeleted).to.equal(!configBefore.canBeDeleted);
    });

    it('should refuse sizedIntegerTypes where the protocol version has no such config field', () => {
      // Protocol version 8 reads config version 0, which has no `sizedIntegerTypes`: asked
      // for, it is refused rather than dropped while the rest of the config is set.
      const platformVersion = new PlatformVersion(8);
      const dataContract = wasm.DataContract.fromJSON(json, true, platformVersion);
      const configBefore = dataContract.config;
      const bytesBefore = dataContract.toBytes(platformVersion);

      expect(() => dataContract.setConfig(
        { ...configBefore, canBeDeleted: !configBefore.canBeDeleted, sizedIntegerTypes: true },
        platformVersion,
      )).to.throw(/sizedIntegerTypes/);

      expect(dataContract.config).to.deep.equal(configBefore);
      expect(dataContract.toBytes(platformVersion)).to.deep.equal(bytesBefore);
    });

    it('should keep integer properties unsized when the config leaves sizedIntegerTypes out', () => {
      const platformVersion = PlatformVersion.latest();
      // A version 0 config has no `sizedIntegerTypes`, so the contract's own config does not
      // carry the key. Read with the default it would size `count` as a one-byte integer and
      // change how the contract's documents are written. The config stays version 0, which
      // holds no sizing.
      const dataContract = wasm.DataContract.fromJSON({
        ...json,
        documentSchemas: {
          note: {
            type: 'object',
            properties: {
              count: {
                type: 'integer', minimum: 0, maximum: 255, position: 0,
              },
            },
            additionalProperties: false,
          },
        },
      }, true, platformVersion);
      const configBefore = dataContract.config;
      expect(configBefore).to.not.have.property('sizedIntegerTypes');

      dataContract.setConfig(
        { ...configBefore, canBeDeleted: !configBefore.canBeDeleted },
        platformVersion,
      );

      expect(dataContract.config.canBeDeleted).to.equal(!configBefore.canBeDeleted);
      expect(dataContract.config.$formatVersion).to.equal('0');
      expect(dataContract.config).to.not.have.property('sizedIntegerTypes');

      // Sizing is turned on only where the config asks for it
      dataContract.setConfig({ ...dataContract.config, sizedIntegerTypes: true }, platformVersion);

      expect(dataContract.config.sizedIntegerTypes).to.equal(true);
    });

    it('should refuse to edit a contract read in another structure than the version reads', () => {
      // Read at the latest protocol version, the contract is not edited at protocol version 1.
      const dataContract = wasm.DataContract.fromJSON(json, true);
      const configBefore = dataContract.config;

      expect(() => dataContract.setConfig(
        { ...configBefore, canBeDeleted: !configBefore.canBeDeleted },
        new PlatformVersion(1),
      )).to.throw(/read the contract at protocol version 1 first/);

      expect(dataContract.config).to.deep.equal(configBefore);
    });
  });

  describe('config.moderation', () => {
    it('should keep a moderation declaration from protocol version 14', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);
      const moderation = {
        banlist: true,
        suspensions: false,
        moderators: { $type: 'contractOwner' },
      };

      dataContract.setConfig({ ...dataContract.config, moderation }, new PlatformVersion(14));

      // A declaration that says nothing about the warning list keeps none.
      expect(dataContract.config.moderation).to.deep.equal({ ...moderation, warnings: false });
    });

    it('should leave an unmoderated config without the key', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      dataContract.setConfig({ ...dataContract.config }, new PlatformVersion(14));

      expect(dataContract.config).to.not.have.property('moderation');
    });

    it('should refuse the declaration before protocol version 14 instead of dropping it', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);
      const moderation = {
        banlist: true,
        suspensions: true,
        moderators: { $type: 'contractOwner' },
      };

      // Dropped, it would leave the contract unmoderated for good: the lists never change.
      expect(() => dataContract.setConfig(
        { ...dataContract.config, moderation },
        new PlatformVersion(13),
      )).to.throw();
      expect(dataContract.config).to.not.have.property('moderation');
    });
  });

  describe('setSchemas()', () => {
    it('should allow to set schema', () => {
      const dataContract = wasm.DataContract.fromJSON(json, true);

      // Use JSON fixture for setting (numbers, not BigInt)
      const newSchema = {
        popup: json.documentSchemas.withdrawal,
      };

      dataContract.setSchemas(newSchema, null, true, new PlatformVersion(1));

      const { schemas } = dataContract;

      // schemas returns object format (BigInt), so compare with object fixture
      const expectedSchema = {
        popup: object.documentSchemas.withdrawal,
      };

      expect(schemas).to.deep.equal(expectedSchema);
    });
  });

  describe('a contract whole at a protocol version', () => {
    // One document type, `note`, with an integer property bounded 0..255: a 64-bit integer
    // while integer properties are unsized, and a one-byte integer sized.
    const counterNote = {
      note: {
        type: 'object',
        properties: {
          count: {
            type: 'integer', minimum: 0, maximum: 255, position: 0,
          },
        },
        additionalProperties: false,
      },
    };

    const builtAt = (platformVersion: InstanceType<typeof wasm.PlatformVersion>) => (
      new wasm.DataContract({
        ownerId: object.ownerId,
        identityNonce: BigInt(2),
        schemas: counterNote,
        definitions: null,
        fullValidation: true,
        platformVersion,
      })
    );

    it('should write a contract at the protocol version it was built at and read it back as itself', () => {
      const platformVersion = PlatformVersion.latest();
      const dataContract = builtAt(platformVersion);

      const bytes = dataContract.toBytes(platformVersion);
      const readBack = wasm.DataContract.fromBytes(bytes, false, platformVersion);

      expect(readBack.config).to.deep.equal(dataContract.config);
      expect(readBack.toBytes(platformVersion)).to.deep.equal(bytes);
    });

    it('should refuse to write a contract where the protocol version cannot carry it whole', () => {
      const dataContract = builtAt(PlatformVersion.latest());
      expect(dataContract.config.sizedIntegerTypes).to.equal(true);

      const platformVersion = new PlatformVersion(8);
      const writers = [
        () => dataContract.toBytes(platformVersion),
        () => dataContract.toHex(platformVersion),
        () => dataContract.toBase64(platformVersion),
        () => dataContract.toObject(platformVersion),
        () => dataContract.toJSON(platformVersion),
      ];

      writers.forEach((write) => {
        let thrown: { name?: string, kind?: number, message?: string } | undefined;
        try {
          write();
        } catch (error) {
          thrown = error as typeof thrown;
        }
        expect(thrown?.name).to.equal('DataContractNotWhole');
        expect(thrown?.kind).to.equal(wasm.WasmDppErrorKind.DataContractNotWhole);
        // The kinds released before it keep their numbers
        expect(wasm.WasmDppErrorKind.Generic).to.equal(4);
        expect(wasm.WasmDppErrorKind.DataContractNotWhole).to.equal(5);
        expect(thrown?.message).to.match(/not whole at protocol version 8/);
        expect(thrown?.message).to.match(/sizedIntegerTypes/);
        expect(thrown?.message).to.match(/rebuildAt/);
      });
    });

    it('should rebuild a contract of protocol version 1 at the latest protocol version', () => {
      const first = new PlatformVersion(1);
      const latest = PlatformVersion.latest();
      const dataContract = builtAt(first);
      const configBefore = dataContract.config;
      expect(configBefore.$formatVersion).to.equal('0');

      dataContract.rebuildAt(latest);

      // The lowest config generation the version registers, every value kept, and integer
      // properties left unsized
      const { $formatVersion, sizedIntegerTypes, ...values } = dataContract.config;
      const { $formatVersion: formatBefore, ...valuesBefore } = configBefore;
      expect(formatBefore).to.equal('0');
      expect($formatVersion).to.equal('1');
      expect(sizedIntegerTypes).to.equal(false);
      expect(values).to.deep.equal(valuesBefore);

      const bytes = dataContract.toBytes(latest);
      expect(wasm.DataContract.fromBytes(bytes, false, latest).toBytes(latest)).to.deep.equal(bytes);
    });

    it('should refuse a rebuild the protocol version cannot hold and leave the contract unchanged', () => {
      const latest = PlatformVersion.latest();
      const dataContract = builtAt(latest);
      const bytesBefore = dataContract.toBytes(latest);

      expect(() => dataContract.rebuildAt(new PlatformVersion(8)))
        .to.throw(/sizedIntegerTypes/).with.property('name', 'DataContractNotWhole');

      expect(dataContract.toBytes(latest)).to.deep.equal(bytesBefore);
    });
  });

  describe('generateId()', () => {
    it('should allow to generate id', () => {
      const identifier = new wasm.Identifier('3bx13Wd5k4LwHAvXJrayc5HdKPyiccKWYECPQGGYfnVL');

      const generatedId = wasm.DataContract.generateId(identifier, BigInt(4));

      expect(generatedId.toBase58()).to.deep.equal('7ckT6Y19HnjfqoPFmfL995i4z2HwgZ8UttNmP99LtCBH');
    });
  });
});
