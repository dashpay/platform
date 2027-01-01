import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { mlDsa44PublicKeyHex, mlDsa65Hash256SeedHex } from './mocks/MlDsa/index.js';

before(async () => {
  await initWasm();
});

const fromHex = (hex: string) => Uint8Array.from(hex.match(/../g)!.map((byte) => parseInt(byte, 16)));
const toHex = (bytes: Uint8Array) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');

describe('StateTransition', () => {
  describe('hash()', () => {
    const secp256k1Key = '01'.repeat(32);
    const keys = {
      ecdsa_secp256k1: () => ({
        privateKey: fromHex(secp256k1Key),
        data: wasm.PrivateKey.fromHex(secp256k1Key, 'testnet').getPublicKey().toBytes(),
      }),
      ml_dsa_44: () => ({
        privateKey: fromHex(mlDsa65Hash256SeedHex),
        data: fromHex(mlDsa44PublicKeyHex),
      }),
    };

    for (const [keyType, key] of Object.entries(keys)) {
      it(`should give the id of the bytes that are sent when signed with ${keyType}`, async () => {
        const { privateKey, data } = key();
        const transition = new wasm.IdentityCreditTransfer({
          amount: BigInt(100),
          senderId: '11111111111111111111111111111111',
          recipientId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
          nonce: BigInt(199),
        }).toStateTransition();
        const publicKey = new wasm.IdentityPublicKey({
          keyId: 1,
          purpose: 'TRANSFER',
          securityLevel: 'CRITICAL',
          keyType: keyType as 'ecdsa_secp256k1' | 'ml_dsa_44',
          isReadOnly: false,
          data,
        });

        const sent = transition.signWithPrivateKeyBytes(privateKey, publicKey);

        const id = toHex(new wasm.RawStateTransition(sent).id());
        expect(transition.hash(false)).to.equal(id);
        const digest = await crypto.subtle.digest('SHA-256', Uint8Array.from(sent));
        expect(id).to.equal(toHex(new Uint8Array(digest)));
        // The hash of the signable bytes is never the id.
        expect(transition.hash(true)).to.not.equal(id);
      });
    }
  });
});
