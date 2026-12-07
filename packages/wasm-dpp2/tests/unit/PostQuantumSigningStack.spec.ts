import { readFileSync } from 'fs';
import { expect } from './helpers/chai.ts';
import { mlDsa65Hash256SeedHex, mlDsa65Hash256KeyDataHex } from './mocks/MlDsa/index.js';

// A WebAssembly module has one stack of a fixed size, 1 MiB unless the build says otherwise,
// and a call that outgrows it stops with "RuntimeError: memory access out of bounds". The
// post-quantum signature schemes are what comes nearest: expanding a key and signing with it
// take several hundred KiB.
//
// This measures how deep signing writes into the stack of the bundle the package builds, in an
// instance of its own, so that nothing another spec ran is counted:
// - the linker puts the stack first in memory, from address 0 up to the first value of the
//   module's stack pointer (its global 0), and the stack grows down toward 0;
// - between calls nothing on the stack is live, so all of it is filled with a marker byte;
// - after a call, the lowest byte that is no longer the marker is the deepest the call wrote,
//   whatever it wrote there.
// A frame that is reserved and never written at the very bottom of a call is not seen, so the
// figure is what a call wrote, at least; what it reserved can be a little more.
//
// It runs in Node, where the built module can be read from disk and loaded a second time; a
// browser runs the same module and would give the same figures.

const MARKER = 0xa5;

// Signing leaves at least this much of the stack unwritten. In a release build it leaves over
// 600 KiB; when the code of every key type shared one stack frame it left 72 KiB.
const MIN_HEADROOM = 256 * 1024;

const isNode = typeof window === 'undefined';

// The first value of global 0 of the module `bytes`, its stack pointer: the top of the stack.
const stackTopOf = (bytes: Uint8Array): number => {
  let position = 8;
  // An unsigned LEB128 number: seven bits a byte, the lowest first, a byte of 128 or more
  // meaning another follows.
  const readNumber = (): number => {
    let result = 0;
    let scale = 1;
    let byte: number;
    do {
      byte = bytes[position];
      position += 1;
      result += (byte % 128) * scale;
      scale *= 128;
    } while (byte >= 128);
    return result;
  };
  while (position < bytes.length) {
    const sectionId = bytes[position];
    position += 1;
    const sectionSize = readNumber();
    if (sectionId === 6) {
      readNumber(); // the number of globals
      const [valueType, mutability, opcode] = bytes.subarray(position, position + 3);
      position += 3;
      // A mutable i32 with a constant first value: what a stack pointer is.
      expect([valueType, mutability, opcode]).to.deep.equal([0x7f, 1, 0x41]);
      // The constant is a signed number. A stack top is positive and under 2^31, and such a
      // number reads the same signed and unsigned.
      return readNumber();
    }
    position += sectionSize;
  }
  throw new Error('the module has no global section');
};

describe('post-quantum signing stack use', () => {
  let wasm: any;
  let memory: WebAssembly.Memory;
  let stackTop: number;

  before(async function loadAFreshInstance() {
    if (!isNode) {
      this.skip();
    }
    const moduleUrl = new URL('../../dist/raw/wasm_dpp2.js', import.meta.url);
    const bytes = readFileSync(new URL('../../dist/raw/wasm_dpp2_bg.wasm', import.meta.url));
    stackTop = stackTopOf(bytes);
    // The query makes this a module of its own, with an instance of its own, apart from the
    // one the other specs share.
    wasm = await import(/* webpackIgnore: true */ `${moduleUrl.href}?stack-measurement`);
    ({ memory } = wasm.initSync({ module: bytes }));
  });

  // How much of the stack `call` leaves unwritten.
  const headroomAfter = (call: () => void): number => {
    new Uint8Array(memory.buffer, 0, stackTop).fill(MARKER);
    call();
    // The memory may have grown during the call, which replaces its buffer.
    const lowestWritten = new Uint8Array(memory.buffer, 0, stackTop)
      .findIndex((byte) => byte !== MARKER);
    return lowestWritten === -1 ? stackTop : lowestWritten;
  };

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

  const fromHex = (hex: string) => Uint8Array.from(hex.match(/../g)!.map((byte) => parseInt(byte, 16)));
  const seed = fromHex(mlDsa65Hash256SeedHex);

  const expectHeadroom = (name: string, call: () => void) => {
    const headroom = headroomAfter(call);
    expect(
      headroom,
      `${name} left ${Math.floor(headroom / 1024)} KiB of the ${stackTop / 1024} KiB stack unwritten`,
    ).to.be.at.least(MIN_HEADROOM);
  };

  it('should have a stack to measure, of which a call that does nothing writes none', () => {
    expect(stackTop).to.be.at.least(2 * MIN_HEADROOM);
    expect(memory.buffer.byteLength).to.be.greaterThan(stackTop);
    expect(headroomAfter(() => {})).to.equal(stackTop);
    // And a call that signs is seen.
    expect(headroomAfter(() => {
      transition().signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ML_DSA_65');
    })).to.be.lessThan(stackTop);
  });

  it('should leave room on the stack when it signs from an ML_DSA_65 or an SLH_DSA_SHA2_128S seed', () => {
    ['ML_DSA_65', 'SLH_DSA_SHA2_128S'].forEach((keyType) => {
      const signed = transition();
      expectHeadroom(`signByPrivateKey with an ${keyType} key`, () => {
        signed.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, keyType);
      });
      expect(signed.signature.length, keyType).to.be.greaterThan(0);
    });
  });

  // Deriving the public key to check it against the identity's key, and then signing: the
  // deepest paths there are. The hashed key came nearest the end of the stack, 72 KiB from it.
  it('should leave room on the stack when it checks an ML_DSA_65_HASH256 key and signs with it', () => {
    const signed = transition();
    expectHeadroom('signWithPrivateKeyBytes with an ML_DSA_65_HASH256 key', () => {
      signed.signWithPrivateKeyBytes(
        seed,
        identityPublicKey('ML_DSA_65_HASH256', fromHex(mlDsa65Hash256KeyDataHex)),
      );
    });
    // The public key, then the signature.
    expect(signed.signature.length).to.equal(1952 + 3309);
  });

  it('should leave room on the stack when it checks an ML_DSA_65 key and signs with it', () => {
    // An ML_DSA_65_HASH256 signature carries the 1,952 byte public key of the seed in front.
    const withPublicKey = transition();
    withPublicKey.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ML_DSA_65_HASH256');
    const publicKey = withPublicKey.signature.slice(0, 1952);

    const signed = transition();
    expectHeadroom('signWithPrivateKeyBytes with an ML_DSA_65 key', () => {
      signed.signWithPrivateKeyBytes(seed, identityPublicKey('ML_DSA_65', publicKey));
    });
    expect(signed.signature.length).to.equal(3309);
  });
});
