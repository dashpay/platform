/**
 * The app's only conversions from typed text to call arguments.
 *
 * @format
 */

import {
  jsonArg,
  numberArg,
  numberListArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../src/inputs';

test('text: an optional field is left out only when empty', () => {
  expect(optionalText('')).toBeUndefined();
  expect(optionalText(' ')).toBe(' ');
});

test('numbers: Number(text), or left out when empty', () => {
  expect(numberArg('')).toBeUndefined();
  expect(numberArg('1.5')).toBe(1.5);
  expect(numberArg('abc')).toBeNaN();
  expect(requiredNumberArg('')).toBeUndefined();
  expect(requiredNumberArg('-1')).toBe(-1);
});

test('JSON: parsed when it parses, the text itself otherwise, left out when empty', () => {
  expect(jsonArg('')).toBeUndefined();
  expect(jsonArg('{"a": [1]}')).toStrictEqual({ a: [1] });
  expect(jsonArg('"x"')).toBe('x');
  expect(jsonArg('null')).toBeNull();
  expect(jsonArg('{oops')).toBe('{oops');
});

test('number lists: JSON from a leading [, comma-separated numbers otherwise', () => {
  expect(numberListArg('')).toBeUndefined();
  expect(numberListArg('[]')).toStrictEqual([]);
  expect(numberListArg('[0, 1]')).toStrictEqual([0, 1]);
  expect(numberListArg('[{"a": 1}]')).toStrictEqual([{ a: 1 }]);
  expect(numberListArg('[0,')).toBe('[0,');
  expect(numberListArg('3')).toStrictEqual([3]);
  expect(numberListArg('0, 1 ,2')).toStrictEqual([0, 1, 2]);
  expect(numberListArg('1,,b')).toStrictEqual([1, undefined, NaN]);
  expect(numberListArg(' [1]')).toStrictEqual([NaN]);
});

test('withoutOmitted drops only undefined fields', () => {
  expect(
    withoutOmitted({ a: undefined, b: null, c: '', d: 0, e: NaN }),
  ).toStrictEqual({ b: null, c: '', d: 0, e: NaN });
});
