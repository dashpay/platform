const crypto = require('crypto');

const {
  DashPlatformProtocol,
  JsonSchemaError,
} = require('@dashevo/wasm-dpp');
const generateRandomIdentifier = require('@dashevo/wasm-dpp/lib/test/utils/generateRandomIdentifierAsync');

const { expect } = require('chai');
const keyExchangeContractDocumentsSchema = require('../../schema/v1/key-exchange-contract-documents.json');

const expectJsonSchemaError = (validationResult, errorCount = 1) => {
  const errors = validationResult.getErrors();
  expect(errors)
    .to
    .have
    .length(errorCount);

  const error = validationResult.getErrors()[0];
  expect(error)
    .to
    .be
    .instanceof(JsonSchemaError);

  return error;
};

describe('Key Exchange Contract', () => {
  let dpp;
  let dataContract;
  let identityId;

  beforeEach(async () => {
    dpp = new DashPlatformProtocol(
      { generate: () => crypto.randomBytes(32) },
    );

    identityId = await generateRandomIdentifier();

    dataContract = dpp.dataContract.create(
      identityId,
      BigInt(1),
      keyExchangeContractDocumentsSchema,
    );
  });

  const validate = (raw) => {
    const document = dpp.document.create(dataContract, identityId, 'keyExchange', raw);
    return document.validate(dpp.protocolVersion);
  };

  const rawKeyExchange = async () => ({
    toUserId: await generateRandomIdentifier(),
    recipientKeyIndex: 3,
    kemCiphertext: crypto.randomBytes(1137),
    senderRecovery: crypto.randomBytes(60),
  });

  it('should have a valid contract definition', async () => {
    expect(() => dpp.dataContract.create(
      identityId,
      BigInt(1),
      keyExchangeContractDocumentsSchema,
    ))
      .to
      .not
      .throw();
  });

  it('should have one document type', () => {
    expect(Object.keys(keyExchangeContractDocumentsSchema)).to.deep.equal(['keyExchange']);
  });

  describe('keyExchange', () => {
    it('should be valid', async () => {
      expect(validate(await rawKeyExchange()).isValid()).to.be.true();
    });

    ['toUserId', 'recipientKeyIndex', 'kemCiphertext', 'senderRecovery'].forEach((property) => {
      it(`should require ${property}`, async () => {
        const raw = await rawKeyExchange();
        delete raw[property];

        const error = expectJsonSchemaError(validate(raw));

        expect(error.keyword).to.equal('required');
        expect(error.params.missingProperty).to.equal(property);
      });
    });

    it('should not have additional properties', async () => {
      const raw = await rawKeyExchange();
      raw.senderKeyIndex = 1;

      const error = expectJsonSchemaError(validate(raw));

      expect(error.keyword).to.equal('additionalProperties');
      expect(error.params.additionalProperties).to.deep.equal(['senderKeyIndex']);
    });

    [31, 33].forEach((length) => {
      it(`should refuse a toUserId of ${length} bytes`, async () => {
        const raw = await rawKeyExchange();
        raw.toUserId = crypto.randomBytes(length);

        // An identifier property is converted when the document is created, so
        // a value that is not 32 bytes throws there and never reaches the
        // schema validation.
        let error;
        try {
          dpp.document.create(dataContract, identityId, 'keyExchange', raw);
        } catch (e) {
          error = e;
        }

        expect(error).to.exist();
        expect(String(error)).to.contain('not 32 bytes long');
      });
    });

    [
      ['kemCiphertext', 1137],
      ['senderRecovery', 60],
    ].forEach(([property, length]) => {
      it(`should refuse a ${property} shorter than ${length} bytes`, async () => {
        const raw = await rawKeyExchange();
        raw[property] = crypto.randomBytes(length - 1);

        const error = expectJsonSchemaError(validate(raw));

        expect(error.keyword).to.equal('minItems');
      });

      it(`should refuse a ${property} longer than ${length} bytes`, async () => {
        const raw = await rawKeyExchange();
        raw[property] = crypto.randomBytes(length + 1);

        const error = expectJsonSchemaError(validate(raw));

        expect(error.keyword).to.equal('maxItems');
      });
    });

    it('should refuse a recipientKeyIndex below 0', async () => {
      const raw = await rawKeyExchange();
      raw.recipientKeyIndex = -1;

      const error = expectJsonSchemaError(validate(raw));

      expect(error.keyword).to.equal('minimum');
    });

    it('should refuse a recipientKeyIndex above the largest key id', async () => {
      const raw = await rawKeyExchange();
      raw.recipientKeyIndex = 4294967296;

      const error = expectJsonSchemaError(validate(raw));

      expect(error.keyword).to.equal('maximum');
    });
  });
});
