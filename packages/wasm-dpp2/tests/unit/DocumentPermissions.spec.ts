/**
 * Verifies the `permissions` read model introduced with protocol version 16.
 *
 * A document type may name rules granting document actions to subjects
 * (`$contractOwner`, `$owner`, `$creator`, `$authenticated`, or a shared role
 * `@<name>` the contract declares in `config.roles`). What the JS layer offers
 * is discovery: which rules a type declares, and the roles a contract shares.
 * Deciding an action reads state, so only the platform does it.
 */
import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

let PlatformVersion: typeof wasm.PlatformVersion;

before(async () => {
  await initWasm();
  ({ PlatformVersion } = wasm);
});

const ownerId = 'CXH2kZCATjvDTnQAPVg28EgPg9WySUvwvnR5ZkmNqY5i';

const identifierProperty = (position: number) => ({
  type: 'array',
  byteArray: true,
  minItems: 32,
  maxItems: 32,
  contentMediaType: 'application/x.dash.dpp.identifier',
  position,
});

/** A member card anyone makes for themselves, which the `member` role finds. */
const memberRole = {
  $formatVersion: '0',
  documentType: 'member',
  findBy: { identityId: '$actorId' },
};

const editableBeforeLock = { notEqual: ['status', { const: 'locked' }] };

const schemas = {
  member: {
    type: 'object',
    documentsMutable: false,
    canBeDeleted: true,
    indices: [{ name: 'byIdentity', properties: [{ identityId: 'asc' }], unique: true }],
    properties: { identityId: identifierProperty(0) },
    required: ['identityId'],
    additionalProperties: false,
  },
  page: {
    type: 'object',
    documentsMutable: true,
    canBeDeleted: true,
    properties: {
      title: { type: 'string', maxLength: 64, position: 0 },
      text: { type: 'string', maxLength: 256, position: 1 },
      status: {
        type: 'string', enum: ['draft', 'locked'], maxLength: 8, position: 2,
      },
    },
    required: ['title', 'status'],
    additionalProperties: false,
    permissions: {
      membersCreate: { roles: '@member', actions: ['create'], fields: ['*'] },
      ownerEdits: {
        roles: '$owner',
        actions: ['replace'],
        fields: ['title', 'text'],
        when: editableBeforeLock,
      },
      ownerOrContractOwnerDeletes: {
        roles: ['$owner', '$contractOwner'],
        actions: ['delete'],
      },
    },
  },
  vault: {
    type: 'object',
    properties: { note: { type: 'string', maxLength: 16, position: 0 } },
    additionalProperties: false,
    permissions: {},
  },
};

/** The contract, with its shared roles, built as a version 16 network builds it. */
function buildContract() {
  const version = new PlatformVersion(16);
  const base = new wasm.DataContract({
    ownerId,
    identityNonce: BigInt(2),
    schemas: { member: schemas.member },
    definitions: null,
    fullValidation: false,
    platformVersion: version,
  });
  const json = base.toJSON(version);
  json.config = { ...json.config, $formatVersion: '3', roles: { member: memberRole } };
  json.documentSchemas = schemas;

  return wasm.DataContract.fromJSON(json, true, version);
}

describe('DataContract: permissions (v16)', () => {
  describe('documentTypePermissions()', () => {
    it('should list every rule in name order with its subjects, actions, fields and condition', () => {
      const contract = buildContract();

      expect(contract.documentTypePermissions('page')).to.deep.equal({
        rules: [
          {
            name: 'membersCreate',
            roles: ['@member'],
            actions: ['create'],
            fields: ['*'],
          },
          {
            name: 'ownerEdits',
            roles: ['$owner'],
            actions: ['replace'],
            fields: ['text', 'title'],
            when: editableBeforeLock,
          },
          {
            name: 'ownerOrContractOwnerDeletes',
            roles: ['$owner', '$contractOwner'],
            actions: ['delete'],
          },
        ],
        roles: ['member'],
      });
    });

    it('should tell a type granting nothing from a type declaring no permissions', () => {
      const contract = buildContract();

      // An empty object denies every action, creation included
      expect(contract.documentTypePermissions('vault')).to.deep.equal({ rules: [], roles: [] });
      // No keyword: the shortcut keywords and the owner's implicit rights decide
      expect(contract.documentTypePermissions('member')).to.equal(undefined);
    });

    it('should throw for an unknown document type', () => {
      const contract = buildContract();

      expect(() => contract.documentTypePermissions('doesNotExist')).to.throw(/not found/);
    });
  });

  describe('documentPermissions', () => {
    it('should key every type declaring permissions, the empty ones included', () => {
      const contract = buildContract();
      const byType = contract.documentPermissions;

      expect([...byType.keys()].sort()).to.deep.equal(['page', 'vault']);
      expect(byType.get('vault')).to.deep.equal({ rules: [], roles: [] });
    });
  });

  describe('a property named __proto__', () => {
    // An object literal would set the prototype; JSON.parse makes it an own key, as a
    // contract read from JSON holds it
    const protoContract = () => {
      const version = new PlatformVersion(16);
      const tagged = JSON.parse(`{
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [
          { "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true },
          { "name": "byProto", "properties": [{ "__proto__": "asc" }], "countable": "countable" }
        ],
        "properties": {
          "identityId": ${JSON.stringify(identifierProperty(0))},
          "__proto__": { "type": "string", "maxLength": 8, "position": 1 }
        },
        "required": ["identityId", "__proto__"],
        "additionalProperties": false,
        "permissions": {
          "anyoneCreates": {
            "roles": "$authenticated",
            "actions": ["create"],
            "fields": ["*"],
            "when": { "equal": [{ "countOf": ["member", { "__proto__": { "const": "x" } }] }, 0] }
          }
        }
      }`);
      const role = JSON.parse(`{
        "$formatVersion": "0",
        "documentType": "member",
        "findBy": { "identityId": "$actorId" },
        "where": { "__proto__": { "const": "x" } }
      }`);
      const base = new wasm.DataContract({
        ownerId,
        identityNonce: BigInt(2),
        schemas: { member: schemas.member },
        definitions: null,
        fullValidation: false,
        platformVersion: version,
      });
      const json = base.toJSON(version);
      json.config = { ...json.config, $formatVersion: '3', roles: { tagged: role } };
      json.documentSchemas = { member: tagged };
      return wasm.DataContract.fromJSON(json, false, version);
    };

    it('should keep it as an own key of a condition and of a role', () => {
      const contract = protoContract();

      const [rule] = contract.documentTypePermissions('member').rules;
      const filter = rule.when.equal[0].countOf[1];
      expect(Object.keys(filter)).to.deep.equal(['__proto__']);
      expect(Object.getOwnPropertyDescriptor(filter, '__proto__')?.value)
        .to.deep.equal({ const: 'x' });

      const { where } = contract.config.roles.tagged;
      expect(Object.keys(where)).to.deep.equal(['__proto__']);
      expect(Object.getOwnPropertyDescriptor(where, '__proto__')?.value)
        .to.deep.equal({ const: 'x' });
    });
  });

  describe('config.roles', () => {
    it('should read the shared roles as declared, with their format version', () => {
      const contract = buildContract();

      expect(contract.config.$formatVersion).to.equal('3');
      expect(contract.config.roles).to.deep.equal({ member: memberRole });
    });

    it('should leave roles out of a config declaring none', () => {
      const contract = new wasm.DataContract({
        ownerId,
        identityNonce: BigInt(2),
        schemas: { member: schemas.member },
        definitions: null,
        fullValidation: true,
        platformVersion: new PlatformVersion(16),
      });

      expect(contract.config.roles).to.equal(undefined);
    });
  });
});
