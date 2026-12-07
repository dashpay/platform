import { readFileSync } from 'fs';
import { expect } from './helpers/chai.ts';
import {
  mlDsa44PublicKeyHex,
  mlDsa65Hash256KeyDataHex,
  mlDsa65Hash256SeedHex,
  slhDsaSha2128sPublicKeyHex,
} from './mocks/MlDsa/index.js';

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

// An ECDSA secp256k1 signature takes about 10 KiB of stack. It is the cheapest scheme, so it is
// the one that shows a frame it shares with the others growing: with the expanded key of one
// post-quantum key type held by value in that frame, it took 46 to 50 KiB.
const MAX_ECDSA_STACK = 24 * 1024;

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

  // Every key type there is, as the bindings name them. A key type added to dpp is added to
  // this enum (the conversion between the two does not compile otherwise), so it is measured
  // below without anyone remembering to add it here, or the tests below fail until it says why
  // it is not.
  const keyTypes = (): string[] => Object.keys(wasm.KeyType)
    .filter((name) => Number.isNaN(Number(name)));

  // The key types `signByPrivateKey` does not sign for from a 32 byte private key, and why.
  // Every other key type is signed with and measured.
  const NOT_SIGNED_FROM_32_BYTES: Record<string, string> = {
    BLS12_381: 'these bindings do not sign with BLS keys',
    BIP13_SCRIPT_HASH: 'a script hash signs nothing',
    EDDSA_25519_HASH160: 'signs no state transition',
    ML_KEM_768: 'a key encapsulation key signs nothing',
    ML_KEM_1024: 'a key encapsulation key signs nothing',
    ECDSA_P384: 'its private key is 48 bytes; measured below from its bytes',
    ML_DSA_65_ECDSA_P384: 'its private key is 80 bytes; no binding derives its public key',
  };

  // The data of the identity key the seed gives, for each key type `signWithPrivateKeyBytes`
  // derives the key of, checks against the identity's and then signs with: the deepest path a
  // key type has. A key type that signs from 32 bytes and is not here fails the last test.
  const identityKeyData = (): Record<string, () => Uint8Array> => ({
    ECDSA_SECP256K1: () => wasm.PrivateKey.fromBytes(seed, 'testnet').getPublicKey().toBytes(),
    ECDSA_HASH160: () => fromHex(wasm.PrivateKey.fromBytes(seed, 'testnet').getPublicKeyHash()),
    ML_DSA_44: () => fromHex(mlDsa44PublicKeyHex),
    // An ML_DSA_65_HASH256 signature carries the 1,952 byte public key of the seed in front.
    ML_DSA_65: () => {
      const withPublicKey = transition();
      withPublicKey.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ML_DSA_65_HASH256');
      return withPublicKey.signature.slice(0, 1952);
    },
    ML_DSA_65_HASH256: () => fromHex(mlDsa65Hash256KeyDataHex),
    SLH_DSA_SHA2_128S: () => fromHex(slhDsaSha2128sPublicKeyHex),
  });

  it('should have a stack to measure, of which a call that does nothing writes none', () => {
    expect(stackTop).to.be.at.least(2 * MIN_HEADROOM);
    expect(memory.buffer.byteLength).to.be.greaterThan(stackTop);
    expect(headroomAfter(() => {})).to.equal(stackTop);
    // And a call that signs is seen.
    expect(headroomAfter(() => {
      transition().signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ML_DSA_65');
    })).to.be.lessThan(stackTop);
  });

  it('should leave room on the stack when it signs from a seed, with every key type that signs from one', () => {
    const signed: string[] = [];
    keyTypes().forEach((keyType) => {
      const stateTransition = transition();
      const sign = () => {
        stateTransition.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, keyType);
      };
      if (keyType in NOT_SIGNED_FROM_32_BYTES) {
        // Listed for a reason that still holds: it does not sign.
        expect(sign, `${keyType}: ${NOT_SIGNED_FROM_32_BYTES[keyType]}`).to.throw();
        return;
      }
      expectHeadroom(`signByPrivateKey with an ${keyType} key`, sign);
      expect(stateTransition.signature.length, keyType).to.be.greaterThan(0);
      signed.push(keyType);
    });
    // The post-quantum schemes are among them, so the loop did not pass by measuring nothing.
    expect(signed).to.include.members(['ML_DSA_44', 'ML_DSA_65', 'ML_DSA_65_HASH256', 'SLH_DSA_SHA2_128S']);
    // And nothing is listed that is not a key type.
    expect(keyTypes()).to.include.members(Object.keys(NOT_SIGNED_FROM_32_BYTES));
  });

  // Deriving the public key to check it against the identity's key, and then signing: the
  // deepest path a key type has. The hashed ML-DSA-65 key came nearest the end of the stack,
  // 72 KiB from it, when the two ran in one frame.
  it('should leave room on the stack when it checks a key against its seed and signs with it, with every such key type', () => {
    const keyData = identityKeyData();
    keyTypes()
      .filter((keyType) => !(keyType in NOT_SIGNED_FROM_32_BYTES))
      .forEach((keyType) => {
        expect(keyData, `no identity key data for ${keyType}: add its fixture`).to.have.property(keyType);
        const publicKey = identityPublicKey(keyType, keyData[keyType]());
        const stateTransition = transition();
        expectHeadroom(`signWithPrivateKeyBytes with an ${keyType} key`, () => {
          stateTransition.signWithPrivateKeyBytes(seed, publicKey);
        });
        expect(stateTransition.signature.length, keyType).to.be.greaterThan(0);
      });
  });

  // What dpp's scheme helpers are held to: a function that expands a key or runs a scheme has
  // a stack frame of its own, and an expanded key is on the heap. A helper that does neither
  // puts its key in the frame every key type's signing shares, and every key type pays for it,
  // the cheapest one included. This is what a new scheme helper without the rule fails.
  it('should not make an ECDSA signature pay for the stack of another key type', () => {
    const publicKey = identityPublicKey('ECDSA_SECP256K1', identityKeyData().ECDSA_SECP256K1());
    const calls: Record<string, () => void> = {
      signByPrivateKey: () => {
        transition().signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ECDSA_SECP256K1');
      },
      signWithPrivateKeyBytes: () => {
        transition().signWithPrivateKeyBytes(seed, publicKey);
      },
    };
    Object.entries(calls).forEach(([name, call]) => {
      const written = stackTop - headroomAfter(call);
      expect(
        written,
        `${name} with an ECDSA_SECP256K1 key wrote ${Math.ceil(written / 1024)} KiB of stack`,
      ).to.be.at.most(MAX_ECDSA_STACK);
    });
  });

  it('should leave room on the stack when it refuses a seed that is not the key\'s', () => {
    // The key is derived and compared, and nothing is signed: derivation by itself, for the
    // signer that keeps private keys too.
    const keyData = identityKeyData();
    ['ML_DSA_44', 'ML_DSA_65', 'ML_DSA_65_HASH256', 'SLH_DSA_SHA2_128S'].forEach((keyType) => {
      const publicKey = identityPublicKey(keyType, keyData[keyType]());
      const otherSeed = new Uint8Array(32).fill(1);
      expectHeadroom(`IdentitySigner.addIdentityKey with an ${keyType} key`, () => {
        expect(() => new wasm.IdentitySigner().addIdentityKey(publicKey, otherSeed)).to.throw();
      });
      expectHeadroom(`IdentitySigner.addIdentityKey with the seed of an ${keyType} key`, () => {
        const signer = new wasm.IdentitySigner();
        signer.addIdentityKey(publicKey, seed);
        expect(signer.keyCount).to.equal(1);
      });
    });
  });
});
