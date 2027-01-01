/**
 * The DashPay area (`dashpay.ts`, module `DashSdkDashPay`): its public
 * result types against the plain shapes of `NativeDashSdkDashPay.ts`, and the
 * argument objects passed through unchanged.
 */
import { readdirSync, readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import type {
  NativeDashPayPayment,
  NativeDashPayPaymentAddressSupport,
  NativeDashPayPaymentSent,
  NativeDashPayProfileResult,
  NativeInvitationDuffsLimits,
  NativeInvitationPreview,
  NativeContactRequestSyncReport,
  NativeKeyExchangeContactSyncReport,
  NativeKeyExchangeRequestFromCode,
  NativeLatestContactRequests,
  NativePrivateContactReadiness,
  NativeShownContactCode,
  NativeStoredContactRequest,
  NativeStoredDashPayPayment,
  NativeStoredIgnoredSender,
  NativeStoredInvitation,
} from '../src/NativeDashSdkDashPay';
import type { NativeDashPayProfile } from '../src/NativeDashSdk';
import type {
  ContactCodeKind,
  ContactRequestRoute,
  DashPayPayment,
  DashPayPaymentAddressSupport,
  DashPayPaymentSent,
  DashPayProfile,
  InvitationDuffsLimits,
  InvitationPreview,
  ContactRequestSyncReport,
  KeyExchangeContactSyncReport,
  LatestContactRequest,
  LatestContactRequests,
  KeyExchangeReadDisposition,
  KeyExchangeRequestFromCode,
  KeyExchangeRequestIntent,
  KeyExchangeRequestOutcome,
  KeyExchangeRotation,
  PrivateContactReadiness,
  ShownContactCode,
  StoredContactRequest,
  StoredDashPayPayment,
  StoredIgnoredSender,
  StoredInvitation,
} from '../src/index';
import { profileArgs } from './cases/dashpay';
import { shape } from './helpers/shapes';
import { C, I, M, W } from './helpers/forwarding';
import { readSpecs } from './helpers/specs';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkDashPay', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<DashPayProfile, NativeDashPayProfileResult>(true),
      shape<DashPayPaymentAddressSupport, NativeDashPayPaymentAddressSupport>(true),
      shape<StoredContactRequest, NativeStoredContactRequest>(true),
      shape<StoredIgnoredSender, NativeStoredIgnoredSender>(true),
      shape<PrivateContactReadiness, NativePrivateContactReadiness>(true),
      shape<KeyExchangeContactSyncReport, NativeKeyExchangeContactSyncReport>(true),
      shape<LatestContactRequests, NativeLatestContactRequests>(true),
      shape<ShownContactCode, NativeShownContactCode>(true),
      shape<KeyExchangeRequestFromCode, NativeKeyExchangeRequestFromCode>(true),
      shape<ContactRequestSyncReport, NativeContactRequestSyncReport>(true),
      shape<DashPayPaymentSent, NativeDashPayPaymentSent>(true),
      shape<DashPayPayment, NativeDashPayPayment>(true),
      shape<StoredDashPayPayment, NativeStoredDashPayPayment>(true),
      shape<InvitationDuffsLimits, NativeInvitationDuffsLimits>(true),
      shape<InvitationPreview, NativeInvitationPreview>(true),
      shape<StoredInvitation, NativeStoredInvitation>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });

  it('should return profiles in the same plain shape as the first module', () => {
    expect(shape<NativeDashPayProfileResult, NativeDashPayProfile>(true)).toBe(true);
    expect(shape<NativeDashPayProfile, NativeDashPayProfileResult>(true)).toBe(true);
  });
});

describe('DashSdkDashPay arguments', () => {
  it('should pass a profile update object through without copying it', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.updateProfile.mockResolvedValueOnce(null);

    await api.updateProfile(M, W, profileArgs);

    expect(native.updateProfile.mock.calls[0][2]).toBe(profileArgs);
  });

  it('should pass the hidden flag of setContactInfo as the caller gave it', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.setContactInfo.mockResolvedValueOnce('skippedWatchOnly');
    const args = { identityId: I, contactId: C, hidden: false };

    await expect(api.setContactInfo(M, W, args)).resolves.toBe('skippedWatchOnly');

    expect(native.setContactInfo.mock.calls[0][2]).toBe(args);
    expect(native.setContactInfo.mock.calls[0][2].hidden).toBe(false);
  });

  it('should turn a native rejection of a DashPay call into a DashSdkError', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.claimInvitation.mockRejectedValueOnce(Object.assign(new Error('already claimed'), {
      code: api.NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 88,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        retryable: false,
        message: 'already claimed',
      },
    }));

    const failure = api.claimInvitation(M, W, {
      uri: 'dashpay://invite',
      identityIndex: 1,
      keys: [],
      nowUnix: '1',
    });

    await expect(failure).rejects.toBeInstanceOf(api.DashSdkError);
    await expect(failure).rejects.toMatchObject({ domain: 'wallet', code: 88, delivery: 'notSent' });
  });
});

describe('contact requests through a key exchange', () => {
  it('should reject on a network without key exchanges with the code Rust gave', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    const message = 'the network runs protocol version 15';
    native.syncKeyExchangeContactRequests.mockRejectedValueOnce(Object.assign(new Error(message), {
      code: api.NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 70,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        retryable: false,
        message,
      },
    }));

    const failure = api.syncKeyExchangeContactRequests(M, W);

    await expect(failure).rejects.toBeInstanceOf(api.DashSdkError);
    await expect(failure).rejects.toMatchObject({ domain: 'wallet', code: 70, retryable: false, message });
  });
});

describe('words both bridges pass for a request through a key exchange', () => {
  const ROOT = path.join(__dirname, '..');
  const ios = readFileSync(path.join(ROOT, 'ios', 'DashSdkDashPayMarshal.swift'), 'utf8');
  const android = readFileSync(
    path.join(ROOT, 'android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashPayMarshal.kt'),
    'utf8',
  );
  const routes: ContactRequestRoute[] = ['classical', 'keyExchange', 'keyExchangeKeysMissing', 'classicalKeysMissing'];
  const intents: KeyExchangeRequestIntent[] = ['first', 'rotation'];
  const outcomes: KeyExchangeRequestOutcome[] = ['sent', 'alreadySent'];
  const PAYING = [
    'sendKeyExchangeContactRequest',
    'sendKeyExchangeContactRequestFromCode',
    'acceptContactRequestThroughKeyExchange',
  ];
  // Each paying call and its `...WithWaitResult` form share one private helper, in each module.
  const HELPERS: Record<string, string> = {
    sendKeyExchangeContactRequest: 'sendKeyExchangeRequest',
    sendKeyExchangeContactRequestFromCode: 'sendKeyExchangeRequestFromCode',
    acceptContactRequestThroughKeyExchange: 'acceptThroughKeyExchange',
  };
  const kotlinHelper = (module: string, name: string) => module
    .split(`private suspend fun ModuleCalls.${HELPERS[name]}(`)[1]
    .split('override fun ')[0];
  const swiftHelper = (impl: string, name: string) => impl.split(`private func ${HELPERS[name]}(`)[1].split('@objc(')[0];

  it.each([...routes, ...intents, ...outcomes])('should write or read "%s" on both platforms', (word) => {
    expect(ios).toContain(`"${word}"`);
    expect(android).toContain(`"${word}"`);
  });

  it('should take the outcome of a paid call before anything on Android can fail', () => {
    const module = readFileSync(
      path.join(ROOT, 'android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt'),
      'utf8',
    );
    const body = (name: string) => module.split(`override fun ${name}(`)[1].split('override fun ')[0];
    const helper = (name: string) => kotlinHelper(module, name);

    PAYING.forEach((name) => {
      expect(body(name)).toContain(`${HELPERS[name]}(`);
      expect(body(`${name}WithWaitResult`)).toContain(`${HELPERS[name]}(`);
    });
    expect(helper('sendKeyExchangeContactRequest')).toContain('takingPaidResult(sent, ::logFailure)');
    expect(helper('sendKeyExchangeContactRequest')).toContain('takingPaidResult(written.value, ::logFailure)');
    // That the proof cannot be read says nothing against the send.
    ['sent', 'written\\.value'].forEach((result) => {
      expect(helper('sendKeyExchangeContactRequestFromCode')).toMatch(new RegExp(
        `takingPaidResult\\(${result}, ::logFailure\\) \\{\\s+val hasProof = orNullReporting\\([^{]*\\{\\s+it\\.request\\.hasContactCodeProof\\(\\)`,
      ));
    });
    expect(helper('acceptContactRequestThroughKeyExchange')).toContain('payingWith(');
    expect(helper('acceptContactRequestThroughKeyExchange')).toContain('takingPaidResult(contact, ::logFailure)');
    expect(helper('acceptContactRequestThroughKeyExchange')).toContain('takingPaidResult(written.value, ::logFailure)');
    PAYING.forEach((name) => {
      expect(helper(name)).not.toMatch(/\.use\s*\{|\.close\(\)/);
    });
  });

  it('should make up no code of the wallet on either platform', () => {
    const read = (...parts: string[]) => readFileSync(path.join(ROOT, ...parts), 'utf8');
    const kotlin = path.join('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative');

    expect(read(kotlin, 'ErrorInfo.kt')).not.toMatch(/ErrorInfo\("(wallet|sdk)"/);
    expect(read(kotlin, 'PaidResults.kt')).not.toMatch(/ErrorInfo\(|maybeSent|\b18\b/);
    expect(read('ios', 'DashSdkPayments.swift')).not.toMatch(/"(code|domain)"/);
  });

  it('should tell on both platforms whether a paying call failed before it could pay', () => {
    const read = (...parts: string[]) => readFileSync(path.join(ROOT, ...parts), 'utf8');
    const module = read('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt');
    const impl = read('ios', 'DashSdkDashPayImpl.swift');

    PAYING.forEach((name) => {
      [name, `${name}WithWaitResult`].forEach((form) => {
        const kotlin = module.split(`override fun ${form}(`)[1].split('override fun ')[0];
        expect(kotlin).toContain('calls.runPaying(promise) { onPaying ->');
        expect(kotlin).toContain(`${HELPERS[name]}(`);
        expect(impl.split(`public func ${form}(`)[1].split('@objc(')[0]).toContain(`${HELPERS[name]}(`);
      });
      // The plain call and its twin both get the module's onPaying.
      expect(kotlinHelper(module, name).split('onPaying = onPaying')).toHaveLength(3);

      const swift = swiftHelper(impl, name);
      expect(swift).toContain('DashSdkPayments.read(reject');
      expect(swift).toContain('DashSdkPayments.run(resolve, reject)');
      // Right before the SDK is called, after every lookup of the module's own.
      // The send from a code is the Swift SDK's send with one more argument.
      const sdkCall = name.replace('FromCode', '');
      expect(swift).toMatch(new RegExp(
        `willPay\\(\\)\\s+if !wantWaitResult \\{\\s+(let outcome|_) = try await entry\\.manager\\.${sdkCall}\\(`,
      ));
      expect(swift).toMatch(new RegExp(`\\}\\s+let written = try await entry\\.manager\\.${sdkCall}WithWaitResult\\(`));
    });
  });

  it('should write the kind of a contact code by the name of its own case', () => {
    const words = ['olderRequest', 'keyExchangeRequest'] satisfies ContactCodeKind[];
    const swift = [...swiftBody('contactCodeKind').matchAll(/case \.(\w+): return "(\w+)"/g)];
    const kotlin = [...kotlinBody('contactCodeKind').matchAll(/\.([A-Z_]+) -> "(\w+)"/g)];

    expect(kotlin.map(([, , word]) => word)).toEqual(words);
    expect(kotlin.map(([, from]) => camelCase(from))).toEqual(words);
    expect(kotlinBody('contactCodeKind')).not.toMatch(/else ->/);
    expect(swift.map(([, , word]) => word)).toEqual(words);
    expect(swift.map(([, from]) => from)).toEqual(words);
    expect(swiftBody('contactCodeKind')).not.toMatch(/default:/);
  });

  it('should pass a contact code on as each SDK gives it, and send from it to the identity that was agreed to', () => {
    const read = (...parts: string[]) => readFileSync(path.join(ROOT, ...parts), 'utf8');
    const impl = read('ios', 'DashSdkDashPayImpl.swift');
    const fields: (keyof NativeShownContactCode)[] = ['code', 'kind', 'validUntil', 'recorded'];
    fields.forEach((field) => {
      expect(swiftBody('shownContactCode')).toMatch(new RegExp(`"${field}": [^\\n]*shown\\.${field}\\b`));
      expect(kotlinBody('shownContactCode')).toMatch(new RegExp(`"${field}" to [^\\n]*shown\\.${field}\\b`));
    });
    // The plain call and its twin alike.
    const sends = swiftHelper(impl, 'sendKeyExchangeContactRequestFromCode').match(
      /senderIdentityId: input\.sender,\s+recipientIdentityId: input\.recipient,\s+contactCode: input\.code\)/g,
    );
    expect(sends).toHaveLength(2);
    // That the proof cannot be read says nothing against the send.
    expect(swiftBody('keyExchangeRequestFromCode')).toContain('try? outcome.request.hasContactCodeProof()');
    expect(swiftBody('keyExchangeRequestFromCode')).not.toMatch(/try [^?]/);
  });

  // The answers an app decides from. Each case of the SDKs has its own word, the
  // same on both platforms: one written for another case would offer a rotation
  // that is not possible, or call a read complete that is not.
  const answers: Record<string, string[]> = {
    latestContactRequest: ['none', 'olderType', 'keyExchange'] satisfies LatestContactRequest[],
    keyExchangeRotation: [
      'possible', 'nothingToFollow', 'earlierUnsettled', 'referencesUsedUp', 'notReadYet',
    ] satisfies KeyExchangeRotation[],
    keyExchangeReadDisposition: ['complete', 'blocked', 'readAgain'] satisfies KeyExchangeReadDisposition[],
  };
  const swiftBody = (name: string) => ios.split(`static func ${name}(`)[1].split('\n    }\n')[0];
  const kotlinBody = (name: string) => android.split(`fun ${name}(`)[1].split(/\n {4}[})]\n/)[0];
  const camelCase = (name: string) => name.toLowerCase().replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase());

  it.each(Object.entries(answers))('should write each answer of %s by the name of its own case', (name, words) => {
    // The one case the Swift SDK names otherwise than its word.
    const swiftNames: Record<string, string> = { throughKeyExchange: 'keyExchange' };
    const swift = [...swiftBody(name).matchAll(/case \.(\w+): return "(\w+)"/g)];
    const kotlin = [...kotlinBody(name).matchAll(/\.([A-Z_]+) -> "(\w+)"/g)];

    expect(swift.map(([, , word]) => word)).toEqual(words);
    expect(swift.map(([, from]) => swiftNames[from] ?? from)).toEqual(words);
    expect(kotlin.map(([, , word]) => word)).toEqual(words);
    expect(kotlin.map(([, from]) => camelCase(from))).toEqual(words);
    // An answer that is not known is the SDKs' error, never one of these words.
    expect(swiftBody(name)).not.toMatch(/default:/);
    expect(kotlinBody(name)).not.toMatch(/else ->/);
  });

  it('should write each field of the two reports from the SDK field of its name', () => {
    expect(swiftBody('latestContactRequests')).toMatch(
      /"sent": latestContactRequest\(latest\.sent\),\s+"received": latestContactRequest\(latest\.received\),\s+"rotation": keyExchangeRotation\(latest\.rotation\)/,
    );
    expect(kotlinBody('latestContactRequests')).toMatch(
      /"sent" to latestContactRequest\(latest\.sent\),\s+"received" to latestContactRequest\(latest\.received\),\s+"rotation" to keyExchangeRotation\(latest\.rotation\)/,
    );

    const fields: Record<keyof NativeContactRequestSyncReport, [swift: string, kotlin: string]> = {
      failedIdentityIds: ['failedIdentities', 'failedIdentities'],
      degradedIdentityIds: ['degradedIdentities', 'degradedIdentities'],
      unpersistedIdentityIds: ['unpersistedIdentities', 'unpersistedIdentities'],
      identitiesAttempted: ['identitiesAttempted', 'attemptedCount'],
      complete: ['isComplete', 'isComplete'],
      reachedNone: ['reachedNone', 'reachedNone'],
    };
    const written = (body: string, pattern: RegExp) => Object.fromEntries(
      [...body.matchAll(pattern)].map(([, field, from]) => [field, from]),
    );
    const expected = (side: 0 | 1) => Object.fromEntries(
      Object.entries(fields).map(([field, names]) => [field, names[side]]),
    );
    expect(written(swiftBody('contactRequestSyncReport'), /"(\w+)": .*?result\.(\w+)/g)).toEqual(expected(0));
    expect(written(kotlinBody('contactRequestSync'), /"(\w+)" to .*?report\.(\w+)/g)).toEqual(expected(1));

    expect(swiftBody('keyExchangeSyncReport')).toContain('"disposition": keyExchangeReadDisposition(result.disposition)');
    expect(kotlinBody('keyExchangeSync')).toContain('"disposition" to keyExchangeReadDisposition(result.disposition)');
  });

  it('should ask the wallet itself, with the ids as they came, how the latest requests went', () => {
    const read = (...parts: string[]) => readFileSync(path.join(ROOT, ...parts), 'utf8');
    const module = read('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt');
    const impl = read('ios', 'DashSdkDashPayImpl.swift');
    const kotlin = (name: string) => module.split(`override fun ${name}(`)[1].split('override fun ')[0];
    const swift = (name: string) => impl.split(`public func ${name}(`)[1].split('@objc(')[0];

    expect(kotlin('latestContactRequests')).toContain('manager.latestContactRequests(wallet, identity, contact)');
    expect(swift('latestContactRequests')).toMatch(
      /manager\.latestContactRequests\(\s*walletId: input\.wallet, identityId: input\.identity, contactId: input\.contact\)/,
    );
    expect(kotlin('syncContactRequestsReporting')).toContain('dashpay.syncContactRequestsReporting()');
    expect(swift('syncContactRequestsReporting')).toContain('wallet.syncContactRequestsReporting()');
    // The calls the SDKs no longer have, and the reads iOS put them together from.
    expect(`${module}${impl}${read('ios', 'DashSdkDashPay.mm')}`)
      .not.toMatch(/(sent|received|came)ThroughKeyExchange/i);
  });

  it('should reach Rust through the SDKs only, never through the C interface', () => {
    const glue = ['DashSdkDashPayImpl.swift', 'DashSdkDashPayMarshal.swift']
      .map((file) => readFileSync(path.join(ROOT, 'ios', file), 'utf8'))
      .join('\n');

    expect(glue).not.toMatch(/import DashSDKFFI|\b(platform_wallet|contact_request|established_contact|managed_identity)_\w+\(/);
  });
});

describe('the methods of DashSdkDashPay', () => {
  const read = (...parts: string[]) => readFileSync(path.join(__dirname, '..', ...parts), 'utf8');
  const { methods } = readSpecs().find((spec) => spec.module === 'DashSdkDashPay')!;

  it('should all be in the module of each platform', () => {
    const android = read('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt');
    const ios = read('ios', 'DashSdkDashPay.mm');

    expect(methods.filter((name) => !android.includes(`override fun ${name}(`))).toEqual([]);
    expect(methods.filter((name) => !new RegExp(`^- \\(void\\)${name}:`, 'm').test(ios))).toEqual([]);
  });

  it('should never put a contact code into a log or an error', () => {
    const module = read('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt');

    expect(module).not.toMatch(/(Log\.\w|logFailure\(|Exception\()[^\n]*\b(shown|code)\b/);
    expect(read('ios', 'DashSdkDashPayImpl.swift')).not.toMatch(/(print|NSLog|Logger|BridgeError)\([^\n]*\b(shown|code)\b/);
  });
});

describe('native key rows of the DashPay claim calls', () => {
  const ROOT = path.join(__dirname, '..');
  const KOTLIN = path.join(ROOT, 'android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative');
  const IOS = path.join(ROOT, 'ios');
  const sources = (dir: string, extension: string) => readdirSync(dir)
    .filter((file) => file.endsWith(extension))
    .map((file) => ({ file, text: readFileSync(path.join(dir, file), 'utf8') }));

  // `claimInvitation` and `reclaimInvitationAsNewIdentity` take the identities
  // area's `IdentityKey` rows: DashPay's own files decode none, so a row the
  // identities calls return cannot convert differently in a claim. (Other
  // areas read key types for their own calls; only DashPay's files are
  // checked here.)
  it('should decode no IdentityKey rows in the DashPay files on either platform', () => {
    const decoders = (dir: string, extension: string, pattern: RegExp) => sources(dir, extension)
      .filter(({ file }) => /DashPay/.test(file))
      .filter(({ text }) => pattern.test(text))
      .map(({ file }) => file);

    expect(decoders(IOS, '.swift', /KeyType\(rawValue:|IdentityPubkey\(/)).toStrictEqual([]);
    expect(decoders(KOTLIN, '.kt', /KeyType\.entries|IdentityPubkey\(/)).toStrictEqual([]);
  });

  it('should read the claim keys through the identities reader on both platforms', () => {
    const ios = readFileSync(path.join(IOS, 'DashSdkDashPayMarshal.swift'), 'utf8');
    const android = readFileSync(path.join(KOTLIN, 'DashPayMarshal.kt'), 'utf8');

    expect(ios).toContain('DashSdkIdentitiesArguments.Object(args, "args").identityKeys("keys")');
    expect(android).toContain('IdentityArgs.of(args, "args").identityKeys("keys")');
    expect(readFileSync(path.join(IOS, 'DashSdkDashPayImpl.swift'), 'utf8').match(/DashSdkDashPayMarshal\.claimKeys\(args\)/g))
      .toHaveLength(2);
    expect(readFileSync(path.join(KOTLIN, 'DashSdkDashPayModule.kt'), 'utf8').match(/DashPayMarshal\.claimKeys\(args\)/g))
      .toHaveLength(2);
  });
});
