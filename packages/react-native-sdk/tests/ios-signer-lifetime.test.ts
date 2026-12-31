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
 * without a `try`.
 */
const TEMPORARY = /\b\w*[sS]igner: *(?:try )?(?:Self\.\w*[sS]igner\(|KeychainSigner\()/;

const swiftFiles = readdirSync(IOS).filter(name => name.endsWith('.swift'));
const source = (name: string) => readFileSync(path.join(IOS, name), 'utf8');

describe('the signer of an iOS wallet write', () => {
  it.each(swiftFiles.filter(name => !NOT_YET_CONVERTED.includes(name)))(
    'should never be a temporary argument in %s',
    name => {
      const temporaries = source(name)
        .split('\n')
        .map((line, index) => ({ line: line.trim(), number: index + 1 }))
        .filter(({ line }) => TEMPORARY.test(line));

      expect(temporaries).toStrictEqual([]);
    },
  );

  it.each(swiftFiles)('should be kept alive where %s binds it to a name', name => {
    const lines = source(name).split('\n');
    const unkept = lines
      .map((line, index) => ({ line: line.trim(), next: (lines[index + 1] ?? '').trim(), number: index + 1 }))
      .filter(({ line }) => /^let signer = Self\.signer\(/.test(line))
      .filter(({ next }) => next !== 'defer { withExtendedLifetime(signer) {} }'
        && !/\bwithExtendedLifetime\(signer\) \{ /.test(next));

    expect(unkept).toStrictEqual([]);
  });

  it.each(NOT_YET_CONVERTED)('should leave the not-yet-converted list once %s has no temporary', name => {
    expect(source(name).split('\n').some(line => TEMPORARY.test(line))).toBe(true);
  });
});
