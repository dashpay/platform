/**
 * A secret field the app masks: what it shows, and how each reported edit
 * becomes the value again.
 *
 * @format
 */

import { MASK, maskedText, unmaskEdit } from '../src/masking';

const VALUE = 'abcd';
const SHOWN = maskedText(VALUE);

test('should show one bullet per character and nothing of the value', () => {
  expect(maskedText('')).toBe('');
  expect(SHOWN).toBe(MASK.repeat(4));
  expect(maskedText('abandon about')).not.toMatch(/[a-z ]/);
});

test('should take typed and pasted text where the caret ends', () => {
  // Typed at the end, in the middle and at the start.
  expect(unmaskEdit(VALUE, `${SHOWN}e`, 5)).toBe('abcde');
  expect(unmaskEdit(VALUE, `${MASK.repeat(2)}X${MASK.repeat(2)}`, 3)).toBe(
    'abXcd',
  );
  expect(unmaskEdit(VALUE, `X${SHOWN}`, 1)).toBe('Xabcd');
  // A typed character equal to the value's next one is still an insertion.
  expect(unmaskEdit(VALUE, `${MASK.repeat(2)}c${MASK.repeat(2)}`, 3)).toBe(
    'abccd',
  );
  // Pasted into an empty field.
  expect(unmaskEdit('', 'some words', 10)).toBe('some words');
});

test('should delete where the caret ends', () => {
  // Backspace at the end and in the middle, forward delete at the start.
  expect(unmaskEdit(VALUE, MASK.repeat(3), 3)).toBe('abc');
  expect(unmaskEdit(VALUE, MASK.repeat(3), 1)).toBe('acd');
  expect(unmaskEdit(VALUE, MASK.repeat(3), 0)).toBe('bcd');
  // A selected stretch deleted.
  expect(unmaskEdit(VALUE, MASK.repeat(2), 1)).toBe('ad');
});

test('should replace a selection with what was typed or pasted', () => {
  // `bc` selected, then `X` typed.
  expect(unmaskEdit(VALUE, `${MASK}X${MASK}`, 2)).toBe('aXd');
  // Everything selected, then pasted over or deleted.
  expect(unmaskEdit(VALUE, 'new words', 9)).toBe('new words');
  expect(unmaskEdit(VALUE, '', 0)).toBe('');
});

test('should keep characters the field has not masked yet as the value has them', () => {
  // `cd` was typed and its bullets did not reach the field before `e`.
  expect(unmaskEdit(VALUE, `${MASK.repeat(2)}cde`, 5)).toBe('abcde');
  // Nothing reached it as bullets yet.
  expect(unmaskEdit(VALUE, 'abcde', 5)).toBe('abcde');
  // Backspace after unmasked characters.
  expect(unmaskEdit(VALUE, `${MASK.repeat(2)}c`, 3)).toBe('abc');
});

test('should read a pasted bullet as a character of the old value', () => {
  // `•X` pasted over `a`: the bullet is taken for the kept `a`. The bullet is
  // reserved (see `masking.ts`).
  expect(unmaskEdit(VALUE, `${MASK}X${MASK.repeat(3)}`, 2)).toBe('aXbcd');
});

test('should leave the value as it is when the field reports it unchanged', () => {
  expect(unmaskEdit(VALUE, SHOWN, 2)).toBe(VALUE);
  expect(unmaskEdit(VALUE, SHOWN)).toBe(VALUE);
});

test('should take an edit without a caret to end after the last typed character', () => {
  expect(unmaskEdit(VALUE, `${SHOWN}ef`)).toBe('abcdef');
  expect(unmaskEdit(VALUE, `${MASK}X${MASK.repeat(3)}`)).toBe('aXbcd');
  expect(unmaskEdit('', 'some words')).toBe('some words');
  // Only bullets: a deletion at the end.
  expect(unmaskEdit(VALUE, MASK.repeat(2))).toBe('ab');
  // A caret outside the text is not used.
  expect(unmaskEdit(VALUE, `${SHOWN}e`, 9)).toBe('abcde');
  expect(unmaskEdit(VALUE, `${SHOWN}e`, -1)).toBe('abcde');
});
