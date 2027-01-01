/**
 * The contracts screens: the app-side helpers (ids between base58 and hex,
 * the contract JSON reader, the quick token template), and the flows the
 * reference apps have: a fetched contract joins My contracts and opens its
 * details, the keyword search, the document query rows, and the arguments
 * the update and register forms pass.
 *
 * @format
 */

import {
  allByTestId,
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import {
  base58ToHex,
  forgetAllContracts,
  hexToBase58,
  idAsBase58,
  idAsHex,
  loadedContract,
  quickTokenSchemas,
  readContract,
  rememberContract,
} from '../src/screens/contracts/model';

const DPNS = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const CONTRACT = JSON.stringify({
  id: DPNS,
  ownerId: '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF',
  version: 2,
  keywords: ['names'],
  documentSchemas: {
    domain: {
      type: 'object',
      documentsMutable: false,
      properties: {
        label: { type: 'string', maxLength: 63 },
        records: { type: 'object' },
      },
      required: ['label'],
      indices: [
        {
          name: 'parentNameAndLabel',
          unique: true,
          properties: [
            { normalizedParentDomainName: 'asc' },
            { normalizedLabel: 'asc' },
          ],
        },
      ],
    },
  },
  groups: { '0': { members: { [DPNS]: 1 }, required_power: 1 } },
});

describe('ids, contract JSON and the quick token template', () => {
  test('should convert base58 and hex both ways, leading zero bytes included', () => {
    expect(hexToBase58('61')).toBe('2g');
    expect(hexToBase58('68656c6c6f20776f726c64')).toBe('StV1DL6CwTryKyV');
    expect(base58ToHex('StV1DL6CwTryKyV')).toBe('68656c6c6f20776f726c64');
    expect(hexToBase58('00'.repeat(32))).toBe('1'.repeat(32));
    expect(base58ToHex('1'.repeat(32))).toBe('00'.repeat(32));
    const hex = base58ToHex(DPNS);
    expect(hex).toMatch(/^[0-9a-f]{64}$/);
    expect(hexToBase58(hex as string)).toBe(DPNS);
    expect(base58ToHex('0OIl')).toBeNull();
    expect(hexToBase58('abc')).toBeNull();
  });

  test('should take an id field in either form, and pass anything else as typed', () => {
    const hex = base58ToHex(DPNS) as string;
    expect(idAsHex(DPNS)).toBe(hex);
    expect(idAsHex(hex)).toBe(hex);
    expect(idAsBase58(hex)).toBe(DPNS);
    expect(idAsBase58(DPNS)).toBe(DPNS);
    expect(idAsHex('not an id!')).toBe('not an id!');
  });

  test('should read document types, properties, indices and groups from a contract', () => {
    const view = readContract(CONTRACT);
    expect(view.id).toBe(DPNS);
    expect(view.version).toBe(2);
    expect(view.keywords).toStrictEqual(['names']);
    const [domain] = view.documentTypes;
    expect(domain.name).toBe('domain');
    expect(domain.properties.map(p => [p.name, p.required])).toStrictEqual([
      ['label', true],
      ['records', false],
    ]);
    expect(domain.indices).toStrictEqual([
      {
        name: 'parentNameAndLabel',
        unique: true,
        properties: ['normalizedParentDomainName', 'normalizedLabel'],
      },
    ]);
    expect(domain.flags).toStrictEqual([
      { name: 'documentsMutable', value: false },
    ]);
    expect(view.groups).toStrictEqual([
      { position: '0', members: [{ id: DPNS, power: 1 }], requiredPower: 1 },
    ]);
    expect(readContract('not json').documentTypes).toStrictEqual([]);
  });

  test('should keep every supply digit and the format tags in the quick token template', () => {
    const schemas = quickTokenSchemas({
      singular: 'coin',
      plural: 'coins',
      shouldCapitalize: true,
      decimals: 8,
      baseSupply: '18446744073709551615',
      maxSupply: '',
    });
    expect(schemas).toContain('"baseSupply":18446744073709551615');
    expect(schemas).not.toContain('maxSupply');
    expect(JSON.parse(schemas)).toStrictEqual({
      '0': {
        $formatVersion: '0',
        conventions: {
          $formatVersion: '0',
          decimals: 8,
          localizations: {
            en: {
              $formatVersion: '0',
              shouldCapitalize: true,
              singularForm: 'coin',
              pluralForm: 'coins',
            },
          },
        },
        baseSupply: 18446744073709551615,
      },
    });
  });
});

describe('the session contract list', () => {
  beforeEach(forgetAllContracts);

  test('should keep a serialization across a JSON-only fetch of the same version only', () => {
    rememberContract(DPNS, CONTRACT, '00ff');
    rememberContract(DPNS, CONTRACT);
    expect(loadedContract(DPNS)?.serialization).toBe('00ff');

    const updated = JSON.stringify({ ...JSON.parse(CONTRACT), version: 3 });
    rememberContract(DPNS, updated);
    expect(loadedContract(DPNS)?.json).toBe(updated);
    expect(loadedContract(DPNS)?.serialization).toBeNull();

    rememberContract(DPNS, updated, 'aa');
    expect(loadedContract(DPNS)?.serialization).toBe('aa');
  });
});

describe('contract screens', () => {
  beforeEach(async () => {
    resetNativeModule();
    forgetAllContracts();
    await renderApp();
    await type('session-managerId-input', 'm');
    await type('session-walletId-input', 'w');
    await type('session-identityId-input', 'i');
  });

  afterEach(unmountApp);

  test('should add a fetched contract to My contracts and open its details, down to a document type', async () => {
    nativeModule.fetchDataContract.mockResolvedValue(CONTRACT);
    await open('contracts-load');
    await press('contracts-known-row-0');
    expect(inputValue('fetchDataContract-contractId-input')).toBe(DPNS);
    await press('fetchDataContract-button');
    expect(nativeCalls()).toStrictEqual({ fetchDataContract: [['m', DPNS]] });

    await open('contracts-mine');
    await press('contracts-mine-row-0');
    expect(shownTestIds().has('screen-contract-detail')).toBe(true);
    expect(text('contract-detail-id')).toBe(DPNS);
    await press('contract-detail-types-row-0');
    expect(shownTestIds().has('screen-document-type-detail')).toBe(true);
    expect(inputValue('documentPropertyConstraints-documentType-input')).toBe(
      'domain',
    );
    expect(shownTestIds().has('document-type-properties-row-1')).toBe(true);
  });

  test('should create a document agreeing to the fee it was quoted, and to none before', async () => {
    const agreement = {
      owner: '10000000',
      moderators: '100000000',
      feeMultiplier: { knownPermille: '1500', increaseTolerancePercent: 20 },
    };
    nativeModule.documentActionFeeQuote.mockResolvedValueOnce({
      chargedOwner: '15000000',
      chargedModerators: '150000000',
      agreement,
    });
    await open('contracts-document-create');
    await type('contracts-document-create-contractId-input', 'cc'.repeat(32));
    await type('contracts-document-create-documentType-input', 'post');
    await type(
      'checkDocumentPropertyConstraints-serializedContract-input',
      '00ff',
    );
    await press('createDocument-button');
    await type('documentActionFeeQuote-knownPermille-input', '1500');
    await press('documentActionFeeQuote-button');
    await press('createDocument-button');

    const { documentActionFeeQuote, createDocument } = nativeCalls();
    expect(documentActionFeeQuote).toStrictEqual([
      [
        'm',
        {
          serializedContract: '00ff',
          documentType: 'post',
          action: 'create',
          feeMultiplier: {
            knownPermille: '1500',
            increaseTolerancePercent: 20,
          },
        },
      ],
    ]);
    const sent = createDocument.map(
      args => (args as unknown[])[2] as Record<string, unknown>,
    );
    expect(sent[0]).not.toHaveProperty('actionFeeAgreement');
    expect(sent[1].actionFeeAgreement).toStrictEqual(agreement);
  });

  test('should agree to nothing once the quoted terms change, a late quote included', async () => {
    const quote = {
      chargedOwner: '1',
      chargedModerators: '0',
      agreement: { owner: '1', moderators: '0', feeMultiplier: null },
    };
    const agreement = 'contracts-document-create-actionFeeAgreement-input';
    await open('contracts-document-create');
    for (const field of [
      'contracts-document-create-contractId-input',
      'contracts-document-create-documentType-input',
      'checkDocumentPropertyConstraints-serializedContract-input',
      'documentActionFeeQuote-action-input',
      'documentActionFeeQuote-knownPermille-input',
      'documentActionFeeQuote-tolerance-input',
    ]) {
      nativeModule.documentActionFeeQuote.mockResolvedValueOnce(quote);
      await press('documentActionFeeQuote-button');
      expect(inputValue(agreement)).toBe(JSON.stringify(quote.agreement));
      await type(field, '7');
      expect(inputValue(agreement)).toBe('');
    }

    const tolerance = 'documentActionFeeQuote-tolerance-input';
    const pendingQuote = async () => {
      let answer: (value: typeof quote) => void = () => {};
      nativeModule.documentActionFeeQuote.mockReturnValueOnce(
        new Promise(resolve => {
          answer = resolve;
        }),
      );
      await press('documentActionFeeQuote-button');
      return () => answer(quote);
    };
    const answerAfterTheEdit = await pendingQuote();
    await type(tolerance, '0');
    await settle(answerAfterTheEdit);
    expect(inputValue(agreement)).toBe('');

    // Settled before the edit renders, when only the epoch tells them apart.
    const answerWithTheEdit = await pendingQuote();
    const field = allByTestId(tolerance).find(node => node.props.onChangeText);
    await settle(async () => {
      field?.props.onChangeText('1');
      answerWithTheEdit();
    });
    expect(inputValue(tolerance)).toBe('1');
    expect(inputValue(agreement)).toBe('');

    await press('createDocument-button');
    expect(nativeCalls().createDocument[0]).not.toHaveProperty(
      '2.actionFeeAgreement',
    );
  });

  test('should hand the document writes the agreement as typed', async () => {
    await open('contracts-document-actions');
    await type(
      'contracts-document-actions-actionFeeAgreement-input',
      '{"owner":"1","moderators":"0","feeMultiplier":null}',
    );
    await press('deleteDocument-button');
    await press('eraseDocument-button');
    const { deleteDocument, eraseDocument } = nativeCalls();
    expect(deleteDocument[0]).toHaveProperty('2.actionFeeAgreement', {
      owner: '1',
      moderators: '0',
      feeMultiplier: null,
    });
    expect(eraseDocument[0]).not.toHaveProperty('2.actionFeeAgreement');
  });

  test('should create a private entry with its evidence from the same fields', async () => {
    const written = {
      value: { commitment: 'ab'.repeat(32), senderKeyId: 2 },
      evidence: { kind: 'notWritten' },
    };
    nativeModule.createPrivateDocumentEntryWithWaitResult.mockResolvedValueOnce(
      written,
    );
    await open('contracts-private-create');
    await type('contracts-private-create-contractId-input', 'cc'.repeat(32));
    await type('contracts-private-create-documentType-input', 'note');
    await type('privateDocumentRecipientKeys-recipient-input', 'dd'.repeat(32));
    await type('createPrivateDocumentEntry-recipientKey-input', '4');
    await press('createPrivateDocumentEntryWithWaitResult-button');

    expect(nativeCalls()).toStrictEqual({
      createPrivateDocumentEntryWithWaitResult: [
        [
          'm',
          'w',
          {
            contractId: 'cc'.repeat(32),
            documentTypeName: 'note',
            senderIdentityId: 'i',
            recipientIdentityId: 'dd'.repeat(32),
            recipientKeyId: 4,
            auth: 'anonymous',
            propertiesJson: '{}',
          },
        ],
      ],
    });
    // A write whose evidence is missing still succeeded: its value is shown as it came.
    expect(output('createPrivateDocumentEntryWithWaitResult')).toStrictEqual({
      call: 1,
      ok: true,
      value: written,
    });
  });

  test('should fetch a contract id typed as hex by its base58 form', async () => {
    await open('contracts-load');
    await type(
      'fetchDataContract-contractId-input',
      base58ToHex(DPNS) as string,
    );
    await press('fetchDataContract-button');
    expect(nativeCalls()).toStrictEqual({ fetchDataContract: [['m', DPNS]] });
  });

  test('should fill the contract id from the contract_id of a token lookup', async () => {
    nativeModule.getTokenContractInfo.mockResolvedValue(
      JSON.stringify({ contract_id: DPNS, token_contract_position: 0 }),
    );
    await open('contracts-load');
    await type('getTokenContractInfo-tokenId-input', DPNS);
    await press('getTokenContractInfo-button');
    expect(nativeCalls()).toStrictEqual({
      getTokenContractInfo: [['m', DPNS]],
    });
    expect(inputValue('fetchDataContract-contractId-input')).toBe(DPNS);
  });

  test('should load a contract with the serialization a fetch with serialization just kept', async () => {
    nativeModule.fetchDataContractWithSerialization.mockResolvedValue({
      json: CONTRACT,
      serialization: '00ff',
    });
    await open('contracts-load');
    await press('contracts-known-row-0');
    expect(inputValue('loadKnownContracts-serialization-input')).toBe('');
    await press('fetchDataContractWithSerialization-button');
    expect(inputValue('loadKnownContracts-serialization-input')).toBe('00ff');
    await press('loadKnownContracts-button');
    expect(nativeCalls()).toStrictEqual({
      fetchDataContractWithSerialization: [['m', DPNS]],
      loadKnownContracts: [['m', [{ contractId: DPNS, serialization: '00ff' }]]],
    });

    // Another contract has none kept; coming back shows the kept one again.
    await press('contracts-known-row-1');
    expect(inputValue('loadKnownContracts-serialization-input')).toBe('');
    await press('contracts-known-row-0');
    expect(inputValue('loadKnownContracts-serialization-input')).toBe('00ff');
  });

  test('should save the chosen contract under the name typed', async () => {
    await open('contracts-load');
    await press('contracts-known-row-0');
    await press('saveDataContract-button');
    await type('saveDataContract-name-input', 'Mine');
    await type('saveDataContract-minimumVersion-input', '3');
    await press('saveDataContract-button');
    expect(nativeCalls()).toStrictEqual({
      saveDataContract: [
        ['m', DPNS, { name: undefined, minimumVersion: undefined }],
        ['m', DPNS, { name: 'Mine', minimumVersion: 3 }],
      ],
    });
  });

  test('should search the keyword contract and fill the contract id from a row', async () => {
    nativeModule.queryDocuments.mockResolvedValue(
      JSON.stringify({
        documents: [{ $id: 'k', contractId: DPNS, keyword: 'names' }],
        total_count: 1,
      }),
    );
    await open('contracts-load');
    await type('searchContractKeywords-keyword-input', 'na"me');
    await press('searchContractKeywords-button');
    expect(nativeCalls()).toStrictEqual({
      queryDocuments: [
        [
          'm',
          {
            contractId: 'BsjE6tQxG47wffZCRQCovFx5rYrAYYC3rTVRWKro27LA',
            documentType: 'contractKeywords',
            where:
              '[{"field":"keyword","operator":"startsWith","value":"na\\"me"}]',
            orderBy: '[{"field":"keyword","ascending":true}]',
            limit: 25,
          },
        ],
      ],
    });
    await press('contracts-keyword-results-row-0');
    expect(inputValue('fetchDataContract-contractId-input')).toBe(DPNS);
  });

  test('should list the documents of a query, and open a document with its fields from a row', async () => {
    nativeModule.queryDocuments.mockResolvedValue(
      JSON.stringify({
        documents: [{ $id: 'doc1', $ownerId: 'owner', label: 'alice' }],
        total_count: 1,
      }),
    );
    await open('contracts-documents');
    await type('queryDocuments-contractId-input', DPNS);
    await type('queryDocuments-documentType-input', 'domain');
    await type('queryDocuments-limit-input', '5');
    await press('queryDocuments-button');
    expect(nativeCalls()).toStrictEqual({
      queryDocuments: [
        ['m', { contractId: DPNS, documentType: 'domain', limit: 5 }],
      ],
    });
    await press('documents-rows-row-0');
    expect(shownTestIds().has('screen-document-detail')).toBe(true);
    await press('document-detail-actions-button');
    expect(inputValue('contracts-document-actions-documentId-input')).toBe(
      'doc1',
    );
  });

  test('should ask for the next page after the typed document id, ordered with no where', async () => {
    nativeModule.queryDocuments.mockResolvedValue(
      JSON.stringify({ documents: [], total_count: 0 }),
    );
    await open('contracts-documents');
    await type('queryDocuments-contractId-input', DPNS);
    await type('queryDocuments-documentType-input', 'domain');
    await type('queryDocuments-orderBy-input', '[{"field":"$createdAt","ascending":true}]');
    await type('queryDocuments-startAfter-input', 'doc1');
    await press('queryDocuments-button');
    expect(nativeCalls()).toStrictEqual({
      queryDocuments: [
        [
          'm',
          {
            contractId: DPNS,
            documentType: 'domain',
            orderBy: '[{"field":"$createdAt","ascending":true}]',
            startAfter: 'doc1',
          },
        ],
      ],
    });
  });

  test('should split an update source, and pass the sections with the contract id as hex', async () => {
    nativeModule.splitDataContractUpdateSource.mockResolvedValue({
      documents: '{"a":{}}',
      tokens: null,
      groups: null,
      keywords: '["x"]',
      description: null,
      config: null,
      carriesSharedDefinitions: false,
    });
    await open('contracts-update', { contractId: DPNS });
    await type('splitDataContractUpdateSource-text-input', '{}');
    await press('splitDataContractUpdateSource-button');
    await press('previewDataContractUpdate-button');
    await type('updateDataContract-expectedCurrentVersion-input', '2');
    await press('updateDataContract-button');
    const sections = {
      ownerIdentityId: 'i',
      documentSchemasJson: '{"a":{}}',
      keywordsJson: '["x"]',
      contractId: base58ToHex(DPNS),
    };
    expect(nativeCalls()).toStrictEqual({
      splitDataContractUpdateSource: [['{}']],
      previewDataContractUpdate: [['m', 'w', sections]],
      updateDataContract: [
        ['m', 'w', { ...sections, expectedCurrentVersion: 2 }],
      ],
    });
  });

  test('should fill the register form from the quick token, and register a token-only contract', async () => {
    await open('contracts-register');
    await type('quickToken-singular-input', 'coin');
    await type('quickToken-plural-input', 'coins');
    await type('quickToken-baseSupply-input', '1000');
    await press('quickToken-fill-button');
    await press('createDataContract-button');
    const [[manager, wallet, args]] = nativeCalls().createDataContract as [
      [string, string, Record<string, string>],
    ];
    expect([manager, wallet]).toStrictEqual(['m', 'w']);
    expect(args.ownerIdentityId).toBe('i');
    expect(args.documentSchemasJson).toBe('{}');
    expect(JSON.parse(args.tokenSchemasJson)['0'].baseSupply).toBe(1000);
    expect(Object.keys(args).sort()).toStrictEqual([
      'documentSchemasJson',
      'ownerIdentityId',
      'tokenSchemasJson',
    ]);
  });

  test('should tell a price of 0 from no price, and pass 0 on to a purchase', async () => {
    await open('contracts-document-actions');
    await type('contracts-document-actions-contractId-input', DPNS);
    await type('contracts-document-actions-documentType-input', 'note');
    await type('contracts-document-actions-documentId-input', 'dd'.repeat(32));
    await type('contracts-document-actions-owner-input', 'ab'.repeat(32));

    const lookUp = async (document: Record<string, unknown>) => {
      nativeModule.fetchDocument.mockResolvedValue(JSON.stringify(document));
      await press('fetchDocument-button');
      return {
        price: inputValue('setDocumentPrice-price-input'),
        note: (output('fetchDocument') as { note?: string }).note,
      };
    };

    const free = await lookUp({ $id: 'doc1', $price: 0 });
    expect(free.price).toBe('0');
    expect(free.note).toContain('the document is free');

    nativeModule.purchaseDocument.mockResolvedValue('{}');
    await press('purchaseDocument-button');
    expect(nativeCalls().purchaseDocument).toStrictEqual([
      [
        'm',
        'w',
        {
          contractId: base58ToHex(DPNS),
          documentType: 'note',
          documentId: 'dd'.repeat(32),
          purchaserId: 'ab'.repeat(32),
          price: '0',
        },
      ],
    ]);

    // A price looked up before never stays for a document that has none
    const unpriced = await lookUp({ $id: 'doc1' });
    expect(unpriced.price).toBe('');
    expect(unpriced.note).toContain('Not for sale');

    expect(await lookUp({ $id: 'doc1', $price: '18446744073709551615' })).toStrictEqual({
      price: '18446744073709551615',
      note: undefined,
    });
  });

  test('should show an erase that submitted nothing with its value and evidence with no steps', async () => {
    const written = {
      value: { kind: 'notSubmitted', reason: 'notNewestOwner', owner: DPNS, before: null },
      evidence: { kind: 'available', steps: [] },
    };
    nativeModule.eraseDocumentWithWaitResult.mockResolvedValue(written);
    await open('contracts-document-actions');
    await type('contracts-document-actions-contractId-input', DPNS);
    await type('contracts-document-actions-documentType-input', 'note');
    await type('contracts-document-actions-documentId-input', 'dd'.repeat(32));
    await press('eraseDocumentWithWaitResult-button');

    expect(output('eraseDocumentWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: written });
    expect(Object.keys(nativeCalls())).toStrictEqual(['eraseDocumentWithWaitResult']);
  });
});
