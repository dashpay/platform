/**
 * Verifies `documentTypeAccess`, the read-only view of who may do what on any
 * document type: the declared rules of a type with `permissions`, the rules
 * the shortcut keywords of a type without them mean, the data keywords that
 * read the writer, and the type's moderator abilities. dpp derives all of it;
 * the binding marshals.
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

const memberRole = {
  $formatVersion: '0',
  documentType: 'member',
  findBy: { identityId: '$actorId' },
};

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
    properties: { text: { type: 'string', maxLength: 64, position: 0 } },
    required: ['text'],
    additionalProperties: false,
    permissions: {
      membersCreate: { roles: '@member', actions: ['create'], fields: ['*'] },
      ownerEdits: {
        roles: '$owner',
        actions: ['replace'],
        fields: ['text'],
        when: { notEqual: ['text', { const: 'locked' }] },
      },
    },
  },
  note: {
    type: 'object',
    documentsMutable: true,
    canBeDeleted: true,
    transferable: 1,
    tradeMode: 1,
    properties: {
      message: { type: 'string', maxLength: 64, position: 0 },
      recipientId: { ...identifierProperty(1), distinctFrom: '$ownerId' },
    },
    additionalProperties: false,
  },
  profile: {
    type: 'object',
    documentsMutable: false,
    canBeDeleted: true,
    indices: [{ name: 'byOwner', properties: [{ $ownerId: 'asc' }], unique: true }],
    properties: { name: { type: 'string', maxLength: 32, position: 0 } },
    additionalProperties: false,
  },
  post: {
    type: 'object',
    documentsMutable: true,
    canBeDeleted: true,
    ownerRefersTo: {
      type: 'deletableDocument',
      documentType: 'profile',
      findBy: { $ownerId: '.' },
    },
    properties: { text: { type: 'string', maxLength: 280, position: 0 } },
    required: ['text'],
    additionalProperties: false,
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

const noModeration = {
  delete: false,
  deleteKeepsRecord: false,
  deleteRefundsOwner: false,
  deleteKeepsFields: [],
  changeFields: [],
};

describe('DataContract: documentTypeAccess()', () => {
  it('should give a type with permissions its declared rules and the roles they name', () => {
    const contract = buildContract();

    expect(contract.documentTypeAccess('page', 16)).to.deep.equal({
      source: 'permissions',
      rules: [
        {
          name: 'membersCreate', roles: ['@member'], actions: ['create'], fields: ['*'],
        },
        {
          name: 'ownerEdits',
          roles: ['$owner'],
          actions: ['replace'],
          fields: ['text'],
          when: { notEqual: ['text', { const: 'locked' }] },
        },
      ],
      roles: [{ name: 'member', declaration: memberRole }],
      withoutRuleEquivalent: [],
      writerReads: [],
      moderatorAbilities: noModeration,
    });
  });

  it('should give a type without access keywords the owner\'s rules and list what reads the writer', () => {
    const contract = buildContract();
    const access = contract.documentTypeAccess('note', 16);

    expect(access.source).to.equal('shortcuts');
    expect(access.rules.map((rule) => [rule.name, rule.roles, rule.actions])).to.deep.equal([
      ['anyoneBuys', ['$authenticated'], ['purchase']],
      ['anyoneCreates', ['$authenticated'], ['create']],
      ['ownerDeletes', ['$owner'], ['delete']],
      ['ownerEdits', ['$owner'], ['replace']],
      ['ownerPrices', ['$owner'], ['update_price']],
      ['ownerTransfers', ['$owner'], ['transfer']],
    ]);
    expect(access.roles).to.deep.equal([]);
    expect(access.writerReads).to.deep.equal([{ keyword: 'distinctFrom', path: 'recipientId' }]);
  });

  it('should map an ownerRefersTo in membership form to a role named for it', () => {
    const contract = buildContract();
    const access = contract.documentTypeAccess('post', 16);

    expect(access.rules).to.deep.equal([
      {
        name: 'memberOwnerEdits',
        roles: ['@ownerRefersTo'],
        actions: ['replace'],
        fields: ['*'],
        when: { equal: ['$actorId', '$old.$ownerId'] },
      },
      {
        name: 'membersCreate', roles: ['@ownerRefersTo'], actions: ['create'], fields: ['*'],
      },
      { name: 'ownerDeletes', roles: ['$owner'], actions: ['delete'] },
    ]);
    expect(access.roles).to.deep.equal([{
      name: 'ownerRefersTo',
      declaration: { $formatVersion: '0', documentType: 'profile', findBy: { $ownerId: '$actorId' } },
      standsFor: 'ownerRefersTo',
    }]);
    expect(access.withoutRuleEquivalent).to.deep.equal([]);
  });

  it('should derive no role at a protocol version without document permissions', () => {
    const contract = buildContract();
    const access = contract.documentTypeAccess('post', 15);

    expect(access.roles).to.deep.equal([]);
    expect(access.withoutRuleEquivalent).to.have.length(1);
    expect(access.withoutRuleEquivalent[0].keyword).to.equal('ownerRefersTo');
    expect(access.withoutRuleEquivalent[0].reason).to.match(/protocol version 15/);
  });

  it('should throw the protocol error for an unknown document type', () => {
    const contract = buildContract();

    try {
      contract.documentTypeAccess('doesNotExist');
      expect.fail('expected to throw');
    } catch (e) {
      expect(e).to.be.instanceOf(wasm.WasmDppError);
      expect(e.message).to.match(/document type not found/);
      expect(e.name).to.equal('Protocol');
      // DocumentTypeNotFound, as dpp reports it
      expect(e.code).to.equal(10232);
    }
  });
});
