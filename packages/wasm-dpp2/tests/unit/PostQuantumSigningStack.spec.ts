import { readFileSync } from 'fs';
import { expect } from './helpers/chai.ts';
import {
  compositeSha256Hex,
  ecdsaP384PublicKeyHex,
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

  // The key types these bindings sign with nothing of, and the refusal each gives.
  const SIGNS_NOTHING: Record<string, string> = {
    BLS12_381: 'BLS signatures are not implemented in wasm-dpp2',
    BIP13_SCRIPT_HASH: 'Invalid signature type',
    EDDSA_25519_HASH160: 'Invalid signature type',
    ML_KEM_768: 'Invalid signature type',
    ML_KEM_1024: 'Invalid signature type',
    ML_KEM_768_ECDH_P384: 'Invalid signature type',
  };

  // The key types whose private key is not 32 bytes, which `signByPrivateKey` and its 32 byte
  // `PrivateKey` cannot sign with, and the refusal each gives. `signWithPrivateKeyBytes` signs
  // with them, and they are measured there.
  const PRIVATE_KEY_NOT_32_BYTES: Record<string, string> = {
    ECDSA_P384: 'Private key wrong size for its key type: expected 48, got 32',
    ML_DSA_65_ECDSA_P384: 'Private key wrong size for its key type: expected 80, got 32',
    ML_DSA_65_ECDSA_P384_HASH256: 'Private key wrong size for its key type: expected 80, got 32',
  };

  // Runs `call`, which must be refused by dpp with `message`: not by the bindings on the way
  // in, and not by the module running out of stack.
  const refusal = (call: () => void): { name?: string, message?: string } => {
    try {
      call();
    } catch (error) {
      return error as { name?: string, message?: string };
    }
    return {};
  };
  const expectRefusal = (error: { name?: string, message?: string }, message: string, what: string) => {
    expect(error, what).to.be.an.instanceof(wasm.WasmDppError);
    expect(error.name, what).to.equal('Protocol');
    expect(error.message, what).to.include(message);
  };

  // The public key of the seed as an ML-DSA-65 key: an ML_DSA_65_HASH256 signature carries the
  // 1,952 bytes of it in front.
  const mlDsa65PublicKey = (): Uint8Array => {
    const withPublicKey = transition();
    withPublicKey.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, 'ML_DSA_65_HASH256');
    return withPublicKey.signature.slice(0, 1952);
  };

  // The private key and the identity key data it gives, for each key type
  // `signWithPrivateKeyBytes` derives the key of, checks against the identity's and then signs
  // with: the deepest path a key type has. Every private key is of 0x2a bytes. A key type that
  // signs and is not here fails the test of that path.
  const identityKeys = (): Record<string, () => { privateKey: Uint8Array, data: Uint8Array }> => ({
    ECDSA_SECP256K1: () => ({
      privateKey: seed,
      data: wasm.PrivateKey.fromBytes(seed, 'testnet').getPublicKey().toBytes(),
    }),
    ECDSA_HASH160: () => ({
      privateKey: seed,
      data: fromHex(wasm.PrivateKey.fromBytes(seed, 'testnet').getPublicKeyHash()),
    }),
    ML_DSA_44: () => ({ privateKey: seed, data: fromHex(mlDsa44PublicKeyHex) }),
    ML_DSA_65: () => ({ privateKey: seed, data: mlDsa65PublicKey() }),
    ML_DSA_65_HASH256: () => ({ privateKey: seed, data: fromHex(mlDsa65Hash256KeyDataHex) }),
    SLH_DSA_SHA2_128S: () => ({ privateKey: seed, data: fromHex(slhDsaSha2128sPublicKeyHex) }),
    // The 48 byte scalar.
    ECDSA_P384: () => ({
      privateKey: new Uint8Array(48).fill(0x2a),
      data: fromHex(ecdsaP384PublicKeyHex),
    }),
    // The 32 byte seed and then the 48 byte scalar; the ML-DSA-65 key and then the point.
    ML_DSA_65_ECDSA_P384: () => ({
      privateKey: new Uint8Array(80).fill(0x2a),
      data: Uint8Array.from([...mlDsa65PublicKey(), ...fromHex(ecdsaP384PublicKeyHex)]),
    }),
    // The same private key; the SHA-256 of those 2,001 bytes.
    ML_DSA_65_ECDSA_P384_HASH256: () => ({
      privateKey: new Uint8Array(80).fill(0x2a),
      data: fromHex(compositeSha256Hex),
    }),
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
    const notSigned = { ...SIGNS_NOTHING, ...PRIVATE_KEY_NOT_32_BYTES };
    const signed: string[] = [];
    keyTypes().forEach((keyType) => {
      const stateTransition = transition();
      const sign = () => {
        stateTransition.signByPrivateKey(wasm.PrivateKey.fromBytes(seed, 'testnet'), 1, keyType);
      };
      if (keyType in notSigned) {
        // Listed for a reason that still holds: dpp refuses it, with the refusal listed.
        expectRefusal(refusal(sign), notSigned[keyType], `signByPrivateKey with an ${keyType} key`);
        return;
      }
      expectHeadroom(`signByPrivateKey with an ${keyType} key`, sign);
      expect(stateTransition.signature.length, keyType).to.be.greaterThan(0);
      signed.push(keyType);
    });
    // The post-quantum schemes are among them, so the loop did not pass by measuring nothing.
    expect(signed).to.include.members(['ML_DSA_44', 'ML_DSA_65', 'ML_DSA_65_HASH256', 'SLH_DSA_SHA2_128S']);
    // And nothing is listed that is not a key type.
    expect(keyTypes()).to.include.members(Object.keys(notSigned));
  });

  // Deriving the public key to check it against the identity's key, and then signing: the
  // deepest path a key type has. The hashed ML-DSA-65 key came nearest the end of the stack,
  // 72 KiB from it, when the two ran in one frame. The private key is passed as bytes, so the
  // key types whose private key is 48 or 80 bytes are signed with here too.
  it('should leave room on the stack when it checks a key against its private key and signs, with every key type that signs', () => {
    const keys = identityKeys();
    const signed: string[] = [];
    keyTypes().forEach((keyType) => {
      if (keyType in SIGNS_NOTHING) {
        const sign = () => {
          transition().signWithPrivateKeyBytes(seed, identityPublicKey(keyType, new Uint8Array(32).fill(2)));
        };
        expectRefusal(refusal(sign), SIGNS_NOTHING[keyType], `signWithPrivateKeyBytes with an ${keyType} key`);
        return;
      }
      expect(keys, `no private key and key data for ${keyType}: add its fixture`).to.have.property(keyType);
      const { privateKey, data } = keys[keyType]();
      const publicKey = identityPublicKey(keyType, data);
      const stateTransition = transition();
      expectHeadroom(`signWithPrivateKeyBytes with an ${keyType} key`, () => {
        stateTransition.signWithPrivateKeyBytes(privateKey, publicKey);
      });
      expect(stateTransition.signature.length, keyType).to.be.greaterThan(0);
      signed.push(keyType);
    });
    expect(signed).to.include.members(['ML_DSA_44', 'ML_DSA_65_HASH256', 'ECDSA_P384', 'ML_DSA_65_ECDSA_P384', 'ML_DSA_65_ECDSA_P384_HASH256']);
  });

  // What dpp's scheme helpers are held to: a function that expands a key or runs a scheme has
  // a stack frame of its own, and an expanded key is on the heap. A helper that does neither
  // puts its key in the frame every key type's signing shares, and every key type pays for it,
  // the cheapest one included. This is what a new scheme helper without the rule fails.
  it('should not make an ECDSA signature pay for the stack of another key type', () => {
    const { data } = identityKeys().ECDSA_SECP256K1();
    const publicKey = identityPublicKey('ECDSA_SECP256K1', data);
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

  it('should leave room on the stack when a signer takes the seed of a key, and when it refuses another', () => {
    // The key is derived and compared, and nothing is signed: derivation by itself, for the
    // signer that keeps private keys.
    const keys = identityKeys();
    ['ML_DSA_44', 'ML_DSA_65', 'ML_DSA_65_HASH256', 'SLH_DSA_SHA2_128S'].forEach((keyType) => {
      const publicKey = identityPublicKey(keyType, keys[keyType]().data);
      const otherSeed = new Uint8Array(32).fill(1);

      // A seed that is not the key's: refused where the two keys are compared, so the key was
      // derived, which is what is measured.
      const refusing = new wasm.IdentitySigner();
      let refused = {};
      expectHeadroom(`IdentitySigner.addIdentityKey with another seed than an ${keyType} key's`, () => {
        refused = refusal(() => refusing.addIdentityKey(publicKey, otherSeed));
      });
      expectRefusal(refused, 'Invalid signature public key', `another seed than an ${keyType} key's`);
      expect(refusing.keyCount).to.equal(0);

      const signer = new wasm.IdentitySigner();
      expectHeadroom(`IdentitySigner.addIdentityKey with the seed of an ${keyType} key`, () => {
        signer.addIdentityKey(publicKey, seed);
      });
      expect(signer.keyCount).to.equal(1);
    });
  });
});
