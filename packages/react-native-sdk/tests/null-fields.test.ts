/**
 * The `$nullFields` list that lets the iOS module read a `null` field, which
 * React Native on iOS drops (`src/internal/null-fields.ts`), and the two
 * calls that add it.
 */
import * as api from '../src/index';
import type { ExecuteBatchArgs, TokenUpdateConfigArgs } from '../src/tokens';
import {
  NULL_FIELDS,
  withNullFields,
  withNullFieldsIn,
  withNullFieldsInEach,
} from '../src/internal/null-fields';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

const I = 'bb'.repeat(32);
const C = 'cc'.repeat(32);
const target = { identityId: I, contractId: C, tokenPosition: 0 };

beforeEach(() => {
  resetNativeModule();
});

describe('withNullFields', () => {
  it('should name a null field, and leave a missing, undefined or given field out of the list', () => {
    expect(withNullFields({ kind: 'maxSupply', maxSupply: null })).toStrictEqual({
      kind: 'maxSupply',
      maxSupply: null,
      [NULL_FIELDS]: ['maxSupply'],
    });
    expect(withNullFields({ a: null, b: undefined, c: '1', d: 0, e: false, f: null })).toStrictEqual({
      a: null,
      b: undefined,
      c: '1',
      d: 0,
      e: false,
      f: null,
      [NULL_FIELDS]: ['a', 'f'],
    });
  });

  it('should return the object itself when no field is null', () => {
    const given = { kind: 'maxSupply', maxSupply: '1000' };
    const missing = { kind: 'maxSupply' };

    expect(withNullFields(given)).toBe(given);
    expect(withNullFields(missing)).toBe(missing);
  });

  it('should pass a value that is not an object through, so native refuses it', () => {
    const list = [null];

    expect(withNullFields(null)).toBeNull();
    expect(withNullFields(undefined)).toBeUndefined();
    expect(withNullFields('change')).toBe('change');
    expect(withNullFields(5)).toBe(5);
    expect(withNullFields(list)).toBe(list);
  });

  it('should not change the object it is given', () => {
    const change = { kind: 'maxSupply', maxSupply: null };
    const marked = { kind: 'maxSupply', [NULL_FIELDS]: ['maxSupply'] };

    withNullFields(change);
    withNullFields(marked);

    expect(change).toStrictEqual({ kind: 'maxSupply', maxSupply: null });
    expect(marked).toStrictEqual({ kind: 'maxSupply', [NULL_FIELDS]: ['maxSupply'] });
  });

  it('should drop a list the caller passed, so a missing field is not read as null', () => {
    expect(withNullFields({ kind: 'maxSupply', [NULL_FIELDS]: ['maxSupply'] })).toStrictEqual({ kind: 'maxSupply' });
    expect(withNullFields({ position: null, [NULL_FIELDS]: ['maxSupply', 'position'] })).toStrictEqual({
      position: null,
      [NULL_FIELDS]: ['position'],
    });
    expect(withNullFields({ maxSupply: '1000', [NULL_FIELDS]: 'maxSupply' })).toStrictEqual({ maxSupply: '1000' });
  });
});

describe('withNullFieldsIn', () => {
  it('should name the null fields of the object under the key', () => {
    expect(withNullFieldsIn({ walletId: null, change: { position: null } }, 'change')).toStrictEqual({
      walletId: null,
      change: { position: null, [NULL_FIELDS]: ['position'] },
    });
  });

  it('should return the arguments themselves when that object has no null field or is not an object', () => {
    const given = { change: { position: 1 } };
    const missing = { other: 1 };
    const notObject = { change: 'maxSupply' };

    expect(withNullFieldsIn(given, 'change')).toBe(given);
    expect(withNullFieldsIn(missing, 'change')).toBe(missing);
    expect(withNullFieldsIn(notObject, 'change')).toBe(notObject);
    expect(withNullFieldsIn(null, 'change')).toBeNull();
  });
});

describe('withNullFieldsInEach', () => {
  it('should name the null fields of each object in the list, and leave the others as they are', () => {
    const kept = { kind: 'tokenSetPrice', pricing: { kind: 'singlePrice', price: '9' } };

    const sent = withNullFieldsInEach({ items: [kept, { kind: 'tokenSetPrice', pricing: null }, 7] }, 'items');

    expect(sent).toStrictEqual({
      items: [kept, { kind: 'tokenSetPrice', pricing: null, [NULL_FIELDS]: ['pricing'] }, 7],
    });
    expect(sent.items[0]).toBe(kept);
  });

  it('should return the arguments themselves when no object has a null field or the field is not a list', () => {
    const given = { items: [{ kind: 'tokenSetPrice', pricing: { kind: 'singlePrice', price: '9' } }] };
    const notList = { items: { pricing: null } };

    expect(withNullFieldsInEach(given, 'items')).toBe(given);
    expect(withNullFieldsInEach(notList, 'items')).toBe(notList);
    expect(withNullFieldsInEach(undefined, 'items')).toBeUndefined();
  });
});

describe('calls whose null fields iOS must see', () => {
  it.each([
    [{ kind: 'maxSupply', maxSupply: null }, 'maxSupply'],
    [{ kind: 'newTokensDestinationIdentity', identityId: null }, 'identityId'],
    [{ kind: 'mainControlGroup', position: null }, 'position'],
  ] as const)('should name the null field of a tokenUpdateConfig change: %j', async (change, field) => {
    const tokens = nativeModuleOf('DashSdkTokens');
    tokens.tokenUpdateConfig.mockResolvedValueOnce({ kind: 'applied', contractJson: '{}' });
    const args: TokenUpdateConfigArgs = { ...target, change, signingKeyId: 0 };

    await api.tokenUpdateConfig('manager-1', 'aa'.repeat(32), args);

    const sent = tokens.tokenUpdateConfig.mock.calls[0][2];
    expect(sent.change).toStrictEqual({ ...change, [NULL_FIELDS]: [field] });
    expect(args.change).toStrictEqual(change);
  });

  it('should not send a list the caller passed with a tokenUpdateConfig whose field is missing', async () => {
    const tokens = nativeModuleOf('DashSdkTokens');
    tokens.tokenUpdateConfig.mockResolvedValueOnce({ kind: 'applied', contractJson: '{}' });
    const change = { kind: 'maxSupply', [NULL_FIELDS]: ['maxSupply'] };
    const args = { ...target, change, signingKeyId: 0 } as unknown as TokenUpdateConfigArgs;

    await api.tokenUpdateConfig('manager-1', 'aa'.repeat(32), args);

    expect(tokens.tokenUpdateConfig.mock.calls[0][2].change).toStrictEqual({ kind: 'maxSupply' });
  });

  it('should pass a tokenUpdateConfig whose change has no null field through unchanged', async () => {
    const tokens = nativeModuleOf('DashSdkTokens');
    tokens.tokenUpdateConfig.mockResolvedValueOnce({ kind: 'applied', contractJson: '{}' });
    const args: TokenUpdateConfigArgs = {
      ...target,
      change: { kind: 'mainControlGroup', position: 0 },
      signingKeyId: 0,
    };

    await api.tokenUpdateConfig('manager-1', 'aa'.repeat(32), args);

    expect(tokens.tokenUpdateConfig.mock.calls[0][2]).toBe(args);
  });

  it('should name a null pricing in an executeBatch item, and pass a batch without one through unchanged', async () => {
    const tokens = nativeModuleOf('DashSdkTokens');
    tokens.executeBatch.mockResolvedValue({});
    const stop: ExecuteBatchArgs = {
      identityId: I,
      items: [{ kind: 'tokenSetPrice', contractId: C, tokenPosition: 0, pricing: null }],
    };
    const set: ExecuteBatchArgs = {
      identityId: I,
      items: [{ kind: 'tokenSetPrice', contractId: C, tokenPosition: 0, pricing: { kind: 'singlePrice', price: '9' } }],
    };

    await api.executeBatch('manager-1', 'aa'.repeat(32), stop);
    await api.executeBatch('manager-1', 'aa'.repeat(32), set);

    expect(tokens.executeBatch.mock.calls[0][2].items[0][NULL_FIELDS]).toStrictEqual(['pricing']);
    expect(tokens.executeBatch.mock.calls[1][2]).toBe(set);
  });
});
