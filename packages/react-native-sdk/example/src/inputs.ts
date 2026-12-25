/**
 * The only conversions between what was typed and what a call receives.
 *
 * - A text argument is passed exactly as typed, empty included.
 * - An optional field left empty is left out of the call, so the SDK applies
 *   its own default. Anything typed is passed as typed.
 * - A number argument is `Number(text)`, so `"1.5"`, `"-1"` and `"abc"` (NaN)
 *   reach the native module unchanged and it refuses them itself. Left empty,
 *   it is left out; for a required number the native module then refuses the
 *   missing argument.
 * - A JSON field is `JSON.parse(text)` when the text parses, and the text
 *   itself otherwise. Left empty, it is left out.
 * - A list of numbers is a JSON field when the text starts with `[`, and
 *   otherwise comma-separated number fields: `"0, 1"` is `[0, 1]`.
 */

/** An optional text field: left out when empty. */
export function optionalText(text: string): string | undefined {
  return text === '' ? undefined : text;
}

/** A number field: left out when empty, `Number(text)` otherwise. */
export function numberArg(text: string): number | undefined {
  return text === '' ? undefined : Number(text);
}

/**
 * A required number argument. Empty, it is passed as `undefined`, which the
 * declared type does not allow: the native module rejects it with a `bridge`
 * error, which is what this app is meant to show.
 */
export function requiredNumberArg(text: string): number {
  return numberArg(text) as number;
}

/**
 * A JSON field: left out when empty, the parsed value when the text parses,
 * and the text itself otherwise, so text that is not JSON reaches the native
 * module as a string and it refuses it there.
 */
export function jsonArg(text: string): unknown {
  if (text === '') {
    return undefined;
  }
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

/**
 * A list of numbers. Text starting with `[` is a JSON field (see
 * {@link jsonArg}), passed whatever it holds, so `["a"]` and `[1.5]` reach
 * the native module. Other text is split at each comma and every part is a
 * required number argument (`Number(part)`, `undefined` for an empty part).
 * Empty text is passed as `undefined`; `[]` is the empty list.
 */
export function numberListArg(text: string): number[] {
  if (text === '') {
    return undefined as unknown as number[];
  }
  if (text.startsWith('[')) {
    return jsonArg(text) as number[];
  }
  return text.split(',').map(requiredNumberArg);
}

/**
 * The fields of an options object, without the ones left out. A field set to
 * `undefined` would otherwise still be a key of the object.
 */
export function withoutOmitted<T extends object>(fields: T): T {
  return Object.fromEntries(
    Object.entries(fields).filter(([, value]) => value !== undefined),
  ) as T;
}
