/**
 * `documentCreateCost`: what creating a document of a type costs, computed by
 * Drive from the contract alone (no connection). The Drive test
 * `should_price_what_drive_charges` holds the storage to what Drive charges;
 * this checks the binding, its options and the shape JS receives.
 */
import { expect } from './helpers/chai.ts';
import type { DocumentCreateCost, DocumentCreateCostOptions } from '../../dist/sdk.js';
import init, * as sdk from '../../dist/sdk.compressed.js';

const ownerId = '11111111111111111111111111111111';

const schemas = {
  note: {
    type: 'object',
    documentsMutable: true,
    canBeDeleted: true,
    properties: {
      tag: { type: 'string', maxLength: 20, position: 0 },
      text: { type: 'string', maxLength: 60, position: 1 },
      mood: { type: 'string', maxLength: 10, position: 2 },
      hint: { type: 'string', maxLength: 40, position: 3 },
    },
    indices: [
      { name: 'byTag', properties: [{ tag: 'asc' }] },
      { name: 'byTagText', properties: [{ tag: 'asc' }, { text: 'asc' }] },
    ],
    transient: ['hint'],
    required: ['tag', 'text', 'hint'],
    additionalProperties: false,
    actionFees: { pricing: 'fixed', create: { owner: 1000, moderators: 500 } },
  },
  /** Its one text is matched against a pattern. */
  label: {
    type: 'object',
    properties: {
      name: { type: 'string', pattern: '^[a-z]*$', maxLength: 60, position: 0 },
    },
    required: ['name'],
    additionalProperties: false,
  },
  /** Kept for a day. */
  memo: {
    type: 'object',
    ttl: 86400,
    documentsMutable: true,
    properties: {
      text: { type: 'string', maxLength: 60, position: 0 },
    },
    indices: [{ name: 'byText', properties: [{ text: 'asc' }] }],
    required: ['$createdAt', 'text'],
    additionalProperties: false,
  },
};

describe('documentCreateCost()', () => {
  let contract: sdk.DataContract;

  before(async () => {
    await init();
    contract = new sdk.DataContract({
      ownerId,
      identityNonce: BigInt(1),
      schemas,
      // Built to be used, not judged: the SDK's bundle makes no full validation of a contract at
      // protocol versions 1 to 14, and refuses a request for one there
      fullValidation: false,
      platformVersion: new sdk.PlatformVersion(14),
    });
  });

  function cost(options?: unknown, documentType = 'note', platformVersion = 14): DocumentCreateCost {
    return sdk.documentCreateCost(
      contract,
      documentType,
      options as DocumentCreateCostOptions,
      new sdk.PlatformVersion(platformVersion),
    );
  }

  it('should price a document of middle sizes in credits, as numbers', () => {
    const result = cost();
    expect(result.documentType).to.equal('note');
    expect(result.creditsPerDash).to.equal(100_000_000_000);
    expect(result.storage.bytes.newValues).to.be.a('number');
    expect(result.storage.credits.newValues).to.equal(
      result.storage.bytes.newValues * result.creditsPerByte,
    );
    // A later document with the same tag adds less.
    expect(result.storage.bytes.knownValues).to.be.lessThan(result.storage.bytes.newValues);
    const tag = result.fields.find((f) => f.path === 'tag');
    expect(tag).to.include({ kind: 'string', optional: false, present: true, length: 10, maxLength: 20 });
  });

  it('should split the storage into what indexes share and what each adds', () => {
    const byTag = cost().indexes.find((i) => i.name === 'byTag');
    expect(byTag?.sharedWith).to.deep.equal(['byTagText']);
    expect(byTag?.sharedBytes.newValues).to.be.greaterThan(0);
    expect(byTag?.ownBytes.newValues).to.be.greaterThan(0);
  });

  it('should grow with a longer value and shrink without an optional one', () => {
    const middle = cost().storage.bytes.newValues;
    const longer = cost({ fields: { text: { length: 60 } } }).storage.bytes.newValues;
    const without = cost({ fields: { mood: { present: false } } });
    expect(longer).to.be.greaterThan(middle);
    expect(without.storage.bytes.newValues).to.be.lessThan(middle);
    expect(without.fields.find((f) => f.path === 'mood')).to.include({ present: false });
  });

  it('should add the action fee and itemize the processing', () => {
    const result = cost();
    expect(result.contractCharges[0]).to.deep.include({
      kind: 'actionFee',
      charged: { owner: 1000, moderators: 500 },
    });
    expect(result.totalCredits.newValues).to.equal(
      result.storage.credits.newValues + result.processingCredits.newValues + 1500,
    );
    const signature = result.processing.find((p) => p.code === 'signature');
    expect(signature).to.deep.include({ exact: true, credits: { newValues: 15000, knownValues: 15000 } });
    const bls = cost({ signatureKeyType: 'BLS12_381' }).processing.find((p) => p.code === 'signature');
    expect(bls?.credits.newValues).to.equal(300000);
    expect(result.refund.sameEpoch.newValues).to.be.lessThan(result.storage.credits.newValues);
  });

  it('should price a document with a ttl by its lifetime, with no refund', () => {
    const memo = cost(undefined, 'memo');
    expect(memo.creditsPerByte).to.be.lessThan(cost().creditsPerByte);
    expect(memo.refund.sameEpoch.newValues).to.equal(0);
    expect(memo.processing.map((p) => p.code)).to.include('ttlCleanup');
  });

  it('should expose the archive fee and include it in both totals when enabled', () => {
    expect(cost(undefined, 'note', 15).archiveCredits).to.equal(0);

    const result = cost(undefined, 'note', 16);
    expect(result.archiveCredits).to.be.greaterThan(0);
    for (const scenario of ['newValues', 'knownValues'] as const) {
      expect(result.totalCredits[scenario]).to.equal(
        result.storage.credits[scenario] + result.processingCredits[scenario]
          + 1500 + (result.archiveCredits ?? 0),
      );
    }
    expect(cost({ signatureKeyType: 'BIP13_SCRIPT_HASH' }, 'note', 16).archiveCredits).to.equal(undefined);
  });

  it('should price the hash of the signed bytes from protocol version 16', () => {
    expect(cost(undefined, 'note', 15).processing.map((p) => p.code)).to.not.include('signedBytesHash');
    const hash = cost(undefined, 'note', 16).processing.find((p) => p.code === 'signedBytesHash');
    expect(hash?.exact).to.equal(true);
    expect((hash?.credits.newValues ?? 0) % 5000).to.equal(100);
    expect(hash?.credits.knownValues).to.equal(hash?.credits.newValues);
  });

  it('should price matching a text against a pattern from protocol version 16', () => {
    const matching = (length: number, platformVersion: number) => (
      cost({ fields: { name: { length } } }, 'label', platformVersion)
        .processing.find((p) => p.code === 'patternMatching')
    );
    expect(matching(10, 15)).to.equal(undefined);
    // 132 credits a byte against this pattern, the end of the text counted as one
    expect(matching(10, 16)).to.deep.include({
      exact: true,
      credits: { newValues: 11 * 132, knownValues: 11 * 132 },
    });
    expect(matching(20, 16)?.credits.newValues).to.equal(21 * 132);
    expect(cost(undefined, 'note', 16).processing.map((p) => p.code)).to.not.include('patternMatching');
  });

  it('should include transient field bytes in the archive fee', () => {
    const short = cost({ fields: { hint: { length: 10 } } }, 'note', 16);
    const long = cost({ fields: { hint: { length: 20 } } }, 'note', 16);
    expect(long.documentBytes).to.equal(short.documentBytes);
    expect(long.storage.bytes).to.deep.equal(short.storage.bytes);
    expect(long.archiveCredits).to.equal((short.archiveCredits ?? 0) + 10 * 6_750);
  });

  it('should refuse an unknown field or option', () => {
    expect(() => cost({ fields: { nope: { length: 1 } } })).to.throw(/nope/);
    expect(() => cost({ existingDocs: 5 })).to.throw(/existingDocs/);
    expect(() => cost({ fields: { text: { size: 5 } } })).to.throw(/size/);
  });
});
