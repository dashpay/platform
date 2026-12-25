/**
 * A replace signed by an identity other than the document's owner must carry the stored
 * revision + 1. Broadcasting needs the network, so these stop each call at an option parsed
 * before any request: the refusal of the revision, or, past it, a malformed `tokenPaymentInfo`.
 */
import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const AUTHENTICATION = 0;
const HIGH = 2;
const ECDSA_SECP256K1 = 0;

const OWNER = new Uint8Array(32).fill(7);
const GRANTEE = new Uint8Array(32).fill(5);
// Parsed after the signer is settled: reaching its error means the call got past the revision
const MALFORMED_TOKEN_PAYMENT_INFO = { tokenContractPosition: 'first' } as never;
const PAST_THE_REVISION = /invalid type: string "first"/;

describe('documentReplace signerIdentityId', () => {
  let client: sdk.WasmSdk;
  let identityKey: sdk.IdentityPublicKey;
  let signer: sdk.IdentitySigner;

  before(async () => {
    await init();
    client = await sdk.WasmSdkBuilder.testnet().build();

    const privateKey = sdk.PrivateKey.fromHex('21'.repeat(32), 'testnet');
    identityKey = new sdk.IdentityPublicKey({
      keyId: 1,
      purpose: AUTHENTICATION,
      securityLevel: HIGH,
      keyType: ECDSA_SECP256K1,
      isReadOnly: false,
      data: privateKey.getPublicKey().toBytes(),
    });
    signer = new sdk.IdentitySigner();
    signer.addKey(privateKey);
  });

  after(() => {
    client?.free();
  });

  const documentAt = (revision: bigint) => new sdk.Document({
    properties: { message: 'hello' },
    documentTypeName: 'post',
    dataContractId: new Uint8Array(32).fill(9),
    ownerId: OWNER,
    revision,
    entropy: new Uint8Array(32).fill(3),
  });

  const replace = (revision: bigint, signerIdentityId: Uint8Array) => client.documentReplace({
    document: documentAt(revision),
    signerIdentityId: signerIdentityId as never,
    identityKey,
    signer,
    tokenPaymentInfo: MALFORMED_TOKEN_PAYMENT_INFO,
  });

  it('should refuse a grantee\'s replace of a document at revision 1 before reading anything', async () => {
    let error: unknown;
    try {
      await replace(BigInt(1), GRANTEE);
      expect.fail('expected the replace to be refused');
    } catch (e) {
      error = e;
    }
    // wasm-bindgen returns our WasmSdkError as an object, not necessarily instanceof Error
    expect(error).to.be.instanceOf(sdk.WasmSdkError);
    const refusal = error as sdk.WasmSdkError;
    expect(refusal.name).to.equal('InvalidArgument');
    expect(refusal.message).to.match(/revision/);
  });

  it('should let a grantee\'s replace at revision 2 past the revision', async () => {
    await expect(replace(BigInt(2), GRANTEE)).to.be.rejectedWith(PAST_THE_REVISION);
  });

  it('should let the owner\'s replace at revision 1 past the revision', async () => {
    await expect(replace(BigInt(1), OWNER)).to.be.rejectedWith(PAST_THE_REVISION);
  });
});
