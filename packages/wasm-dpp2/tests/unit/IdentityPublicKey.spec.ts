import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { wif } from './mocks/PrivateKey/index.js';
import {
  keyId,
  purpose,
  securityLevel,
  keyType,
  binaryData,
  binaryDataHex,
  securityLevelSet,
  keyIdSet,
  purposeSet,
  keyTypeSet,
  binaryDataSetHex,
} from './mocks/PublicKey/index.js';
import {
  mlKem768SeedHex,
  mlKem768EncapsulationKeyHex,
  mlKem768EcdhP384PrivateKeyHex,
  mlKem768EcdhP384EncapsulationKeyHex,
} from './mocks/MlKem/index.js';
import { fromHexString, toHexString } from './utils/hex.ts';

before(async () => {
  await initWasm();
});

describe('IdentityPublicKey', () => {
  describe('constructor()', () => {
    it('should create public key from values with type ECDSA_SECP256K1', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey).to.be.an.instanceof(wasm.IdentityPublicKey);
    });
  });

  describe('toBytes()', () => {
    it('should serialize public key to bytes', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const bytes = pubKey.toBytes();

      expect(bytes.length).to.be.greaterThan(0);
    });
  });

  describe('fromBytes()', () => {
    it('should deserialize public key from bytes', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const bytes = pubKey.toBytes();
      const newPubKey = wasm.IdentityPublicKey.fromBytes(Array.from(bytes));

      expect(pubKey).to.be.an.instanceof(wasm.IdentityPublicKey);
      expect(newPubKey).to.be.an.instanceof(wasm.IdentityPublicKey);

      expect(pubKey.keyId).to.equal(newPubKey.keyId);
      expect(pubKey.purpose).to.equal(newPubKey.purpose);
      expect(pubKey.securityLevel).to.equal(newPubKey.securityLevel);
      expect(pubKey.keyType).to.equal(newPubKey.keyType);
      expect(pubKey.isReadOnly).to.equal(newPubKey.isReadOnly);
      expect(pubKey.data).to.equal(newPubKey.data);

      expect(pubKey.toBytes()).to.deep.equal(newPubKey.toBytes());
    });
  });

  describe('getPublicKeyHash()', () => {
    it('should return hash of public key', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const hash = pubKey.getPublicKeyHash();

      expect(hash).to.deep.equal(
        toHexString([
          211, 114, 240, 150, 37, 159, 114, 104, 110, 24, 102, 61, 125, 181, 248, 98, 52, 221, 111,
          85,
        ]),
      );
    });
  });

  describe('keyId', () => {
    it('should return keyId', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.keyId).to.equal(keyId);
    });

    it('should set keyId', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyId = keyIdSet;

      expect(pubKey.keyId).to.equal(keyIdSet);
    });
  });

  describe('purpose', () => {
    it('should return purpose', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.purpose).to.equal('AUTHENTICATION');
    });

    it('should set purpose', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.purpose = purposeSet;

      expect(pubKey.purpose).to.equal('ENCRYPTION');
    });
  });

  describe('securityLevel', () => {
    it('should return securityLevel', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.securityLevel).to.equal('CRITICAL');
    });

    it('should set securityLevel', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.securityLevel = securityLevelSet;

      expect(pubKey.securityLevel).to.equal('HIGH');
    });
  });

  describe('keyType', () => {
    it('should return keyType', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.keyType).to.equal('ECDSA_SECP256K1');
    });

    it('should set keyType', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = keyTypeSet;

      expect(pubKey.keyType).to.equal('ECDSA_HASH160');
    });

    it('should read ML_DSA_65 from its name and from the number 5', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 5;
      expect(pubKey.keyType).to.equal('ML_DSA_65');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_dsa_65';
      expect(pubKey.keyType).to.equal('ML_DSA_65');
    });

    it('should read ML_KEM_768 and ML_KEM_1024 from their names and from the numbers 6 and 7', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 6;
      expect(pubKey.keyType).to.equal('ML_KEM_768');
      pubKey.keyType = 7;
      expect(pubKey.keyType).to.equal('ML_KEM_1024');

      pubKey.keyType = 'ml_kem_768';
      expect(pubKey.keyType).to.equal('ML_KEM_768');
      pubKey.keyType = 'ml_kem_1024';
      expect(pubKey.keyType).to.equal('ML_KEM_1024');
    });

    it('should read SLH_DSA_SHA2_128S from its name and from the number 8', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 8;
      expect(pubKey.keyType).to.equal('SLH_DSA_SHA2_128S');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'slh_dsa_sha2_128s';
      expect(pubKey.keyType).to.equal('SLH_DSA_SHA2_128S');
    });

    it('should read ML_DSA_65_HASH256 from its name and from the number 9', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 9;
      expect(pubKey.keyType).to.equal('ML_DSA_65_HASH256');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_dsa_65_hash256';
      expect(pubKey.keyType).to.equal('ML_DSA_65_HASH256');
    });

    it('should read ECDSA_P384 from its name and from the number 10', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 10;
      expect(pubKey.keyType).to.equal('ECDSA_P384');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ecdsa_p384';
      expect(pubKey.keyType).to.equal('ECDSA_P384');
    });

    it('should read ML_DSA_65_ECDSA_P384 from its name and from the number 11', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 11;
      expect(pubKey.keyType).to.equal('ML_DSA_65_ECDSA_P384');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_dsa_65_ecdsa_p384';
      expect(pubKey.keyType).to.equal('ML_DSA_65_ECDSA_P384');
    });

    it('should read ML_DSA_65_ECDSA_P384_HASH256 from its name and from the number 14', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 14;
      expect(pubKey.keyType).to.equal('ML_DSA_65_ECDSA_P384_HASH256');

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_dsa_65_ecdsa_p384_hash256';
      expect(pubKey.keyType).to.equal('ML_DSA_65_ECDSA_P384_HASH256');

      // The next number names no key type.
      expect(() => {
        pubKey.keyType = 15 as never;
      }).to.throw(/unsupported key type/);
    });

    it('should read ML_DSA_44 from its name and from the number 12', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 12;
      expect(pubKey.keyType).to.equal('ML_DSA_44');
      expect(wasm.KeyType.ML_DSA_44).to.equal(12);

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_dsa_44';
      expect(pubKey.keyType).to.equal('ML_DSA_44');
    });

    it('should read ML_KEM_768_ECDH_P384 from its name and from the number 13', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.keyType = 13;
      expect(pubKey.keyType).to.equal('ML_KEM_768_ECDH_P384');
      expect(wasm.KeyType.ML_KEM_768_ECDH_P384).to.equal(13);

      pubKey.keyType = keyTypeSet;
      pubKey.keyType = 'ml_kem_768_ecdh_p384';
      expect(pubKey.keyType).to.equal('ML_KEM_768_ECDH_P384');
    });

    it('should refuse a number that is not a key type value', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      // Each of these used to be cut down to a valid value: 5.5 to 5, -1 and NaN to 0.
      [5.5, 0.5, -1, 200, 256, NaN, Infinity].forEach((value) => {
        expect(() => {
          pubKey.keyType = value as never;
        }, String(value)).to.throw(/unsupported key type/);
        expect(pubKey.keyType).to.equal('ECDSA_SECP256K1');
      });
    });
  });

  describe('isReadOnly', () => {
    it('should return isReadOnly', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.isReadOnly).to.equal(false);
    });

    it('should set isReadOnly', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.isReadOnly = true;

      expect(pubKey.isReadOnly).to.equal(true);
    });
  });

  describe('data', () => {
    it('should return data', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.data).to.equal(binaryDataHex);
    });

    it('should set data', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      pubKey.data = binaryDataSetHex;

      expect(pubKey.data).to.equal(binaryDataSetHex);
    });
  });

  describe('limits', () => {
    it('should build a version 1 key from a budget and an expiry', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
        totalBudget: BigInt(500000000),
        expiresAt: BigInt(1800000000000),
      });

      expect(pubKey.totalBudget).to.equal(BigInt(500000000));
      expect(pubKey.expiresAt).to.equal(BigInt(1800000000000));

      const obj = pubKey.toObject();
      expect(obj.$formatVersion).to.equal('1');
      expect(obj.totalBudget).to.equal(BigInt(500000000));
      expect(obj.expiresAt).to.equal(BigInt(1800000000000));

      const json = pubKey.toJSON();
      expect(json.$formatVersion).to.equal('1');
      expect(json.totalBudget).to.equal(500000000);
      expect(json.expiresAt).to.equal(1800000000000);

      const restored = wasm.IdentityPublicKey.fromJSON(json);
      expect(restored.totalBudget).to.equal(BigInt(500000000));
      expect(restored.expiresAt).to.equal(BigInt(1800000000000));
      expect(wasm.IdentityPublicKey.fromObject(obj).toBytes()).to.deep.equal(pubKey.toBytes());
    });

    it('should keep a key without limits at version 0 and add them through the setters', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      expect(pubKey.totalBudget).to.equal(undefined);
      expect(pubKey.expiresAt).to.equal(undefined);
      expect(pubKey.toObject().$formatVersion).to.equal('0');

      pubKey.totalBudget = BigInt(10);
      expect(pubKey.totalBudget).to.equal(BigInt(10));
      expect(pubKey.toObject().$formatVersion).to.equal('1');
      expect(pubKey.toJSON()).to.not.have.property('expiresAt');
    });
  });

  describe('toJSON()', () => {
    it('should serialize to JSON with expected fixture values', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const json = pubKey.toJSON();

      // Canonical JSON wire shape: binary fields render as base64
      // strings (matching `IdentityWasm.toJSON`'s embedded keys and
      // every other rs-dpp type's canonical JSON output). The
      // validating-JSON byte-array shape was dropped along with the
      // legacy `to_json_object` trait method.
      expect(json.id).to.equal(keyId);
      expect(json.purpose).to.equal(0); // AUTHENTICATION
      expect(json.securityLevel).to.equal(1); // CRITICAL
      expect(json.contractBounds).to.be.null();
      expect(json.type).to.equal(0); // ECDSA_SECP256K1
      expect(json.readOnly).to.equal(false);
      expect(json.data).to.equal('A2o5QxLkDoHZKP3iveeIAHDk+pwdHZsWjacH6kaK+itI');
    });
  });

  describe('fromJSON()', () => {
    it('should deserialize from JSON and verify all fields via getters', () => {
      const jsonFixture = {
        $formatVersion: '0',
        id: keyId,
        purpose: 0,
        securityLevel: 1,
        contractBounds: null,
        type: 0,
        readOnly: false,
        data: 'A2o5QxLkDoHZKP3iveeIAHDk+pwdHZsWjacH6kaK+itI',
      };

      const pubKey = wasm.IdentityPublicKey.fromJSON(jsonFixture);

      expect(pubKey).to.be.an.instanceof(wasm.IdentityPublicKey);
      expect(pubKey.keyId).to.equal(keyId);
      expect(pubKey.purpose).to.equal('AUTHENTICATION');
      expect(pubKey.securityLevel).to.equal('CRITICAL');
      expect(pubKey.keyType).to.equal('ECDSA_SECP256K1');
      expect(pubKey.isReadOnly).to.equal(false);
      expect(pubKey.data).to.equal(binaryDataHex);
    });
  });

  describe('toObject()', () => {
    it('should serialize to Object with expected fixture values', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const obj = pubKey.toObject();

      expect(obj.id).to.equal(keyId);
      expect(obj.purpose).to.equal(0); // AUTHENTICATION
      expect(obj.securityLevel).to.equal(1); // CRITICAL
      expect(obj.type).to.equal(0); // ECDSA_SECP256K1
      expect(obj.readOnly).to.equal(false);
      expect(obj.data).to.be.an.instanceof(Uint8Array);
      expect(obj.data).to.deep.equal(binaryData);
    });
  });

  describe('fromObject()', () => {
    it('should deserialize from Object and verify all fields via getters', () => {
      const objectFixture = {
        $formatVersion: '0',
        id: keyId,
        purpose: 0,
        securityLevel: 1,
        type: 0,
        readOnly: false,
        data: binaryData,
      };

      const pubKey = wasm.IdentityPublicKey.fromObject(objectFixture);

      expect(pubKey).to.be.an.instanceof(wasm.IdentityPublicKey);
      expect(pubKey.keyId).to.equal(keyId);
      expect(pubKey.purpose).to.equal('AUTHENTICATION');
      expect(pubKey.securityLevel).to.equal('CRITICAL');
      expect(pubKey.keyType).to.equal('ECDSA_SECP256K1');
      expect(pubKey.isReadOnly).to.equal(false);
      expect(pubKey.data).to.equal(binaryDataHex);
    });
  });

  describe('validatePrivateKey()', () => {
    it('should validate private key against public key', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose,
        securityLevel,
        keyType,
        isReadOnly: false,
        data: binaryData,
      });

      const privateKey = wasm.PrivateKey.fromWIF(wif);

      expect(pubKey.validatePrivateKey(privateKey.toBytes(), wasm.Network.Mainnet)).to.equal(false);
    });

    it('should match an ML-KEM key with the 64 byte seed it expands from', () => {
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose: 'ENCRYPTION',
        securityLevel: 'MEDIUM',
        keyType: 'ML_KEM_768',
        isReadOnly: false,
        data: fromHexString(mlKem768EncapsulationKeyHex),
      });
      const seed = fromHexString(mlKem768SeedHex);
      expect(seed.length).to.equal(64);

      expect(pubKey.validatePrivateKey(seed, wasm.Network.Testnet)).to.equal(true);

      const anotherSeed = new Uint8Array(64).fill(8);
      expect(pubKey.validatePrivateKey(anotherSeed, wasm.Network.Testnet)).to.equal(false);

      // A private key of another size than the key type takes is an error, not a mismatch.
      expect(() => pubKey.validatePrivateKey(seed.slice(0, 32), wasm.Network.Testnet)).to.throw();
    });

    it('should match an ML-KEM-768 + ECDH P-384 key with the 112 byte private key it is made from', () => {
      const data = fromHexString(mlKem768EcdhP384EncapsulationKeyHex);
      expect(data.length).to.equal(1233);
      const pubKey = new wasm.IdentityPublicKey({
        keyId,
        purpose: 'DECRYPTION',
        securityLevel: 'MEDIUM',
        keyType: 'ML_KEM_768_ECDH_P384',
        isReadOnly: false,
        data,
      });
      const privateKey = fromHexString(mlKem768EcdhP384PrivateKeyHex);
      expect(privateKey.length).to.equal(112);

      expect(pubKey.validatePrivateKey(privateKey, wasm.Network.Testnet)).to.equal(true);

      const anotherPrivateKey = new Uint8Array(112).fill(8);
      expect(pubKey.validatePrivateKey(anotherPrivateKey, wasm.Network.Testnet)).to.equal(false);

      // The 64 byte seed of its ML-KEM-768 half alone is a private key of another size: an
      // error, not a mismatch.
      expect(() => pubKey.validatePrivateKey(privateKey.slice(0, 64), wasm.Network.Testnet)).to.throw();
    });
  });
});
