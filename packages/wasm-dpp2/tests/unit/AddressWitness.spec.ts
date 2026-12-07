import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

before(async () => {
  await initWasm();
});

describe('AddressWitness', () => {
  describe('p2pkh()', () => {
    it('should carry a signature and no key', () => {
      const witness = wasm.AddressWitness.p2pkh(new Uint8Array(65).fill(1));
      expect(witness.kind).to.equal('p2pkh');
      expect(witness.isP2pkh).to.be.true();
      expect(witness.isP2pqkh).to.be.false();
      expect(witness.signature.length).to.equal(65);
      expect(witness.keyType).to.be.undefined();
      expect(witness.publicKey).to.be.undefined();
      expect(witness.storePublicKey).to.be.undefined();
    });
  });

  describe('p2pqkh()', () => {
    it('should carry the key type, the public key, the signature and the store request', () => {
      const publicKey = new Uint8Array(1952).fill(2);
      const signature = new Uint8Array(3309).fill(3);
      const witness = wasm.AddressWitness.p2pqkh(wasm.KeyType.ML_DSA_65, publicKey, signature, true);
      expect(witness.kind).to.equal('p2pqkh');
      expect(witness.isP2pqkh).to.be.true();
      expect(witness.isP2pkh).to.be.false();
      expect(witness.isP2sh).to.be.false();
      expect(witness.keyType).to.equal(wasm.KeyType.ML_DSA_65);
      expect(Array.from(witness.publicKey)).to.deep.equal(Array.from(publicKey));
      expect(Array.from(witness.signature)).to.deep.equal(Array.from(signature));
      expect(witness.storePublicKey).to.be.true();
      expect(witness.signatures).to.be.undefined();
      expect(witness.redeemScript).to.be.undefined();

      const notStoring = wasm.AddressWitness.p2pqkh('ml_dsa_65', publicKey, signature, false);
      expect(notStoring.storePublicKey).to.be.false();
    });

    it('should round-trip through its JSON and object forms', () => {
      const witness = wasm.AddressWitness.p2pqkh(
        wasm.KeyType.SLH_DSA_SHA2_128S,
        new Uint8Array(32).fill(2),
        new Uint8Array(8).fill(3),
        true,
      );
      const json = witness.toJSON();
      expect(json.$type).to.equal('p2pqkh');
      expect(json.keyType).to.equal(8);
      expect(json.storePublicKey).to.be.true();
      expect(json.publicKey).to.be.a('string');
      const fromJson = wasm.AddressWitness.fromJSON(json);
      expect(fromJson.kind).to.equal('p2pqkh');
      expect(Array.from(fromJson.publicKey)).to.deep.equal(Array.from(witness.publicKey));

      const object = witness.toObject();
      expect(object.$type).to.equal('p2pqkh');
      const fromObject = wasm.AddressWitness.fromObject(object);
      expect(fromObject.storePublicKey).to.be.true();
      expect(Array.from(fromObject.signature)).to.deep.equal(Array.from(witness.signature));
    });
  });

  describe('p2pqkhStoredKey()', () => {
    it('should carry the key type and the signature alone', () => {
      const signature = new Uint8Array(3309).fill(3);
      const witness = wasm.AddressWitness.p2pqkhStoredKey(wasm.KeyType.ML_DSA_65, signature);
      expect(witness.kind).to.equal('p2pqkhStoredKey');
      expect(witness.isP2pqkh).to.be.true();
      expect(witness.keyType).to.equal(wasm.KeyType.ML_DSA_65);
      expect(Array.from(witness.signature)).to.deep.equal(Array.from(signature));
      expect(witness.publicKey).to.be.undefined();
      expect(witness.storePublicKey).to.be.undefined();

      const json = witness.toJSON();
      expect(json.$type).to.equal('p2pqkhStoredKey');
      expect(json.keyType).to.equal(5);
      expect(wasm.AddressWitness.fromJSON(json).kind).to.equal('p2pqkhStoredKey');
    });
  });

  describe('p2pqsh', () => {
    it('should be built from its object form and round-trip through JSON', () => {
      const witness = wasm.AddressWitness.fromObject({
        $type: 'p2pqsh',
        threshold: 1,
        keys: [
          { $type: 'hash', keyType: wasm.KeyType.ML_DSA_65, keyHash: new Uint8Array(32).fill(4) },
          {
            $type: 'signature',
            keyType: wasm.KeyType.SLH_DSA_SHA2_128S,
            publicKey: new Uint8Array(32).fill(5),
            signature: new Uint8Array(8).fill(6),
          },
        ],
      });
      expect(witness.kind).to.equal('p2pqsh');
      expect(witness.isP2pqsh).to.be.true();
      expect(witness.isP2pqkh).to.be.false();
      expect(witness.threshold).to.equal(1);
      expect(witness.signature).to.be.undefined();
      expect(witness.publicKey).to.be.undefined();

      const json = witness.toJSON();
      expect(json.$type).to.equal('p2pqsh');
      expect(json.threshold).to.equal(1);
      expect(json.keys.length).to.equal(2);
      expect(json.keys[0].$type).to.equal('hash');
      expect(json.keys[0].keyType).to.equal(5);
      expect(json.keys[1].$type).to.equal('signature');
      const again = wasm.AddressWitness.fromJSON(json);
      expect(again.kind).to.equal('p2pqsh');
      expect(again.threshold).to.equal(1);

      // The other kinds have no threshold
      expect(wasm.AddressWitness.p2pkh(new Uint8Array(65)).threshold).to.be.undefined();
    });
  });
});
