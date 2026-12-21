/**
 * Lets the iOS module see an object argument's `null` fields.
 *
 * React Native on iOS leaves a field whose value is `null` out of the
 * dictionary the native module receives (unless the host turns on the
 * feature flag `enableModuleArgumentNSNullConversionIOS`, which makes it
 * `NSNull`), so the module cannot tell it from a missing field. Most fields
 * do not need it: `null` and missing both mean "not given". A few do, where
 * `null` changes something and a missing field is refused: `tokenUpdateConfig`'s
 * `maxSupply`, `identityId` and `position` (`null` removes the setting) and
 * an `executeBatch` item's `pricing` (`null` stops direct purchases). For
 * those objects the call adds {@link NULL_FIELDS}, the names of the object's
 * `null` fields, which `DashSdkArguments.has` on iOS reads as present.
 *
 * Android receives `null` fields as they are and does not read this list.
 * Nothing here checks a value: a missing field is still refused by both
 * native modules.
 */

/** The field naming an object's `null` fields (`DashSdkArguments.nullFieldsKey` on iOS). */
export const NULL_FIELDS = '$nullFields';

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * `value` with {@link NULL_FIELDS} naming its own `null` fields. A
 * {@link NULL_FIELDS} the caller passed is dropped, so only a field that is
 * `null` is ever named, and a missing field is still refused on iOS as on
 * Android. `value` itself when it has no `null` field and no such list, or
 * is not an object, so a wrong value still reaches the native module, which
 * refuses it.
 */
export function withNullFields<T>(value: T): T {
  if (!isPlainObject(value)) {
    return value;
  }
  const nulls = Object.keys(value).filter((key) => key !== NULL_FIELDS && value[key] === null);
  if (nulls.length === 0 && !Object.prototype.hasOwnProperty.call(value, NULL_FIELDS)) {
    return value;
  }
  const sent: Record<string, unknown> = { ...value };
  delete sent[NULL_FIELDS];
  if (nulls.length > 0) {
    sent[NULL_FIELDS] = nulls;
  }
  return sent as T;
}

/**
 * `args` with its object field `key` passed through {@link withNullFields}.
 * `args` itself when nothing changes.
 */
export function withNullFieldsIn<T>(args: T, key: string): T {
  if (!isPlainObject(args)) {
    return args;
  }
  const field = args[key];
  const marked = withNullFields(field);
  return marked === field ? args : { ...args, [key]: marked };
}

/**
 * `args` with each object in its list field `key` passed through
 * {@link withNullFields}. `args` itself when nothing changes.
 */
export function withNullFieldsInEach<T>(args: T, key: string): T {
  if (!isPlainObject(args)) {
    return args;
  }
  const list = args[key];
  if (!Array.isArray(list)) {
    return args;
  }
  const marked = list.map((element: unknown) => withNullFields(element));
  return marked.every((element, index) => element === list[index]) ? args : { ...args, [key]: marked };
}
