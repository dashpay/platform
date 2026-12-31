/**
 * App-side helpers of the contracts screens, as the reference apps keep them
 * in their own code: converting ids between base58 (what Platform shows and
 * the SDKs' queries take) and hex (what the SDKs' transitions take), reading
 * the parts of a contract's JSON the detail screens show, and the session's
 * list of loaded contracts.
 *
 * Neither SDK stores a fetched contract: SwiftExampleApp and
 * KotlinExampleApp write their own rows. This app keeps its list in memory
 * for the session, and never writes the SDK's stores.
 */
import { useSyncExternalStore } from 'react';

const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

/** The bytes of a base58 string, or `null` when it is not base58. */
function base58Bytes(text: string): number[] | null {
  if (text === '') {
    return null;
  }
  const bytes: number[] = [];
  for (const char of text) {
    let carry = ALPHABET.indexOf(char);
    if (carry < 0) {
      return null;
    }
    for (let i = 0; i < bytes.length; i += 1) {
      carry += bytes[i] * 58;
      bytes[i] = carry % 256;
      carry = Math.floor(carry / 256);
    }
    while (carry > 0) {
      bytes.push(carry % 256);
      carry = Math.floor(carry / 256);
    }
  }
  for (const char of text) {
    if (char !== '1') {
      break;
    }
    bytes.push(0);
  }
  return bytes.reverse();
}

/** A base58 id as lowercase hex, or `null` when it is not base58. */
export function base58ToHex(text: string): string | null {
  const bytes = base58Bytes(text.trim());
  return bytes === null
    ? null
    : bytes.map(byte => byte.toString(16).padStart(2, '0')).join('');
}

/** Hex as base58, or `null` when it is not hex. */
export function hexToBase58(hex: string): string | null {
  const text = hex.trim();
  if (text.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(text)) {
    return null;
  }
  const input: number[] = [];
  for (let i = 0; i < text.length; i += 2) {
    input.push(parseInt(text.slice(i, i + 2), 16));
  }
  const digits: number[] = [];
  for (const byte of input) {
    let carry = byte;
    for (let i = 0; i < digits.length; i += 1) {
      carry += digits[i] * 256;
      digits[i] = carry % 58;
      carry = Math.floor(carry / 58);
    }
    while (carry > 0) {
      digits.push(carry % 58);
      carry = Math.floor(carry / 58);
    }
  }
  let out = '';
  for (const byte of input) {
    if (byte !== 0) {
      break;
    }
    out += '1';
  }
  for (let i = digits.length - 1; i >= 0; i -= 1) {
    out += ALPHABET[digits[i]];
  }
  return out;
}

/**
 * An id field the user may type in either form, as the hex a transition
 * takes: base58 is converted, anything else is passed as typed, so the native
 * module refuses what is neither.
 */
export function idAsHex(text: string): string {
  if (/^[0-9a-fA-F]{64}$/.test(text)) {
    return text;
  }
  return base58ToHex(text) ?? text;
}

/** An id field in either form, as the base58 a query takes. */
export function idAsBase58(text: string): string {
  if (/^[0-9a-fA-F]{64}$/.test(text)) {
    return hexToBase58(text) ?? text;
  }
  return text;
}

/** `text` parsed as JSON, or `undefined`. */
export function parseJson(text: string | null | undefined): unknown {
  if (typeof text !== 'string') {
    return undefined;
  }
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

type JsonObject = Record<string, unknown>;

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** One document type of a contract, as its schema declares it. */
export interface DocumentTypeView {
  name: string;
  schema: JsonObject;
  properties: { name: string; schema: JsonObject; required: boolean }[];
  indices: { name: string; properties: string[]; unique: boolean }[];
  flags: { name: string; value: unknown }[];
}

/** What the contract screens show of a contract's JSON. */
export interface ContractView {
  id: string | null;
  ownerId: string | null;
  version: unknown;
  description: string | null;
  keywords: string[];
  documentTypes: DocumentTypeView[];
  tokens: { position: string; config: JsonObject }[];
  groups: {
    position: string;
    members: { id: string; power: unknown }[];
    requiredPower: unknown;
  }[];
}

const TYPE_FLAGS = [
  'documentsKeepHistory',
  'documentsMutable',
  'canBeDeleted',
  'transferable',
  'tradeMode',
  'creationRestrictionMode',
  'documentsCountable',
];

function documentType(name: string, schema: JsonObject): DocumentTypeView {
  const required = Array.isArray(schema.required)
    ? schema.required.filter(item => typeof item === 'string')
    : [];
  const properties = isObject(schema.properties)
    ? Object.entries(schema.properties).map(([property, value]) => ({
        name: property,
        schema: isObject(value) ? value : {},
        required: required.includes(property),
      }))
    : [];
  const indices = Array.isArray(schema.indices)
    ? schema.indices.filter(isObject).map((index, position) => ({
        name: typeof index.name === 'string' ? index.name : `index ${position}`,
        properties: Array.isArray(index.properties)
          ? index.properties.flatMap(entry =>
              isObject(entry) ? Object.keys(entry) : [],
            )
          : [],
        unique: index.unique === true,
      }))
    : [];
  const flags = TYPE_FLAGS.filter(flag => flag in schema).map(flag => ({
    name: flag,
    value: schema[flag],
  }));
  return { name, schema, properties, indices, flags };
}

/** The parts of a contract's JSON text the screens show; empty for text that is not a contract. */
export function readContract(json: string | null | undefined): ContractView {
  const root = parseJson(json);
  const contract = isObject(root) ? root : {};
  const schemas = isObject(contract.documentSchemas)
    ? contract.documentSchemas
    : isObject(contract.documents)
    ? contract.documents
    : {};
  const tokens = isObject(contract.tokens) ? contract.tokens : {};
  const groups = isObject(contract.groups) ? contract.groups : {};
  return {
    id: typeof contract.id === 'string' ? contract.id : null,
    ownerId: typeof contract.ownerId === 'string' ? contract.ownerId : null,
    version: contract.version,
    description:
      typeof contract.description === 'string' ? contract.description : null,
    keywords: Array.isArray(contract.keywords)
      ? contract.keywords.filter(item => typeof item === 'string')
      : [],
    documentTypes: Object.entries(schemas)
      .filter(([, schema]) => isObject(schema))
      .map(([name, schema]) => documentType(name, schema as JsonObject)),
    tokens: Object.entries(tokens).map(([position, config]) => ({
      position,
      config: isObject(config) ? config : {},
    })),
    groups: Object.entries(groups).map(([position, group]) => {
      const fields = isObject(group) ? group : {};
      const members = isObject(fields.members) ? fields.members : {};
      return {
        position,
        members: Object.entries(members).map(([id, power]) => ({ id, power })),
        requiredPower: fields.required_power ?? fields.requiredPower,
      };
    }),
  };
}

/** The documents of a query's JSON text (`{"documents": [...]}`), each with its `$id` when it has one. */
export function readDocuments(
  json: string | null | undefined,
): { id: string | null; document: JsonObject }[] {
  const root = parseJson(json);
  const documents =
    isObject(root) && Array.isArray(root.documents)
      ? root.documents
      : Array.isArray(root)
      ? root
      : [];
  return documents.filter(isObject).map(document => ({
    id: typeof document.$id === 'string' ? document.$id : null,
    document,
  }));
}

/** A tokens schema of one token, as the quick basic token form builds it (both reference apps). */
export function quickTokenSchemas(fields: {
  singular: string;
  plural: string;
  shouldCapitalize: boolean;
  decimals: number;
  baseSupply: string;
  maxSupply: string;
}): string {
  // Supplies are written as JSON numbers from their decimal text, as the
  // reference apps write them, without passing through a JavaScript number.
  const supply = (text: string) =>
    /^\d+$/.test(text) ? text : JSON.stringify(text);
  const maxSupply =
    fields.maxSupply === '' ? '' : `,"maxSupply":${supply(fields.maxSupply)}`;
  const conventions = JSON.stringify({
    $formatVersion: '0',
    decimals: fields.decimals,
    localizations: {
      en: {
        $formatVersion: '0',
        shouldCapitalize: fields.shouldCapitalize,
        singularForm: fields.singular,
        pluralForm: fields.plural,
      },
    },
  });
  return `{"0":{"$formatVersion":"0","conventions":${conventions},"baseSupply":${supply(
    fields.baseSupply,
  )}${maxSupply}}}`;
}

// ---------------------------------------------------------------------------
// The session's loaded contracts
// ---------------------------------------------------------------------------

/** A contract this session fetched. */
export interface LoadedContract {
  /** base58, from the contract's JSON (or as typed when the JSON has none). */
  id: string;
  json: string;
  /** Hex, when the fetch carried it (a fetch with serialization). */
  serialization: string | null;
}

let loaded: readonly LoadedContract[] = [];
const listeners = new Set<() => void>();

function publish(next: readonly LoadedContract[]): void {
  loaded = next;
  listeners.forEach(listener => listener());
}

/**
 * Adds or replaces a contract in the session's list. A fetch without a
 * serialization keeps the one an earlier fetch brought only while the
 * contract's version is the same: a serialization belongs to one version, and
 * an update keeps the contract's id.
 */
export function rememberContract(
  typedId: string,
  json: string,
  serialization: string | null = null,
): void {
  const fetched = readContract(json);
  const id = fetched.id ?? typedId;
  const kept = loaded.find(contract => contract.id === id);
  const sameVersion =
    kept !== undefined &&
    fetched.version !== undefined &&
    readContract(kept.json).version === fetched.version;
  publish([
    {
      id,
      json,
      serialization:
        serialization ?? (sameVersion ? kept.serialization : null),
    },
    ...loaded.filter(contract => contract.id !== id),
  ]);
}

/** Removes a contract from the session's list (the app's own list only). */
export function forgetContract(id: string): void {
  publish(loaded.filter(contract => contract.id !== id));
}

/** Empties the list; for tests. */
export function forgetAllContracts(): void {
  publish([]);
}

/** The loaded contract `id` names (base58 or hex), if any. */
export function loadedContract(
  id: string | undefined,
): LoadedContract | undefined {
  if (id === undefined || id === '') {
    return undefined;
  }
  const base58 = idAsBase58(id);
  return loaded.find(contract => contract.id === base58);
}

/** The session's loaded contracts, newest first, re-rendering on change. */
export function useLoadedContracts(): readonly LoadedContract[] {
  return useSyncExternalStore(
    listener => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => loaded,
  );
}

/** System contracts of testnet, as KotlinExampleApp lists them for a quick load. */
export const KNOWN_CONTRACTS: readonly { name: string; id: string }[] = [
  { name: 'DPNS', id: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec' },
  { name: 'DashPay', id: 'Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7' },
  { name: 'Withdrawals', id: '4fJLR2GYTPFdomuTVvNy3VRrvWgvkKPzqehEBpNf2nk6' },
  { name: 'Wallet Utils', id: '7CSFGeF4WNzgDmx94zwvHkYaG3Dx4XEe5LFsFgJswLbm' },
  { name: 'Token History', id: '43gujrzZgXqcKBiScLa4T8XTDnRhenR9BLx8GWVHjPxF' },
  {
    name: 'Keyword Search',
    id: 'BsjE6tQxG47wffZCRQCovFx5rYrAYYC3rTVRWKro27LA',
  },
];

/** The keyword search system contract SwiftExampleApp searches (`contractKeywords`, `keyword`). */
export const KEYWORD_SEARCH_CONTRACT =
  'BsjE6tQxG47wffZCRQCovFx5rYrAYYC3rTVRWKro27LA';

/** What a price of 0 means; the same text in every example app. */
export const FREE_AT_ZERO =
  'At a price of 0 the document is free: from protocol version 16 anyone who may buy it can take it, paying only the fees.';

/**
 * A document's `$price` in credits, or `undefined` when it has none: a number,
 * or a decimal string where a number would not be exact.
 */
export function documentPrice(document: unknown): string | undefined {
  const price = (document as { $price?: unknown } | null | undefined)?.$price;
  return typeof price === 'number' || typeof price === 'string'
    ? String(price)
    : undefined;
}

/**
 * What a document's price means to a buyer, where the value alone could be
 * misread: no price is not a price of 0. `null` for any other price, and for no
 * document.
 */
export function documentPriceNote(document: unknown): string | null {
  if (typeof document !== 'object' || document === null) {
    return null;
  }
  const price = documentPrice(document);
  if (price === undefined) {
    return 'Not for sale: the document has no price.';
  }
  return price === '0'
    ? `${FREE_AT_ZERO} zeroPriceIsFree of protocolVersionInfo says whether this network does.`
    : null;
}
