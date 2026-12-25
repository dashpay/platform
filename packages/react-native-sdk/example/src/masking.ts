/**
 * A secret field masked by the app rather than by the platform (iOS, see
 * `TextField` in `components/fields.tsx`): the native field only ever holds
 * one bullet per character of the value, and each edit it reports is turned
 * back into the value.
 *
 * In what the field reports after an edit, a bullet stands for a character of
 * the value from before the edit, and any other character was typed or
 * pasted. A character typed earlier that the field has not shown as a bullet
 * yet is reported as itself, which is also the value's character there.
 * Lengths and positions count UTF-16 code units, as the native field does.
 *
 * The bullet is reserved: a bullet typed or pasted into the field may be read
 * as a character of the old value, so the value can then differ from what was
 * entered. Recovery phrases and private key encodings have no bullets.
 */

/** What a masked field shows in place of each character. */
export const MASK = '•';

/** The text a masked field shows for `value`: one bullet per character. */
export function maskedText(value: string): string {
  return MASK.repeat(value.length);
}

/**
 * The value after one edit of a masked field that held `value`.
 *
 * `shown` is the field's text after the edit and `caret` where its selection
 * ends after it. An edit replaces one stretch of text: what follows the caret
 * is the end of the old value, unchanged; what precedes it is the start of
 * the old value, then the typed or pasted characters back to the last bullet.
 * A deletion leaves the caret where the deleted stretch began.
 *
 * Without a caret (the platform did not report one), the edit is taken to end
 * after the last character that is not a bullet, or at the end of the field
 * when there is none: typing, pasting and deleting at the end, and replacing
 * the whole text, come out right.
 */
export function unmaskEdit(
  value: string,
  shown: string,
  caret?: number,
): string {
  const end =
    caret !== undefined && caret >= 0 && caret <= shown.length
      ? caret
      : afterLastTyped(shown);
  const kept = Math.min(shown.length - end, value.length);
  let start = end;
  while (start > 0 && shown[start - 1] !== MASK) {
    start -= 1;
  }
  start = Math.min(start, value.length - kept);
  return (
    value.slice(0, start) +
    shown.slice(start, end) +
    value.slice(value.length - kept)
  );
}

function afterLastTyped(shown: string): number {
  for (let index = shown.length; index > 0; index -= 1) {
    if (shown[index - 1] !== MASK) {
      return index;
    }
  }
  return shown.length;
}
