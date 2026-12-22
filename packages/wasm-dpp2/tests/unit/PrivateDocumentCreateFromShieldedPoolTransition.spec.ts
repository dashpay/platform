import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import {
  fakeOrchardAction,
  ZERO_ANCHOR,
  ZERO_BINDING_SIG,
  ZERO_PROOF,
} from './helpers/shielded.ts';

before(async () => {
  await initWasm();
});

describe('PrivateDocumentCreateFromShieldedPoolTransition', () => {
  const dataContractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
  // Above Number.MAX_SAFE_INTEGER, so JSON has to carry it as a string.
  const valueBalance = BigInt('9007199254740993');
  const firstEntry = new Uint8Array(24).fill(1);
  const secondEntry = new Uint8Array(24).fill(2);

  function createTransition() {
    return new wasm.PrivateDocumentCreateFromShieldedPoolTransition({
      dataContractId,
      documentTypeName: 'privateContactRequest',
      entries: [firstEntry, secondEntry],
      actions: [fakeOrchardAction()],
      valueBalance,
      anchor: ZERO_ANCHOR,
      proof: ZERO_PROOF,
      bindingSignature: ZERO_BINDING_SIG,
    });
  }

  describe('constructor()', () => {
    it('should construct with required fields', () => {
      expect(createTransition()).to.be.an.instanceof(
        wasm.PrivateDocumentCreateFromShieldedPoolTransition,
      );
    });

    it('should reject an anchor of the wrong length', () => {
      expect(() => new wasm.PrivateDocumentCreateFromShieldedPoolTransition({
        dataContractId,
        documentTypeName: 'privateContactRequest',
        entries: [firstEntry],
        actions: [fakeOrchardAction()],
        valueBalance,
        anchor: new Uint8Array(31),
        proof: ZERO_PROOF,
        bindingSignature: ZERO_BINDING_SIG,
      })).to.throw();
    });
  });

  describe('getters', () => {
    it('should return the target, the entries in order and the value balance', () => {
      const t = createTransition();
      // Version 0 appends to one store: bucket 0 of its one type
      expect(t.targets).to.have.lengthOf(1);
      const [target] = t.targets;
      expect(target.dataContractId).to.be.an.instanceof(wasm.Identifier);
      expect(target.dataContractId.toString()).to.equal(dataContractId);
      expect(target.documentTypeName).to.equal('privateContactRequest');
      expect(target.bucket).to.equal(0);
      expect(target.entries).to.have.lengthOf(2);
      expect(Buffer.from(target.entries[0])).to.deep.equal(Buffer.from(firstEntry));
      expect(Buffer.from(target.entries[1])).to.deep.equal(Buffer.from(secondEntry));
      expect(t.actions[0]).to.be.an.instanceof(wasm.SerializedOrchardAction);
      expect(t.valueBalance).to.equal(valueBalance);
    });

    it('should copy the entries in and out', () => {
      const entry = new Uint8Array(24).fill(7);
      const t = new wasm.PrivateDocumentCreateFromShieldedPoolTransition({
        dataContractId,
        documentTypeName: 'privateContactRequest',
        entries: [entry],
        actions: [fakeOrchardAction()],
        valueBalance,
        anchor: ZERO_ANCHOR,
        proof: ZERO_PROOF,
        bindingSignature: ZERO_BINDING_SIG,
      });
      entry.fill(0);
      t.targets[0].entries[0].fill(0);
      expect(Buffer.from(t.targets[0].entries[0]))
        .to.deep.equal(Buffer.from(new Uint8Array(24).fill(7)));
    });
  });

  describe('toObject() / fromObject()', () => {
    it('should emit every property with bytes as Uint8Array and round-trip', () => {
      const t = createTransition();
      const obj = t.toObject();
      expect(obj.$formatVersion).to.equal('0');
      // The assertion does not narrow the union for the compiler: version 1 names targets
      if (obj.$formatVersion !== '0') {
        throw new Error('expected a transition of version 0');
      }
      expect(obj.dataContractId).to.be.instanceOf(Uint8Array);
      expect(obj.dataContractId.length).to.equal(32);
      expect(obj.documentTypeName).to.equal('privateContactRequest');
      expect(obj.entries).to.be.an('array').with.lengthOf(2);
      expect(obj.entries[0]).to.be.instanceOf(Uint8Array);
      expect(Buffer.from(obj.entries[1])).to.deep.equal(Buffer.from(secondEntry));
      expect(obj.actions).to.be.an('array').with.lengthOf(1);
      expect(obj.valueBalance).to.equal(valueBalance);
      expect(obj.anchor).to.be.instanceOf(Uint8Array);
      expect(obj.proof).to.be.instanceOf(Uint8Array);
      expect(obj.bindingSignature).to.be.instanceOf(Uint8Array);

      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromObject(obj);
      expect(Buffer.from(restored.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
    });
  });

  describe('toJSON() / fromJSON()', () => {
    it('should emit every property with bytes as base64 and round-trip', () => {
      const t = createTransition();
      const json = t.toJSON();
      expect(json.$formatVersion).to.equal('0');
      if (json.$formatVersion !== '0') {
        throw new Error('expected a transition of version 0');
      }
      expect(json.dataContractId).to.equal(dataContractId);
      expect(json.documentTypeName).to.equal('privateContactRequest');
      expect(json.entries).to.deep.equal([
        Buffer.from(firstEntry).toString('base64'),
        Buffer.from(secondEntry).toString('base64'),
      ]);
      expect(json.actions).to.be.an('array').with.lengthOf(1);
      expect(json.valueBalance).to.equal(valueBalance.toString());
      expect(json.anchor).to.be.a('string').with.lengthOf(44);
      expect(json.bindingSignature).to.be.a('string').with.lengthOf(88);

      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromJSON(json);
      expect(Buffer.from(restored.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
    });
  });

  // Version 1 (protocol version 16) names the stores it appends to. No constructor builds
  // one, so the fixture is read from its object form.
  describe('version 1, appending to several stores', () => {
    const otherContractId = '8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu';
    const exchange = new Uint8Array(48).fill(3);

    function createForTargets() {
      return wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromObject({
        $formatVersion: '1',
        targets: [
          {
            dataContractId: new wasm.Identifier(otherContractId).toBytes(),
            documentTypeName: 'keyExchange',
            bucket: 201,
            entries: [exchange],
          },
          {
            dataContractId: new wasm.Identifier(dataContractId).toBytes(),
            documentTypeName: 'privateContactRequestV2',
            bucket: 9,
            entries: [firstEntry, secondEntry],
          },
        ],
        actions: [fakeOrchardAction().toObject()],
        valueBalance,
        anchor: ZERO_ANCHOR,
        proof: ZERO_PROOF,
        bindingSignature: ZERO_BINDING_SIG,
      });
    }

    it('should return every target in order with its own entries', () => {
      const { targets } = createForTargets();
      expect(targets).to.have.lengthOf(2);
      const [first, second] = targets;
      expect(first).to.be.an.instanceof(wasm.PrivateDocumentEntriesTarget);
      expect(first.dataContractId.toString()).to.equal(otherContractId);
      expect(first.documentTypeName).to.equal('keyExchange');
      expect(first.bucket).to.equal(201);
      expect(first.entries.map((entry: Uint8Array) => Buffer.from(entry)))
        .to.deep.equal([Buffer.from(exchange)]);
      expect(second.dataContractId.toString()).to.equal(dataContractId);
      expect(second.documentTypeName).to.equal('privateContactRequestV2');
      expect(second.bucket).to.equal(9);
      expect(second.entries.map((entry: Uint8Array) => Buffer.from(entry)))
        .to.deep.equal([Buffer.from(firstEntry), Buffer.from(secondEntry)]);
    });

    it('should emit the targets as an object with bytes as Uint8Array and round-trip', () => {
      const t = createForTargets();
      const obj = t.toObject();
      if (obj.$formatVersion !== '1') {
        throw new Error(`expected version 1, got ${obj.$formatVersion}`);
      }
      expect(obj).to.not.have.any.keys('dataContractId', 'documentTypeName', 'bucket', 'entries');
      expect(obj.targets).to.be.an('array').with.lengthOf(2);
      const [, second] = obj.targets;
      expect(second.dataContractId).to.be.instanceOf(Uint8Array);
      expect(second.dataContractId.length).to.equal(32);
      expect(second.documentTypeName).to.equal('privateContactRequestV2');
      expect(second.bucket).to.equal(9);
      expect(second.entries).to.be.an('array').with.lengthOf(2);
      expect(second.entries[0]).to.be.instanceOf(Uint8Array);
      expect(Buffer.from(second.entries[1])).to.deep.equal(Buffer.from(secondEntry));
      expect(obj.valueBalance).to.equal(valueBalance);

      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromObject(obj);
      expect(Buffer.from(restored.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
    });

    it('should emit the targets as JSON with bytes as base64 and round-trip', () => {
      const t = createForTargets();
      const json = t.toJSON();
      if (json.$formatVersion !== '1') {
        throw new Error(`expected version 1, got ${json.$formatVersion}`);
      }
      expect(json.targets).to.deep.equal([
        {
          dataContractId: otherContractId,
          documentTypeName: 'keyExchange',
          bucket: 201,
          entries: [Buffer.from(exchange).toString('base64')],
        },
        {
          dataContractId,
          documentTypeName: 'privateContactRequestV2',
          bucket: 9,
          entries: [
            Buffer.from(firstEntry).toString('base64'),
            Buffer.from(secondEntry).toString('base64'),
          ],
        },
      ]);
      expect(json.valueBalance).to.equal(valueBalance.toString());

      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromJSON(json);
      expect(Buffer.from(restored.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
    });

    it('should convert one target to an object and to JSON as the transition does', () => {
      const t = createForTargets();
      const [first, second] = t.targets;
      const obj = t.toObject();
      const json = t.toJSON();
      if (obj.$formatVersion !== '1' || json.$formatVersion !== '1') {
        throw new Error('expected version 1');
      }
      expect(first.toObject()).to.deep.equal(obj.targets[0]);
      expect(second.toJSON()).to.deep.equal(json.targets[1]);
      const restored = wasm.PrivateDocumentEntriesTarget.fromJSON(second.toJSON());
      expect(restored.toObject()).to.deep.equal(obj.targets[1]);
    });

    it('should round-trip through bytes', () => {
      const t = createForTargets();
      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromBytes(t.toBytes());
      expect(restored.toJSON()).to.deep.equal(t.toJSON());
    });
  });

  describe('toBytes() / fromBytes()', () => {
    it('should round-trip via bytes, base64 and hex', () => {
      const T = wasm.PrivateDocumentCreateFromShieldedPoolTransition;
      const t = createTransition();
      const bytes = t.toBytes();
      expect(Buffer.from(T.fromBytes(bytes).toBytes())).to.deep.equal(Buffer.from(bytes));
      expect(Buffer.from(T.fromBase64(t.toBase64()).toBytes())).to.deep.equal(Buffer.from(bytes));
      expect(Buffer.from(T.fromHex(t.toHex()).toBytes())).to.deep.equal(Buffer.from(bytes));
    });
  });

  describe('toStateTransition()', () => {
    it('should convert to the umbrella wrapper with type 29 and back, keeping the bytes', () => {
      const t = createTransition();
      const st = t.toStateTransition();
      expect(st.actionTypeNumber).to.equal(29);
      expect(Buffer.from(st.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
      const restored = wasm.PrivateDocumentCreateFromShieldedPoolTransition.fromStateTransition(st);
      expect(Buffer.from(restored.toBytes())).to.deep.equal(Buffer.from(t.toBytes()));
    });
  });
});
