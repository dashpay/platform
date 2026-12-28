/**
 * A value written in JavaScript keeps its kind in Rust: a `bigint` is an
 * integer over the whole range a platform value holds, and a `Uint8Array` is
 * bytes. Consensus refuses a string where an integer is declared, and a list
 * of 64-bit integers where bytes are (code 10101).
 */
import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

let platformVersion: InstanceType<typeof wasm.PlatformVersion>;

before(async () => {
  await initWasm();
  platformVersion = new wasm.PlatformVersion(14);
});

const ownerId = 'CXH2kZCATjvDTnQAPVg28EgPg9WySUvwvnR5ZkmNqY5i';
const inviteeId = '9tSsCqKHTZ8ro16MydChSxgHBukFW36eMLJKKRtebJEn';

const MAX_U64 = 2n ** 64n - 1n;
const MIN_I64 = -(2n ** 63n);

const INTEGERS = {
  zero: 0n,
  small: 5n,
  negative: -5n,
  'past the safe range': 2n ** 53n + 1n,
  'the largest u64': MAX_U64,
  'the smallest i64': MIN_I64,
  'the largest u128': 2n ** 128n - 1n,
  'the smallest i128': -(2n ** 127n),
};

const BYTE_LENGTHS = [0, 3, 20, 32, 36, 64];

const bytesOf = (length: number) => new Uint8Array(length).map((_, index) => index + 1);

const schemas = {
  event: {
    type: 'object',
    properties: {
      title: { type: 'string', maxLength: 64, position: 0 },
      startsAt: { type: 'integer', minimum: 0, position: 1 },
      offset: { type: 'integer', position: 2 },
      digest: {
        type: 'array', byteArray: true, minItems: 32, maxItems: 32, position: 3,
      },
      token: {
        type: 'array', byteArray: true, minItems: 1, maxItems: 64, position: 4,
      },
      inviteeId: {
        type: 'array',
        byteArray: true,
        minItems: 32,
        maxItems: 32,
        contentMediaType: 'application/x.dash.dpp.identifier',
        position: 5,
      },
    },
    required: ['title', 'startsAt', 'offset', 'digest', 'token', 'inviteeId'],
    additionalProperties: false,
  },
};

const eventProperties = {
  title: 'Launch',
  startsAt: MAX_U64,
  offset: MIN_I64,
  digest: bytesOf(32),
  token: bytesOf(20),
  inviteeId,
};

function buildContract() {
  return new wasm.DataContract({
    ownerId,
    identityNonce: 2n,
    schemas,
    definitions: null,
    fullValidation: true,
    platformVersion,
  });
}

function buildDocument(properties: Record<string, unknown>, dataContractId: unknown = ownerId) {
  return new wasm.Document({
    properties,
    documentTypeName: 'event',
    dataContractId,
    ownerId,
    revision: 1n,
  });
}

/** The document as a query returns it: decoded from the bytes a node stores */
function fetchDocument(contract: InstanceType<typeof wasm.DataContract>) {
  const stored = buildDocument(eventProperties, contract.id).toBytes(contract, platformVersion);
  return wasm.Document.fromBytes(stored, contract, 'event', platformVersion);
}

describe('Document property kinds', () => {
  describe('integers', () => {
    Object.entries(INTEGERS).forEach(([name, integer]) => {
      it(`should keep ${name} given as a bigint`, () => {
        const properties = { top: integer, nested: { list: [integer] } };

        const document = buildDocument(properties);
        expect(document.properties).to.deep.equal(properties);

        document.properties = {};
        document.properties = properties;
        expect(document.properties).to.deep.equal(properties);
      });
    });

    it('should read a bigint as the integer a number gives', () => {
      expect(buildDocument({ startsAt: 5n }).properties)
        .to.deep.equal(buildDocument({ startsAt: 5 }).properties);
    });

    it('should keep the bigints of a Map', () => {
      expect(buildDocument({ map: new Map([[1n, 2n]]) }).properties)
        .to.deep.equal({ map: { 1: 2n } });
    });

    it('should refuse a bigint no platform value holds', () => {
      expect(() => buildDocument({ startsAt: 2n ** 128n })).to.throw('outside the range');
      expect(() => buildDocument({ startsAt: -(2n ** 127n) - 1n })).to.throw('outside the range');
    });

    it('should leave a string of digits a string', () => {
      expect(buildDocument({ title: '5' }).properties).to.deep.equal({ title: '5' });
    });
  });

  describe('bytes', () => {
    BYTE_LENGTHS.forEach((length) => {
      it(`should keep ${length} bytes given as a Uint8Array`, () => {
        const properties = { top: bytesOf(length), nested: { list: [bytesOf(length)] } };

        const document = buildDocument(properties);

        expect(document.properties).to.deep.equal(properties);
      });
    });
  });

  describe('other values', () => {
    it('should read an Identifier as base58 and a Date as its ISO string', () => {
      const document = buildDocument({
        inviteeId: new wasm.Identifier(inviteeId),
        title: new Date(0),
      });

      expect(document.properties).to.deep.equal({
        inviteeId,
        title: '1970-01-01T00:00:00.000Z',
      });
    });
  });

  describe('transitions', () => {
    it('should create a document with the integers and bytes it was built with', () => {
      const contract = buildContract();
      const document = buildDocument(eventProperties, contract.id);

      const transition = new wasm.DocumentCreateTransition({
        document,
        identityContractNonce: 1n,
      });

      expect(transition.data).to.deep.equal(eventProperties);
      // The bytes a node would store hold every value the schema declares
      expect(fetchDocument(contract).properties).to.deep.equal(eventProperties);
    });

    it('should replace a fetched document changed by spreading its properties', () => {
      const contract = buildContract();
      const document = fetchDocument(contract);

      document.revision = 2n;
      document.properties = { ...document.properties, title: 'Postponed' };

      const expected = { ...eventProperties, title: 'Postponed' };
      const transition = new wasm.DocumentReplaceTransition({
        document,
        identityContractNonce: 2n,
      });
      expect(transition.data).to.deep.equal(expected);

      const stored = document.toBytes(contract, platformVersion);
      const restored = wasm.Document.fromBytes(stored, contract, 'event', platformVersion);
      expect(restored.properties).to.deep.equal(expected);
    });

    it('should keep the kinds of data set on a create and a replace', () => {
      const document = buildDocument({});
      const create = new wasm.DocumentCreateTransition({ document, identityContractNonce: 1n });
      const replace = new wasm.DocumentReplaceTransition({ document, identityContractNonce: 1n });

      create.data = eventProperties;
      replace.data = eventProperties;

      expect(create.data).to.deep.equal(eventProperties);
      expect(replace.data).to.deep.equal(eventProperties);
    });
  });

  describe('toJSON()', () => {
    it('should write an integer past the safe range as a string', () => {
      const integers = {
        safe: BigInt(Number.MAX_SAFE_INTEGER),
        unsafe: BigInt(Number.MAX_SAFE_INTEGER) + 1n,
        negative: MIN_I64,
        wide: 2n ** 128n - 1n,
        nested: { list: [MAX_U64, 5n] },
      };

      expect(buildDocument(integers).toJSON(platformVersion)).to.deep.include({
        safe: Number.MAX_SAFE_INTEGER,
        unsafe: '9007199254740992',
        negative: '-9223372036854775808',
        wide: '340282366920938463463374607431768211455',
        nested: { list: ['18446744073709551615', 5] },
      });
    });

    it('should write a built document as the fetched one', () => {
      const contract = buildContract();
      const fetched = fetchDocument(contract).toJSON(platformVersion);
      const built = buildDocument(eventProperties, contract.id).toJSON(platformVersion);

      Object.keys(eventProperties).forEach((name) => {
        expect(built[name]).to.deep.equal(fetched[name]);
      });
      expect(fetched.startsAt).to.equal('18446744073709551615');
      expect(fetched.digest).to.equal(Buffer.from(bytesOf(32)).toString('base64'));
    });

    it('should write the large integers of a batch as strings', () => {
      const document = buildDocument({ startsAt: MAX_U64, offset: 5n });
      const create = new wasm.DocumentCreateTransition({ document, identityContractNonce: 1n });
      const batch = wasm.BatchTransition.fromBatchedTransitions(
        [new wasm.BatchedTransition(create.toDocumentTransition())],
        ownerId,
        0,
      );

      const [transition] = batch.toJSON().transitions as Record<string, unknown>[];
      expect(transition).to.deep.include({ startsAt: '18446744073709551615', offset: 5 });
    });

    it('should write the large index values of a poll as strings, also in a vote on it', () => {
      const poll = new wasm.VotePoll({
        contractId: ownerId,
        documentTypeName: 'event',
        indexName: 'byStart',
        indexValues: [MAX_U64, 5n, 'dash'],
      });
      const vote = new wasm.Vote(poll, wasm.ResourceVoteChoice.Abstain());
      const transition = new wasm.MasternodeVoteTransition({
        proTxHash: '11'.repeat(32),
        voterIdentityId: ownerId,
        vote,
        nonce: 1n,
      });

      const expected = ['18446744073709551615', 5, 'dash'];
      expect(poll.toJSON().indexValues).to.deep.equal(expected);
      expect(vote.toJSON().votePoll.indexValues).to.deep.equal(expected);
      expect(transition.toJSON().vote.votePoll.indexValues).to.deep.equal(expected);
    });

    it('should not write a large literal of a contract schema as a string', () => {
      const contract = new wasm.DataContract({
        ownerId,
        identityNonce: 2n,
        schemas: {
          event: {
            type: 'object',
            properties: { startsAt: { type: 'integer', maximum: 2n ** 60n, position: 0 } },
            additionalProperties: false,
          },
        },
        definitions: null,
        fullValidation: true,
        platformVersion,
      });
      const transition = new wasm.DataContractCreateTransition(contract, 1n, platformVersion);

      // As a string it would read back as another schema
      expect(() => transition.toJSON()).to.throw('JavaScript number');
    });
  });
});

describe('Values other wrappers read from JavaScript', () => {
  it('should take the bigint prices TokenPricingSchedule.SetPrices declares', () => {
    const prices = { 1: 1000n, 100: MAX_U64 };

    expect(wasm.TokenPricingSchedule.SetPrices(prices).value).to.deep.equal(prices);
    expect(wasm.TokenPricingSchedule.SetPrices({ 1: 1000 }).value).to.deep.equal({ 1: 1000n });
  });

  it('should refuse a price that is no unsigned 64-bit integer', () => {
    [-1n, 2n ** 64n, 1.5, '5'].forEach((price) => {
      expect(() => wasm.TokenPricingSchedule.SetPrices({ 1: price })).to.throw('must be an integer');
    });
  });

  it('should keep the kinds of the index values of a VotePoll', () => {
    const indexValues = ['dash', 5n, bytesOf(20)];
    const poll = new wasm.VotePoll({
      contractId: ownerId,
      documentTypeName: 'event',
      indexName: 'byTitle',
      indexValues,
    });
    expect(poll.toObject().indexValues).to.deep.equal(indexValues);

    poll.indexValues = [6n];
    expect(poll.toObject().indexValues).to.deep.equal([6n]);
  });
});
