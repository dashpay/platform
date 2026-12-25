import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';
import contractFixtureV0 from './fixtures/data-contract-v0-crypto-card-game.ts';
import contractFixtureV1 from './fixtures/data-contract-v1-with-docs-tokens-groups.ts';

// Platform version constants
const PLATFORM_VERSION_CONTRACT_V0 = 1;
const PLATFORM_VERSION_CONTRACT_V1 = 9; // V1 contracts introduced in Platform v9
// The first protocol version whose full validation of a contract this bundle makes. Through
// protocol version 14 full validation holds a document type's schema to JSON Schema, which
// only a node is built with (dpp's `legacy-schema-validation`): the fixtures below, contracts
// of protocol versions 1 and 9, are loaded without it, to be read.
const FIRST_VALIDATED_PLATFORM_VERSION = 15;

const validationOwnerId = '11111111111111111111111111111111';

/** One document type, valid at every protocol version, with `extra` among its keywords. */
function noteSchemas(extra: Record<string, unknown> = {}) {
  return {
    note: {
      type: 'object',
      properties: { message: { type: 'string', maxLength: 16, position: 0 } },
      required: ['message'],
      additionalProperties: false,
      ...extra,
    },
  };
}

function noteContract(platformVersion: number, fullValidation: boolean, extra = {}) {
  return new sdk.DataContract({
    ownerId: validationOwnerId,
    identityNonce: BigInt(1),
    schemas: noteSchemas(extra),
    fullValidation,
    platformVersion: new sdk.PlatformVersion(platformVersion),
  });
}

describe('DataContract', () => {
  before(async () => {
    await init();
  });

  describe('full validation', () => {
    it('should refuse to validate a contract through protocol version 14', () => {
      expect(() => noteContract(14, true)).to.throw(/legacy-schema-validation/);
      expect(() => sdk.DataContract.fromJSON(
        contractFixtureV0,
        true,
        PLATFORM_VERSION_CONTRACT_V0,
      )).to.throw(/legacy-schema-validation/);
      expect(() => sdk.DataContract.fromJSON(
        contractFixtureV1,
        true,
        PLATFORM_VERSION_CONTRACT_V1,
      )).to.throw(/legacy-schema-validation/);
    });

    it('should build a contract through protocol version 14 without validating it', () => {
      const contract = noteContract(14, false);
      expect(contract.id).to.be.ok();
      contract.free();
    });

    it('should validate a contract from protocol version 15', () => {
      const contract = noteContract(FIRST_VALIDATED_PLATFORM_VERSION, true);
      expect(contract.id).to.be.ok();
      contract.free();

      // A bound that is no number, which the parser reads past and full validation refuses
      expect(() => noteContract(FIRST_VALIDATED_PLATFORM_VERSION, true, { minProperties: 'one' }))
        .to.throw();
    });
  });

  describe('fromJSON()', () => {
    describe('V0 contract creation', () => {
      it('should create a V0 contract and expose id', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );

        expect(contract).to.be.ok();
        expect(contract.id.toBase58()).to.equal(contractFixtureV0.id);
        contract.free();
      });

      it('should create a V0 contract with correct ownerId', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.ownerId).to.equal(contractFixtureV0.ownerId);
        contract.free();
      });

      it('should create a V0 contract with correct version', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.version).to.equal(contractFixtureV0.version);
        contract.free();
      });

      it('should create a V0 contract with correct format version', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.$formatVersion).to.equal(contractFixtureV0.$formatVersion);
        contract.free();
      });

      it('should create a V0 contract with correct config', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.config).to.deep.equal(contractFixtureV0.config);
        contract.free();
      });

      it('should create a V0 contract with correct document schemas', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.documentSchemas).to.deep.equal(contractFixtureV0.documentSchemas);
        contract.free();
      });

      it('should create a V0 contract with card document schema', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.documentSchemas.card).to.exist();
        expect(roundTripped.documentSchemas.card.properties.name).to.exist();
        contract.free();
      });

      it('should create a V0 contract with correct rarity enum', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.documentSchemas.card.properties.rarity.enum)
          .to.deep.equal(['common', 'uncommon', 'rare', 'legendary']);
        contract.free();
      });

      it('should create a V0 contract with correct indices', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTripped.documentSchemas.card.indices).to.have.length(2);
        contract.free();
      });
    });

    describe('V1 contract creation', () => {
      it('should create a V1 contract and expose id', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );

        expect(contract).to.be.ok();
        expect(contract.id.toBase58()).to.equal(contractFixtureV1.id);
        contract.free();
      });

      it('should create a V1 contract with correct ownerId', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.ownerId).to.equal(contractFixtureV1.ownerId);
        contract.free();
      });

      it('should create a V1 contract with correct version', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.version).to.equal(contractFixtureV1.version);
        contract.free();
      });

      it('should create a V1 contract with correct format version', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.$formatVersion).to.equal(contractFixtureV1.$formatVersion);
        contract.free();
      });

      it('should create a V1 contract with sizedIntegerTypes enabled', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.config.sizedIntegerTypes).to.be.true();
        contract.free();
      });

      it('should create a V1 contract with correct document schemas', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.documentSchemas).to.deep.equal(contractFixtureV1.documentSchemas);
        contract.free();
      });

      it('should create a V1 contract with tokens', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.tokens).to.exist();
        expect(roundTripped.tokens['0']).to.exist();
        contract.free();
      });

      it('should create a V1 contract with correct token baseSupply', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.tokens['0'].baseSupply).to.equal(100);
        contract.free();
      });

      it('should create a V1 contract with correct token decimals', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.tokens['0'].conventions.decimals).to.equal(0);
        contract.free();
      });

      it('should create a V1 contract with groups', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.groups).to.exist();
        expect(roundTripped.groups['0']).to.exist();
        contract.free();
      });

      it('should create a V1 contract with correct group requiredPower', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.groups['0'].requiredPower).to.equal(2);
        contract.free();
      });

      it('should create a V1 contract with correct keywords', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTripped.keywords).to.deep.equal(contractFixtureV1.keywords);
        contract.free();
      });
    });

    describe('document-only contracts', () => {
      it('should create a contract with only document schemas (no tokens)', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);

        expect(roundTripped.documentSchemas.card).to.exist();
        expect(roundTripped.tokens).to.equal(undefined);

        contract.free();
      });
    });

    describe('token-only contracts', () => {
      it('should create a contract with only tokens (no documents)', () => {
        const contractWithOnlyTokens = {
          ...contractFixtureV1,
          documentSchemas: {},
        };

        const contract = sdk.DataContract.fromJSON(
          contractWithOnlyTokens,
          true,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);

        expect(roundTripped.documentSchemas).to.deep.equal({});

        contract.free();
      });
    });

    describe('version compatibility', () => {
      it('should fail to create a V1 contract with V0 platform version', () => {
        expect(() => {
          sdk.DataContract.fromJSON(
            contractFixtureV1,
            false,
            PLATFORM_VERSION_CONTRACT_V0,
          );
        }).to.throw(/dpp unknown version.*known versions.*\[0\].*received.*1/);
      });
    });

    describe('input validation', () => {
      it('should throw for null input', () => {
        expect(() => {
          sdk.DataContract.fromJSON(null, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });

      it('should throw for empty object input', () => {
        expect(() => {
          sdk.DataContract.fromJSON({}, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });

      it('should throw for object with only invalid id', () => {
        expect(() => {
          sdk.DataContract.fromJSON({ id: 'invalid' }, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });
    });
  });

  describe('fromValue()', () => {
    describe('input validation', () => {
      it('should reject invalid Base58 ID', () => {
        expect(() => {
          sdk.DataContract.fromValue({
            ...contractFixtureV0,
            id: 'invalid-not-base58!',
          }, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });

      it('should reject negative version number', () => {
        expect(() => {
          sdk.DataContract.fromValue({
            ...contractFixtureV0,
            version: -1,
          }, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });

      it('should reject invalid ownerId', () => {
        expect(() => {
          sdk.DataContract.fromValue({
            ...contractFixtureV0,
            ownerId: 'not-a-valid-id',
          }, false, PLATFORM_VERSION_CONTRACT_V0);
        }).to.throw();
      });

      it('should require at least one document type or token', () => {
        const contractWithEmptySchemas = {
          $formatVersion: '0',
          id: contractFixtureV0.id,
          ownerId: contractFixtureV0.ownerId,
          version: 1,
          config: contractFixtureV0.config,
          documentSchemas: {},
        };

        expect(() => {
          sdk.DataContract.fromJSON(
            contractWithEmptySchemas,
            true,
            PLATFORM_VERSION_CONTRACT_V0,
          );
        }).to.throw(/must have at least one document type or token defined/);
      });
    });
  });

  describe('toJSON()', () => {
    describe('V0 contract round-trip', () => {
      it('should preserve all data through JSON round-trip', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V0);

        const contract2 = sdk.DataContract.fromJSON(
          roundTripped,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const roundTripped2 = contract2.toJSON(PLATFORM_VERSION_CONTRACT_V0);

        expect(roundTripped2).to.deep.equal(roundTripped);

        contract.free();
        contract2.free();
      });
    });

    describe('V1 contract round-trip', () => {
      it('should preserve all data through JSON round-trip', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped = contract.toJSON(PLATFORM_VERSION_CONTRACT_V1);

        const contract2 = sdk.DataContract.fromJSON(
          roundTripped,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const roundTripped2 = contract2.toJSON(PLATFORM_VERSION_CONTRACT_V1);

        expect(roundTripped2).to.deep.equal(roundTripped);

        contract.free();
        contract2.free();
      });
    });
  });

  describe('toObject()', () => {
    describe('V0 contract', () => {
      it('should serialize with Identifier objects for id and ownerId', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const obj = contract.toObject(PLATFORM_VERSION_CONTRACT_V0);

        expect(obj.$formatVersion).to.equal(contractFixtureV0.$formatVersion);
        // id and ownerId should be Identifier wasm objects
        expect(obj.id).to.exist();
        expect(obj.ownerId).to.exist();
        expect(obj.version).to.equal(contractFixtureV0.version);
        expect(obj.documentSchemas).to.exist();

        contract.free();
      });

      it('should round-trip through toObject/fromObject', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV0,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );
        const obj = contract.toObject(PLATFORM_VERSION_CONTRACT_V0);
        const restored = sdk.DataContract.fromObject(
          obj,
          false,
          PLATFORM_VERSION_CONTRACT_V0,
        );

        expect(restored.id.toBase58()).to.equal(contractFixtureV0.id);
        expect(restored.version).to.equal(contractFixtureV0.version);

        const roundTrippedJson = restored.toJSON(PLATFORM_VERSION_CONTRACT_V0);
        expect(roundTrippedJson.documentSchemas).to.deep.equal(contractFixtureV0.documentSchemas);

        contract.free();
        restored.free();
      });
    });

    describe('V1 contract', () => {
      it('should round-trip V1 contract through toObject/fromObject', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const obj = contract.toObject(PLATFORM_VERSION_CONTRACT_V1);
        const restored = sdk.DataContract.fromObject(
          obj,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );

        expect(restored.id.toBase58()).to.equal(contractFixtureV1.id);
        expect(restored.version).to.equal(contractFixtureV1.version);

        const roundTrippedJson = restored.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTrippedJson.documentSchemas).to.deep.equal(contractFixtureV1.documentSchemas);

        contract.free();
        restored.free();
      });

      it('should preserve tokens through Object round-trip', () => {
        const contract = sdk.DataContract.fromJSON(
          contractFixtureV1,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );
        const obj = contract.toObject(PLATFORM_VERSION_CONTRACT_V1);
        const restored = sdk.DataContract.fromObject(
          obj,
          false,
          PLATFORM_VERSION_CONTRACT_V1,
        );

        const roundTrippedJson = restored.toJSON(PLATFORM_VERSION_CONTRACT_V1);
        expect(roundTrippedJson.tokens).to.exist();
        expect(roundTrippedJson.tokens['0'].baseSupply).to.equal(100);

        contract.free();
        restored.free();
      });
    });
  });

  describe('free()', () => {
    it('should handle memory management properly with multiple contracts', () => {
      const contract1 = sdk.DataContract.fromJSON(
        contractFixtureV0,
        false,
        PLATFORM_VERSION_CONTRACT_V0,
      );
      const contract2 = sdk.DataContract.fromJSON(
        contractFixtureV1,
        false,
        PLATFORM_VERSION_CONTRACT_V1,
      );

      expect(contract1.id.toBase58()).to.equal(contractFixtureV0.id);
      expect(contract2.id.toBase58()).to.equal(contractFixtureV1.id);

      contract1.free();
      contract2.free();
    });
  });

  /**
   * The `refersTo` surface is implemented in wasm-dpp2 and reaches this
   * package through `pub use wasm_dpp2::*`. Behaviour is covered by
   * wasm-dpp2's own suite; what this pins is the re-export, so that
   * narrowing it fails loudly here rather than silently in a consumer.
   */
  describe('document reference metadata re-export', () => {
    it('should expose the refersTo accessors on DataContract', () => {
      const contract = sdk.DataContract.fromJSON(
        contractFixtureV1,
        false,
        PLATFORM_VERSION_CONTRACT_V1,
      );

      expect(contract.documentTypeReferences).to.be.a('function');
      expect(contract.documentReferences).to.be.instanceOf(Map);

      contract.free();
    });

    it('should expose the reference consensus error codes', () => {
      expect(sdk.DocumentReferenceErrorCode.ReferencedEntityNotFound).to.equal(40120);
      expect(sdk.DocumentReferenceErrorCode.ReferencedKeyIdPropertyInvalid).to.equal(40125);
    });
  });

  /**
   * Same arrangement for the `immutable` surface
   * (protocol version 14): behaviour lives in wasm-dpp2's suite, this pins
   * the re-export.
   */
  describe('immutable properties metadata re-export', () => {
    it('should expose the immutability accessors on DataContract', () => {
      const contract = sdk.DataContract.fromJSON(
        contractFixtureV1,
        false,
        PLATFORM_VERSION_CONTRACT_V1,
      );

      expect(contract.documentTypeImmutableProperties).to.be.a('function');
      expect(contract.documentImmutableProperties).to.be.instanceOf(Map);

      contract.free();
    });

    it('should expose the immutable-property consensus error code', () => {
      expect(sdk.DocumentImmutabilityErrorCode.DocumentImmutablePropertyChanged).to.equal(40128);
    });
  });
});
