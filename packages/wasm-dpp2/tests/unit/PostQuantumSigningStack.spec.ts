import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

// A WebAssembly module has one stack of a fixed size, 1 MiB unless the build says otherwise,
// and a call that outgrows it stops with "RuntimeError: memory access out of bounds". The
// post-quantum signature schemes are what comes nearest: expanding a key and signing with it
// take several hundred KiB. The linker puts the stack first in memory, growing down toward
// address 0 in memory that starts as zeros, so the lowest byte that is not zero is the deepest
// the stack has been written since the module was loaded, and its address is the room left
// under it.
const stackHeadroom = (memory: WebAssembly.Memory): number => {
  const bytes = new Uint8Array(memory.buffer);
  return bytes.findIndex((byte) => byte !== 0);
};

// Signing leaves at least this much of the stack unused. In a release build it leaves over
// 600 KiB; when the code of every key type shared one stack frame it left 72 KiB.
const MIN_HEADROOM = 256 * 1024;

describe('post-quantum signing stack use', () => {
  let memory: WebAssembly.Memory;

  before(async () => {
    // Loading again gives the exports of the module the other specs already loaded.
    ({ memory } = await initWasm() as unknown as { memory: WebAssembly.Memory });
  });

  const transition = () => new wasm.IdentityCreditTransfer({
    amount: BigInt(100),
    senderId: '11111111111111111111111111111111',
    recipientId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
    nonce: BigInt(199),
  }).toStateTransition();

  const identityPublicKey = (keyType: string, data: Uint8Array) => new wasm.IdentityPublicKey({
    keyId: 1,
    purpose: 'TRANSFER',
    securityLevel: 'CRITICAL',
    keyType,
    isReadOnly: false,
    data,
  });

  const seed = new Uint8Array(32).fill(0x2a);

  it('should sign with each post-quantum identity key type and leave room on the stack', () => {
    const privateKey = wasm.PrivateKey.fromBytes(seed, 'testnet');

    // Signing alone, from the seed.
    ['ML_DSA_65', 'SLH_DSA_SHA2_128S'].forEach((keyType) => {
      const signed = transition();
      signed.signByPrivateKey(privateKey, 1, keyType);
      expect(signed.signature.length, keyType).to.be.greaterThan(0);
    });

    // An ML_DSA_65_HASH256 signature carries the 1,952 byte public key in front of it.
    const withPublicKey = transition();
    withPublicKey.signByPrivateKey(privateKey, 1, 'ML_DSA_65_HASH256');
    const publicKey = withPublicKey.signature.slice(0, 1952);
    expect(withPublicKey.signature.length).to.equal(1952 + 3309);

    // Deriving the public key to check it against the identity's key, then signing: the
    // deepest path there is.
    const checked = transition();
    checked.signWithPrivateKeyBytes(seed, identityPublicKey('ML_DSA_65', publicKey));
    expect(checked.signature.length).to.equal(3309);

    const headroom = stackHeadroom(memory);
    expect(
      headroom,
      `signing left ${Math.floor(headroom / 1024)} KiB of the stack unused`,
    ).to.be.at.least(MIN_HEADROOM);
  });
});
