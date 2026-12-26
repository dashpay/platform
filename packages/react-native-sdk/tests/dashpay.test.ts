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
  NativeLatestContactRequests,
  NativePrivateContactReadiness,
  NativeStoredContactRequest,
  NativeStoredDashPayPayment,
  NativeStoredIgnoredSender,
  NativeStoredInvitation,
} from '../src/NativeDashSdkDashPay';
import type { NativeDashPayProfile } from '../src/NativeDashSdk';
import type {
  ContactRequestRoute,
  DashPayPayment,
  DashPayPaymentAddressSupport,
  DashPayPaymentSent,
  DashPayProfile,
  InvitationDuffsLimits,
  InvitationPreview,
  ContactRequestSyncReport,
  KeyExchangeContactSyncReport,
  LatestContactRequests,
  KeyExchangeRequestIntent,
  KeyExchangeRequestOutcome,
  PrivateContactReadiness,
  StoredContactRequest,
  StoredDashPayPayment,
  StoredIgnoredSender,
  StoredInvitation,
} from '../src/index';
import { profileArgs } from './cases/dashpay';
import { shape } from './helpers/shapes';
import { C, I, M, W } from './helpers/forwarding';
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

    expect(body('sendKeyExchangeContactRequest')).toContain('takingPaidResult(');
    expect(body('acceptContactRequestThroughKeyExchange')).toContain('payingWith(');
    expect(body('acceptContactRequestThroughKeyExchange')).toContain('takingPaidResult(');
    ['sendKeyExchangeContactRequest', 'acceptContactRequestThroughKeyExchange'].forEach((name) => {
      expect(body(name)).not.toMatch(/\.use\s*\{|\.close\(\)/);
    });
  });

  it('should tell on both platforms whether a paying call failed before it could pay', () => {
    const read = (...parts: string[]) => readFileSync(path.join(ROOT, ...parts), 'utf8');
    const module = read('android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative', 'DashSdkDashPayModule.kt');
    const impl = read('ios', 'DashSdkDashPayImpl.swift');

    ['sendKeyExchangeContactRequest', 'acceptContactRequestThroughKeyExchange'].forEach((name) => {
      const kotlin = module.split(`override fun ${name}(`)[1].split('override fun ')[0];
      expect(kotlin).toContain('classingByPayment { onPaying ->');
      expect(kotlin).toContain('onPaying = onPaying');

      const swift = impl.split(`public func ${name}(`)[1].split('@objc(')[0];
      expect(swift).toContain('DashSdkPayments.read(reject');
      expect(swift).toContain('DashSdkPayments.run(resolve, reject)');
      // Right before the SDK is called, after every lookup of the module's own.
      expect(swift).toMatch(new RegExp(`willPay\\(\\)\\s+(let outcome|_) = try await entry\\.manager\\.${name}`));
    });
  });

  it('should ask an established contact on iOS too how its request came', () => {
    const impl = readFileSync(path.join(ROOT, 'ios', 'DashSdkDashPayImpl.swift'), 'utf8');
    const body = impl.split('public func receivedThroughKeyExchange(')[1].split('@objc(')[0];

    expect(body).toMatch(/getEstablishedContact\(contactId: input\.contact\)\?\.getIncomingRequest\(\)\s+\?\? identity\.getIncomingContactRequest\(senderId: input\.contact\)/);
    expect(body).not.toContain('unavailableOnIOS');
  });

  it('should reach Rust through the SDKs only, never through the C interface', () => {
    const glue = ['DashSdkDashPayImpl.swift', 'DashSdkDashPayMarshal.swift']
      .map((file) => readFileSync(path.join(ROOT, 'ios', file), 'utf8'))
      .join('\n');

    expect(glue).not.toMatch(/import DashSDKFFI|\b(platform_wallet|contact_request|established_contact|managed_identity)_\w+\(/);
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
