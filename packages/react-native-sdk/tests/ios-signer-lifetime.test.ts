/**
 * The iOS module keeps the manager's `KeychainSigner` alive for the whole SDK
 * call. `KeychainSigner` hands Rust an unretained pointer to itself, and the
 * Swift SDK asks its caller to keep the signer strongly alive until the call
 * returns. So a call site binds the signer to a name and keeps it with
 * `defer { withExtendedLifetime(signer) {} }` (or runs a synchronous call
 * inside `withExtendedLifetime(signer) { ... }`); it never passes it as a
 * temporary (`signer: Self.signer(entry)`).
 *
 * This reads the Swift sources: no simulator is needed.
 */
import { readdirSync, readFileSync } from 'fs';
import path from 'path';

const IOS = path.join(__dirname, '..', 'ios');

/**
 * Files that still pass the signer as a temporary, to be converted in a change
 * of their own. A file leaves this list once it has none.
 */
const NOT_YET_CONVERTED = [
  'DashSdkAddressesImpl.swift',
  'DashSdkDashPayImpl.swift',
  'DashSdkImpl.swift',
  'DashSdkShieldedImpl.swift',
  'DashSdkTokensImpl.swift',
];

/**
 * A signer built in an argument: `signer:`, `addressSigner:`, `identitySigner:`
 * and the like, from any `Self.*signer(` helper or a `KeychainSigner(`, with or
 * without a `try`, on one line or broken over several.
 */
const TEMPORARY = /\b\w*[sS]igner:\s*(?:try\s+)?(?:Self\.\w*[sS]igner\(|KeychainSigner\()/g;

/** A signer bound to the name `signer` from the module's helper, on one line or two. */
const BOUND = /\blet\s+signer\s*=\s*(?:try\s+)?Self\.signer\(/g;

/** What must follow a bound signer: the keepalive, or a synchronous call inside one. */
const KEPT = /^(?:defer \{ withExtendedLifetime\(signer\) \{\} \}|[^\n]*\bwithExtendedLifetime\(signer\) \{ )/;

const lineOf = (text: string, index: number) => text.slice(0, index).split('\n').length;

/** The lines where `text` builds a signer inside an argument. */
const temporaries = (text: string) => [...text.matchAll(TEMPORARY)].map(match => lineOf(text, match.index));

/**
 * The lines where `text` binds a signer and the statement after the binding
 * does not keep it alive.
 */
function unkept(text: string): number[] {
  return [...text.matchAll(BOUND)]
    .filter(match => {
      // Walk to the close of the helper's argument list, then to the next statement.
      let depth = 1;
      let at = match.index + match[0].length;
      while (depth > 0 && at < text.length) {
        if (text[at] === '(') {
          depth += 1;
        } else if (text[at] === ')') {
          depth -= 1;
        }
        at += 1;
      }
      return !KEPT.test(text.slice(at).trimStart());
    })
    .map(match => lineOf(text, match.index));
}

const swiftFiles = readdirSync(IOS).filter(name => name.endsWith('.swift'));
const source = (name: string) => readFileSync(path.join(IOS, name), 'utf8');

describe('the signer of an iOS wallet write', () => {
  it.each(swiftFiles.filter(name => !NOT_YET_CONVERTED.includes(name)))(
    'should never be a temporary argument in %s',
    name => {
      expect(temporaries(source(name))).toStrictEqual([]);
    },
  );

  it.each(swiftFiles)('should be kept alive where %s binds it to a name', name => {
    expect(unkept(source(name))).toStrictEqual([]);
  });

  it.each(NOT_YET_CONVERTED)('should leave the not-yet-converted list once %s has no temporary', name => {
    expect(temporaries(source(name))).not.toStrictEqual([]);
  });
});

describe('the source check itself', () => {
  it.each([
    ['on one line', 'call(signer: Self.signer(entry))'],
    ['behind a try', 'call(signer: try Self.signer(input.manager))'],
    ['from another helper', 'call(identitySigner: Self.identitySigner(entry))'],
    ['built inline', 'call(addressSigner: KeychainSigner(modelContainer: c, network: n))'],
    ['broken after the label', 'call(\n    signer:\n        Self.signer(entry))'],
    ['broken after the try', 'call(signer: try\n    Self.signer(input.manager))'],
  ])('should find a temporary signer %s', (_name, text) => {
    expect(temporaries(text)).toHaveLength(1);
  });

  it.each([
    ['a bound signer', 'call(signer: signer)'],
    ['another label', 'call(owner: Self.signer(entry))'],
  ])('should not take %s for a temporary', (_name, text) => {
    expect(temporaries(text)).toStrictEqual([]);
  });

  it.each([
    ['on one line', 'let signer = Self.signer(entry)\ntry await call(signer: signer)'],
    ['broken after the equals sign', 'let signer =\n    Self.signer(entry)\ntry await call(signer: signer)'],
    ['with a nested call', 'let signer = Self.signer(try DashSdkCalls.entry(input.manager))\nreturn 1'],
  ])('should find a bound signer that is not kept alive, %s', (_name, text) => {
    expect(unkept(text)).toStrictEqual([1]);
  });

  it.each([
    ['by a defer', 'let signer = Self.signer(entry)\n    defer { withExtendedLifetime(signer) {} }\ncall()'],
    ['by a defer, broken after the equals sign', 'let signer =\n    Self.signer(entry)\ndefer { withExtendedLifetime(signer) {} }'],
    ['around a synchronous call', 'let signer = Self.signer(entry)\nreturn withExtendedLifetime(signer) { signer.canSign() }'],
  ])('should accept a bound signer kept alive %s', (_name, text) => {
    expect(unkept(text)).toStrictEqual([]);
  });
});
