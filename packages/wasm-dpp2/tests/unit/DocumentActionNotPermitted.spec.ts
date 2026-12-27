/**
 * What a `permissions` refusal (code 40156, protocol version 16) gives JS: the action, the
 * document, the identity that signed and the reason, as values rather than message text.
 */
import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

before(async () => {
  await initWasm();
});

/** The consensus encoding of a refusal, as a node sends it. */
function encodedRefusal(reason: number): Uint8Array {
  const text = (value: string) => [value.length, ...new TextEncoder().encode(value)];
  return Uint8Array.from([
    2, // ConsensusError::StateError
    192, // StateError::DocumentActionNotPermittedError
    ...new Uint8Array(32).fill(1), // the document
    ...text('page'),
    ...text('update_price'),
    ...new Uint8Array(32).fill(2), // the actor
    reason,
  ]);
}

describe('ConsensusError.documentActionNotPermitted', () => {
  ['FieldsNotGranted', 'NotPermitted'].forEach((reason, position) => {
    it(`should give every field of a refusal for ${reason}`, () => {
      const error = wasm.ConsensusError.deserialize(encodedRefusal(position));
      expect(error.code).to.equal(wasm.DocumentPermissionErrorCode.DocumentActionNotPermitted);

      const refusal = error.documentActionNotPermitted;
      expect(refusal).to.be.an.instanceof(wasm.DocumentActionNotPermitted);
      expect(refusal!.reason).to.equal(reason);
      expect(refusal!.action).to.equal('update_price');
      expect(refusal!.documentTypeName).to.equal('page');
      expect(refusal!.documentId.toBytes()).to.deep.equal(new Uint8Array(32).fill(1));
      expect(refusal!.actorId.toBytes()).to.deep.equal(new Uint8Array(32).fill(2));
    });
  });

  it('should be undefined for another consensus error', () => {
    // ConsensusError::DefaultError
    const error = wasm.ConsensusError.deserialize(Uint8Array.from([0]));
    expect(error.documentActionNotPermitted).to.equal(undefined);
  });
});
