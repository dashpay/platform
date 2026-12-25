import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

before(async () => {
  await initWasm();
});

describe('PlatformAddress', () => {
  describe('fromBytes()', () => {
    it('should create P2PKH address from bytes', () => {
      // Storage format: 0x00 = P2PKH variant index
      const p2pkhBytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(p2pkhBytes);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2PKH');
      expect(addr.isP2pkh).to.be.true();
      expect(addr.isP2sh).to.be.false();
    });

    it('should create P2SH address from bytes', () => {
      // Storage format: 0x01 = P2SH variant index
      const p2shBytes = new Uint8Array([
        0x01, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(p2shBytes);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2SH');
      expect(addr.isP2pkh).to.be.false();
      expect(addr.isP2sh).to.be.true();
    });

    it('should create P2PQKH address from bytes', () => {
      // Storage format: 0x02 = P2PQKH variant index, followed by a 32-byte hash
      const p2pqkhBytes = new Uint8Array(33).fill(7);
      p2pqkhBytes[0] = 0x02;
      const addr = wasm.PlatformAddress.fromBytes(p2pqkhBytes);
      expect(addr.addressType).to.equal('P2PQKH');
      expect(addr.isP2pqkh).to.be.true();
      expect(addr.isP2pkh).to.be.false();
      expect(addr.isP2sh).to.be.false();
      expect(addr.hash().length).to.equal(32);
      expect(Array.from(addr.toBytes())).to.deep.equal(Array.from(p2pqkhBytes));
      expect(addr.toHex().length).to.equal(66); // 33 bytes * 2

      // The string form starts with q, and reads back to the same address
      const bech32m = addr.toBech32m('testnet');
      expect(bech32m.startsWith('tdash1q')).to.be.true();
      expect(addr.toBech32m('mainnet').startsWith('dash1q')).to.be.true();
      const parsed = wasm.PlatformAddress.fromBech32m(bech32m);
      expect(Array.from(parsed.toBytes())).to.deep.equal(Array.from(p2pqkhBytes));
      expect(Array.from(wasm.PlatformAddress.fromHex(addr.toHex()).toBytes()))
        .to.deep.equal(Array.from(p2pqkhBytes));
    });

    it('should create P2PQSH address from bytes', () => {
      // Storage format: 0x03 = P2PQSH variant index, followed by a 32-byte hash
      const p2pqshBytes = new Uint8Array(33).fill(7);
      p2pqshBytes[0] = 0x03;
      const addr = wasm.PlatformAddress.fromBytes(p2pqshBytes);
      expect(addr.addressType).to.equal('P2PQSH');
      expect(addr.isP2pqsh).to.be.true();
      expect(addr.isP2pqkh).to.be.false();
      expect(addr.hash().length).to.equal(32);
      expect(addr.toBech32m('mainnet').startsWith('dash1m')).to.be.true();
      const parsed = wasm.PlatformAddress.fromBech32m(addr.toBech32m('testnet'));
      expect(Array.from(parsed.toBytes())).to.deep.equal(Array.from(p2pqshBytes));
    });

    it('should reject bytes that are not the length of their address type', () => {
      // 33 bytes under the P2PKH variant index would decode to a P2PKH address of the
      // first 21, and a P2PQKH variant index needs its 32-byte hash
      const longP2pkh = new Uint8Array(33).fill(7);
      longP2pkh[0] = 0x00;
      const shortP2pqkh = new Uint8Array(21).fill(7);
      shortP2pqkh[0] = 0x02;
      const longP2pqkh = new Uint8Array(34).fill(7);
      longP2pqkh[0] = 0x02;
      [longP2pkh, shortP2pqkh, longP2pqkh].forEach((bytes) => {
        expect(() => wasm.PlatformAddress.fromBytes(bytes)).to.throw();
      });
    });

    it('should reject invalid address type', () => {
      // 0x04 is not a valid variant index (0x00 to 0x03 are)
      const invalidBytes = new Uint8Array([
        0x04, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      try {
        wasm.PlatformAddress.fromBytes(invalidBytes);
        expect.fail('Should have thrown error for invalid address type');
      } catch (error: unknown) {
        expect(error).to.exist();
      }
    });

    it('should reject wrong length', () => {
      const shortBytes = new Uint8Array([0x00, 1, 2, 3, 4, 5]);
      try {
        wasm.PlatformAddress.fromBytes(shortBytes);
        expect.fail('Should have thrown error for wrong length');
      } catch (error: unknown) {
        expect(error).to.exist();
      }
    });
  });

  describe('fromBech32m()', () => {
    it('should create address from testnet bech32m string', () => {
      // First create an address and get its bech32m
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const originalAddr = wasm.PlatformAddress.fromBytes(bytes);
      const bech32m = originalAddr.toBech32m('testnet');

      expect(bech32m.startsWith('tdash1')).to.be.true();

      // Parse it back
      const parsedAddr = wasm.PlatformAddress.fromBech32m(bech32m);
      expect(parsedAddr).to.exist();
      expect(parsedAddr.addressType).to.equal('P2PKH');
    });

    it('should create address from mainnet bech32m string', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const originalAddr = wasm.PlatformAddress.fromBytes(bytes);
      const bech32m = originalAddr.toBech32m('mainnet');

      expect(bech32m.startsWith('dash1')).to.be.true();

      const parsedAddr = wasm.PlatformAddress.fromBech32m(bech32m);
      expect(parsedAddr).to.exist();
      expect(parsedAddr.addressType).to.equal('P2PKH');
    });

    it('should reject invalid bech32m string', () => {
      try {
        wasm.PlatformAddress.fromBech32m('invalid-address');
        expect.fail('Should have thrown error for invalid bech32m');
      } catch (error: unknown) {
        expect(error).to.exist();
      }
    });
  });

  describe('fromHex()', () => {
    it('should create address from hex string', () => {
      // Storage format: 00 = P2PKH variant index
      const hexString = `00${'01020304050607080910111213141516171819'.padEnd(40, '0').substring(0, 40)}`;
      const addr = wasm.PlatformAddress.fromHex(hexString);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2PKH');
    });

    it('should reject invalid hex', () => {
      try {
        wasm.PlatformAddress.fromHex('not-valid-hex');
        expect.fail('Should have thrown error for invalid hex');
      } catch (error: unknown) {
        expect((error as Error).message).to.include('hex');
      }
    });
  });

  describe('fromP2pqkhPublicKey()', () => {
    it('should derive a P2PQKH address from a post-quantum public key', () => {
      // An SLH-DSA-SHA2-128s public key is 32 bytes; key type 8
      const publicKey = new Uint8Array(32).fill(9);
      const addr = wasm.PlatformAddress.fromP2pqkhPublicKey(wasm.KeyType.SLH_DSA_SHA2_128S, publicKey);
      expect(addr.addressType).to.equal('P2PQKH');
      expect(addr.hash().length).to.equal(32);

      // The key type is inside the hash, and so is the key
      const other = wasm.PlatformAddress.fromP2pqkhPublicKey('slh_dsa_sha2_128s', new Uint8Array(32).fill(8));
      expect(other.toHex()).to.not.equal(addr.toHex());
      const again = wasm.PlatformAddress.fromP2pqkhPublicKey(8, publicKey);
      expect(again.toHex()).to.equal(addr.toHex());
    });

    it('should reject a key type an address may not use, and a key of the wrong size', () => {
      expect(() => wasm.PlatformAddress.fromP2pqkhPublicKey(
        wasm.KeyType.ECDSA_SECP256K1,
        new Uint8Array(33).fill(2),
      )).to.throw();
      expect(() => wasm.PlatformAddress.fromP2pqkhPublicKey(
        wasm.KeyType.SLH_DSA_SHA2_128S,
        new Uint8Array(31).fill(9),
      )).to.throw();
      expect(() => wasm.PlatformAddress.fromP2pqkhPublicKey(
        wasm.KeyType.ML_DSA_65,
        new Uint8Array(32).fill(9),
      )).to.throw();
    });

    it('should derive the address of an ML_DSA_65_ECDSA_P384 key and reject one whose P-384 half is no point', () => {
      // 2,001 bytes: 1,952 of ML-DSA-65 key, then a compressed P-384 point (here the
      // generator of the curve, whose y coordinate is odd)
      const generatorX = 'aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a38'
        + '5502f25dbf55296c3a545e3872760ab7';
      const publicKey = new Uint8Array(2001).fill(7);
      const point = `03${generatorX}`.match(/../g)!.map((byte) => parseInt(byte, 16));
      expect(point.length).to.equal(49);
      publicKey.set(point, 1952);
      const addr = wasm.PlatformAddress.fromP2pqkhPublicKey(wasm.KeyType.ML_DSA_65_ECDSA_P384, publicKey);
      expect(addr.addressType).to.equal('P2PQKH');
      expect(addr.hash().length).to.equal(32);
      // The key type is inside the hash: not the address of its first 1,952 bytes as an
      // ML_DSA_65 key
      const half = wasm.PlatformAddress.fromP2pqkhPublicKey(wasm.KeyType.ML_DSA_65, publicKey.slice(0, 1952));
      expect(half.toHex()).to.not.equal(addr.toHex());

      // Nothing could be spent from the address of a key that is not well formed: an
      // uncompressed point tag, and an x coordinate the curve has no point for
      const uncompressedTag = Uint8Array.from(publicKey);
      uncompressedTag[1952] = 0x04;
      const offTheCurve = Uint8Array.from(publicKey);
      offTheCurve.fill(0, 1953);
      offTheCurve[1952] = 0x02;
      offTheCurve[2000] = 0x01;
      [uncompressedTag, offTheCurve].forEach((malformed) => {
        expect(() => wasm.PlatformAddress.fromP2pqkhPublicKey(
          wasm.KeyType.ML_DSA_65_ECDSA_P384,
          malformed,
        )).to.throw();
      });
      // And not a key of the wrong size
      expect(() => wasm.PlatformAddress.fromP2pqkhPublicKey(
        wasm.KeyType.ML_DSA_65_ECDSA_P384,
        publicKey.slice(0, 1952),
      )).to.throw();
    });
  });

  describe('fromP2pkhHash()', () => {
    it('should create P2PKH address from 20-byte hash', () => {
      const hash = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]);
      const addr = wasm.PlatformAddress.fromP2pkhHash(hash);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2PKH');
      expect(addr.isP2pkh).to.be.true();
    });

    it('should reject wrong hash length', () => {
      const shortHash = new Uint8Array([1, 2, 3, 4, 5]);
      try {
        wasm.PlatformAddress.fromP2pkhHash(shortHash);
        expect.fail('Should have thrown error for wrong length');
      } catch (error: unknown) {
        expect((error as Error).message).to.include('20 bytes');
      }
    });
  });

  describe('fromP2shHash()', () => {
    it('should create P2SH address from 20-byte hash', () => {
      const hash = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]);
      const addr = wasm.PlatformAddress.fromP2shHash(hash);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2SH');
      expect(addr.isP2sh).to.be.true();
    });

    it('should reject wrong hash length', () => {
      const shortHash = new Uint8Array([1, 2, 3, 4, 5]);
      try {
        wasm.PlatformAddress.fromP2shHash(shortHash);
        expect.fail('Should have thrown error for wrong length');
      } catch (error: unknown) {
        expect((error as Error).message).to.include('20 bytes');
      }
    });
  });

  describe('constructor()', () => {
    it('should accept PlatformAddress object', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const original = wasm.PlatformAddress.fromBytes(bytes);
      const copy = new wasm.PlatformAddress(original);
      expect(copy).to.exist();
      expect(copy.addressType).to.equal(original.addressType);
    });

    it('should accept Uint8Array', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = new wasm.PlatformAddress(bytes);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2PKH');
    });

    it('should accept bech32m string', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const original = wasm.PlatformAddress.fromBytes(bytes);
      const bech32m = original.toBech32m('testnet');

      const addr = new wasm.PlatformAddress(bech32m);
      expect(addr).to.exist();
      expect(addr.addressType).to.equal('P2PKH');
    });
  });

  describe('toBytes()', () => {
    it('should return 21-byte array', () => {
      const inputBytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(inputBytes);
      const outputBytes = addr.toBytes();
      expect(outputBytes.length).to.equal(21);
      expect(Array.from(outputBytes)).to.deep.equal(Array.from(inputBytes));
    });
  });

  describe('toHex()', () => {
    it('should return hex string', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(bytes);
      const hex = addr.toHex();
      expect(hex).to.be.a('string');
      expect(hex.length).to.equal(42); // 21 bytes * 2
    });
  });

  describe('hash()', () => {
    it('should return 20-byte hash', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(bytes);
      const hash = addr.hash();
      expect(hash.length).to.equal(20);
      expect(Array.from(hash)).to.deep.equal([
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
    });
  });

  describe('hashToHex()', () => {
    it('should return hex string of hash', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(bytes);
      const hashHex = addr.hashToHex();
      expect(hashHex).to.be.a('string');
      expect(hashHex.length).to.equal(40); // 20 bytes * 2
    });
  });

  describe('toBech32m()', () => {
    it('should convert to testnet bech32m', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(bytes);
      const bech32m = addr.toBech32m('testnet');
      expect(bech32m).to.be.a('string');
      expect(bech32m.startsWith('tdash1')).to.be.true();
    });

    it('should convert to mainnet bech32m', () => {
      const bytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(bytes);
      const bech32m = addr.toBech32m('mainnet');
      expect(bech32m).to.be.a('string');
      expect(bech32m.startsWith('dash1')).to.be.true();
    });

    it('should roundtrip through bech32m', () => {
      const originalBytes = new Uint8Array([
        0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
      ]);
      const addr = wasm.PlatformAddress.fromBytes(originalBytes);
      const bech32m = addr.toBech32m('testnet');

      const recovered = wasm.PlatformAddress.fromBech32m(bech32m);
      const recoveredBytes = recovered.toBytes();
      expect(Array.from(recoveredBytes)).to.deep.equal(Array.from(originalBytes));
    });
  });
});
