import LegoArtifactsMissingError from './errors/LegoArtifactsMissingError.js';
import LegoDidNotStartError from './errors/LegoDidNotStartError.js';
import LegoResultNotObservedError from './errors/LegoResultNotObservedError.js';
import ConfigurationLockLostError from './errors/ConfigurationLockLostError.js';
import VerificationServerUnreachableError from './errors/VerificationServerUnreachableError.js';
import ProviderUnreachableError from './errors/ProviderUnreachableError.js';
import CertificateFileMissingError from './errors/CertificateFileMissingError.js';
import ProviderCredentialsRejectedError from './errors/ProviderCredentialsRejectedError.js';
import ConfigFileFormatTooNewError from '../config/errors/ConfigFileFormatTooNewError.js';

/**
 * Why a scheduled renewal did not produce a certificate.
 *
 * The vocabulary is closed and lives here rather than at the call sites,
 * because only the helper still holds the error: by the time a report reaches
 * whoever is helping an operator, the provider's own account of what happened
 * is gone. A reader that meets a code it does not know treats it as UNKNOWN,
 * so a newer helper can add one without silencing an older reader.
 */
/**
 * The only provider whose output this module reads. Named rather than inlined
 * so the gate is one value, not a string repeated at each site that grew a
 * different idea of what counts.
 */
const LETSENCRYPT_PROVIDER = 'letsencrypt';

export const RENEWAL_FAILURE_CODES = {
  PORT_80_UNREACHABLE: 'PORT_80_UNREACHABLE',
  PORT_80_WRONG_RESPONDER: 'PORT_80_WRONG_RESPONDER',
  PORT_80_IN_USE: 'PORT_80_IN_USE',
  PORT_80_CHECK_FAILED: 'PORT_80_CHECK_FAILED',
  RATE_LIMITED: 'RATE_LIMITED',
  PROVIDER_REJECTED: 'PROVIDER_REJECTED',
  CERTIFICATE_CHECK_REFUSED: 'CERTIFICATE_CHECK_REFUSED',
  HELPER_DID_NOT_START: 'HELPER_DID_NOT_START',
  HELPER_START_UNCONFIRMED: 'HELPER_START_UNCONFIRMED',
  CERTIFICATE_ISSUED_NOT_SAVED: 'CERTIFICATE_ISSUED_NOT_SAVED',
  RESULT_UNKNOWN: 'RESULT_UNKNOWN',
  QUOTA_EXHAUSTED: 'QUOTA_EXHAUSTED',
  PROVIDER_PLAN_REQUIRED: 'PROVIDER_PLAN_REQUIRED',
  PROVIDER_AUTH: 'PROVIDER_AUTH',
  PROVIDER_UNREACHABLE: 'PROVIDER_UNREACHABLE',
  CERTIFICATE_FILE_MISSING: 'CERTIFICATE_FILE_MISSING',
  RENEWAL_INTERRUPTED: 'RENEWAL_INTERRUPTED',
  HELPER_OUTDATED: 'HELPER_OUTDATED',
  HELPER_OUTDATED_MID_RENEWAL: 'HELPER_OUTDATED_MID_RENEWAL',
  UNKNOWN: 'UNKNOWN',
};

/**
 * What an operator should do, as a class rather than as prose.
 *
 * Every code carries one. Without it a code added later inherits whatever
 * ending the surrounding text happened to have, and the two endings that must
 * never be handed to the wrong cause are here: asking for another certificate
 * when the authority has already refused, and asking for one when an issuance
 * has been spent but never landed.
 */
export const REMEDY_CLASS = {
  /** Fix something on this machine; renewal retries by itself afterwards. */
  FIX_LOCALLY: 'FIX_LOCALLY',
  /** The certificate has to be requested again. */
  OBTAIN: 'OBTAIN',
  /** Nothing this provider can do; the operator chooses another. */
  SWITCH_PROVIDER: 'SWITCH_PROVIDER',
  /** Asking again makes it worse. Say so before anything else. */
  DO_NOT_RETRY: 'DO_NOT_RETRY',
  /** Wait - it is transient, or already in someone else's hands. */
  WAIT: 'WAIT',
  /** Nothing actionable was established. */
  SUPPORT: 'SUPPORT',
  /**
   * The helper runs an older dashmate than the configuration and asked for
   * nothing. It renews by itself once the node runs the newer dashmate; until
   * then a certificate that has stopped working may be obtained with the newer
   * dashmate, and has to be before anything restarts the gateway onto it.
   */
  REPLACE_HELPER: 'REPLACE_HELPER',
};

/**
 * One sentence per code, and the ending it is allowed to take.
 *
 * Shared by every operator-facing surface. Both `doctor` and `update` say the
 * same thing about a cause because they read the same entry; the commands
 * around it differ because those two surfaces render differently, and that is
 * the only part either is free to choose.
 */
const DESCRIPTIONS = {
  [RENEWAL_FAILURE_CODES.PORT_80_UNREACHABLE]: {
    sentence: 'the certificate authority could not reach this node on port 80',
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.PORT_80_WRONG_RESPONDER]: {
    sentence: "something answered on port 80, but not this node's certificate check",
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.PORT_80_IN_USE]: {
    sentence: 'something on this machine is already using port 80, so the certificate check could'
      + ' not start',
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.PORT_80_CHECK_FAILED]: {
    sentence: "dashmate's own check could not confirm this node answers on port 80",
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.RATE_LIMITED]: {
    sentence: 'the certificate authority has temporarily refused further attempts for this'
      + " account and this node's address",
    // Every cause read from a message shares one remedy. A rate limit that
    // withheld the verification would be an action chosen by text the
    // responder can influence, and the same text can hide a closed port behind
    // a nonce retry the client already survived. What a rate limit needs said
    // is said in the guidance beside it, which persuades rather than forbids.
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.CERTIFICATE_CHECK_REFUSED]: {
    sentence: "the certificate authority refused this node's certificate check",
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.PROVIDER_REJECTED]: {
    sentence: 'the certificate authority refused the request',
    remedy: REMEDY_CLASS.SUPPORT,
  },
  [RENEWAL_FAILURE_CODES.HELPER_DID_NOT_START]: {
    sentence: 'dashmate could not start the certificate check on this machine, so nothing reached'
      + ' the certificate authority',
    remedy: REMEDY_CLASS.FIX_LOCALLY,
  },
  [RENEWAL_FAILURE_CODES.HELPER_START_UNCONFIRMED]: {
    // Says nothing about whether the authority was reached, because that is
    // exactly what is not known here.
    sentence: 'dashmate could not tell whether the certificate check started, so it does not know'
      + ' whether a certificate was requested',
    remedy: REMEDY_CLASS.DO_NOT_RETRY,
  },
  [RENEWAL_FAILURE_CODES.CERTIFICATE_ISSUED_NOT_SAVED]: {
    sentence: 'a certificate was issued but dashmate could not save it',
    remedy: REMEDY_CLASS.DO_NOT_RETRY,
  },
  [RENEWAL_FAILURE_CODES.RESULT_UNKNOWN]: {
    sentence: 'dashmate could not read how the certificate check finished, so it does not know'
      + ' whether a certificate was requested',
    remedy: REMEDY_CLASS.DO_NOT_RETRY,
  },
  [RENEWAL_FAILURE_CODES.QUOTA_EXHAUSTED]: {
    sentence: "this node's free ZeroSSL account has used all three of its certificates, so ZeroSSL"
      + ' will not issue another one',
    remedy: REMEDY_CLASS.SWITCH_PROVIDER,
  },
  [RENEWAL_FAILURE_CODES.PROVIDER_PLAN_REQUIRED]: {
    sentence: 'ZeroSSL will not issue this certificate on the plan this account is on',
    remedy: REMEDY_CLASS.SWITCH_PROVIDER,
  },
  [RENEWAL_FAILURE_CODES.PROVIDER_AUTH]: {
    sentence: "ZeroSSL rejected this node's account details, so it will not issue a certificate",
    remedy: REMEDY_CLASS.SWITCH_PROVIDER,
  },
  [RENEWAL_FAILURE_CODES.PROVIDER_UNREACHABLE]: {
    sentence: 'dashmate could not reach the certificate provider',
    remedy: REMEDY_CLASS.WAIT,
  },
  [RENEWAL_FAILURE_CODES.CERTIFICATE_FILE_MISSING]: {
    sentence: "this node's certificate file is missing, so there is nothing to renew",
    remedy: REMEDY_CLASS.OBTAIN,
  },
  [RENEWAL_FAILURE_CODES.RENEWAL_INTERRUPTED]: {
    sentence: 'another dashmate command was changing configuration, so renewal stopped part way',
    remedy: REMEDY_CLASS.WAIT,
  },
  // Nothing was asked of the authority. Replacing the helper is what repairs
  // it, and that restarts the node - which reloads the gateway from the files
  // on disk, so it is left to the checks that can gate it. Worded as what
  // happened on that attempt: a later start can run a helper that matches the
  // config.
  [RENEWAL_FAILURE_CODES.HELPER_OUTDATED]: {
    sentence: 'the dashmate helper that last tried to renew ran an older dashmate than the one'
      + ' that had saved the configuration, so it stopped rather than overwrite the newer settings',
    remedy: REMEDY_CLASS.REPLACE_HELPER,
  },
  // The same refusal met at a save after the renewal started. The lock was
  // taken over while it ran, so a certificate may already have been asked for,
  // and the refusal itself says nothing about how that request ended.
  [RENEWAL_FAILURE_CODES.HELPER_OUTDATED_MID_RENEWAL]: {
    sentence: 'a newer dashmate saved the configuration while the dashmate helper was renewing,'
      + ' so the helper stopped rather than overwrite the newer settings',
    remedy: REMEDY_CLASS.DO_NOT_RETRY,
  },
  [RENEWAL_FAILURE_CODES.UNKNOWN]: {
    sentence: 'dashmate could not work out why',
    remedy: REMEDY_CLASS.SUPPORT,
  },
};

/**
 * The cause and the ending it may take, for anything an operator reads.
 *
 * A code this build does not know is described as unknown rather than passed
 * through: an identifier an operator cannot look up is worse than an admission.
 *
 * @param {string} code
 * @return {{sentence: string, remedy: string}}
 */
export function describeRenewalFailure(code) {
  return DESCRIPTIONS[code] ?? DESCRIPTIONS[RENEWAL_FAILURE_CODES.UNKNOWN];
}

/**
 * How much of a provider's account of a failure is examined.
 *
 * lego writes single lines of unbounded length, and the patterns below run on
 * the helper's event loop - the same loop the configuration lock's lease
 * refresh lives on. Bounding the input first keeps a hostile or merely verbose
 * line from stalling it.
 */
export const MAX_EXAMINED_CHARS = 2048;

/**
 * How much of it is kept.
 *
 * A size control, not a secrecy one: this much text comfortably holds a key or
 * an account address, which is why the selection below is an allow-list rather
 * than a slice of whatever came back.
 */
export const MAX_DETAIL_CHARS = 200;

/**
 * The problem types RFC 8555 registers, as lego prints them.
 *
 * A registered vocabulary rather than prose, which is what makes it safe to
 * branch on: `ProblemDetails.Error()` prints the type verbatim, and the type
 * is the authority's own classification rather than dashmate's reading of it.
 */
const ACME_PROBLEM_PATTERN = /urn:ietf:params:acme:error:([A-Za-z]+)/;

/**
 * The causes worth naming, in the order they are preferred when several appear.
 *
 * A run that ends badly often carries more than one problem type: a nonce the
 * client retried and survived, a 429 the transport retried, and the failure
 * that actually ended it. Nothing in the text says which was terminal - lego
 * prints the authority's detail verbatim, newlines included, so even the line
 * structure is the responder's to forge.
 *
 * That is survivable because the order below only decides which sentence an
 * operator reads. Every one of these resolves to the same action, so preferring
 * one over another cannot change what anybody is told to do.
 *
 * Port 80 outranks a rate limit deliberately. Both appear together often, and
 * the asymmetry is not close: naming a rate limit when a firewall is shut
 * leaves the node dark, while naming port 80 during a real rate limit costs an
 * operator a few minutes and one of five hourly validations.
 */
const ACME_CAUSE_PRIORITY = [
  ['connection', RENEWAL_FAILURE_CODES.PORT_80_UNREACHABLE],
  ['unauthorized', RENEWAL_FAILURE_CODES.PORT_80_WRONG_RESPONDER],
  ['rateLimited', RENEWAL_FAILURE_CODES.RATE_LIMITED],
];

/**
 * What the authority said went wrong, or nothing.
 *
 * @param {string} message
 * @return {string|null}
 */
function readAcmeCause(message) {
  const types = new Set();

  for (const match of message.matchAll(/urn:ietf:params:acme:error:([A-Za-z]+)/g)) {
    types.add(match[1]);
  }

  if (types.size === 0) {
    return null;
  }

  const preferred = ACME_CAUSE_PRIORITY.find(([type]) => types.has(type));

  // A type this build has never met still establishes that the authority
  // refused the check, which is worth saying and takes the same ending.
  return preferred ? preferred[1] : RENEWAL_FAILURE_CODES.CERTIFICATE_CHECK_REFUSED;
}

/**
 * ZeroSSL's own numeric codes, which survive to here because the API client
 * copies them onto the error it throws.
 */
const ZEROSSL_QUOTA_CODES = [2817];

/**
 * A plan that will not issue what was asked for, which is not the same as a
 * free tier that has run out of certificates.
 */
const ZEROSSL_PLAN_CODES = [2839];
// 2841 is deliberately absent: the provider reuses it for an unpaid-invoice
// lock on one endpoint and a CAA check failure on another, so the number alone
// does not establish an account problem. It falls through to a plain refusal.
const ZEROSSL_AUTH_CODES = [101, 102, 2801];

/**
 * Docker's wording when a port cannot be bound.
 *
 * Matched only to separate an occupied port from every other reason the
 * certificate check might not start: the two have opposite repairs, and
 * confusing them sends an operator to open a port that is already open.
 */
const PORT_BIND_PATTERN = /port is already allocated|address already in use|bind for \S+ failed/i;

/**
 * Terminal control sequences, removed wherever this text is stored or shown.
 *
 * `detail` is the first free text either operator surface prints verbatim, and
 * `dashmate doctor --samples` renders an archive that arrived from someone
 * else - so escape sequences in it would be interpreted by the terminal of
 * whoever is helping, and could rewrite what they see.
 *
 * C1 as well as C0: a terminal in 8-bit mode reads U+009B as a control
 * sequence introducer on its own, without the escape that precedes it in the
 * 7-bit form.
 */
// eslint-disable-next-line no-control-regex -- matching them is the point
const CONTROL_CHARACTERS = /[\u0000-\u001F\u007F-\u009F]/g;

/**
 * @param {*} value
 * @return {string}
 */
function readMessage(value) {
  // Only the message, and never the error object. Both providers hang extra
  // fields off the errors they throw - ZeroSSL copies its whole response body
  // on, one field of which is named a single character away from this one, and
  // a listr error can carry the task context, which on the ZeroSSL path holds
  // the gateway's private key. None of that may reach disk.
  const message = value?.message;

  return typeof message === 'string' ? message : '';
}

/**
 * @param {string} text
 * @param {string|null} homeDirPath
 * @return {string}
 */
function collapseHomeDir(text, homeDirPath) {
  if (!homeDirPath) {
    return text;
  }

  // Done here rather than where the report is assembled. The reader's masking
  // matches the home directory only where it ends, so a value cut to length
  // partway through the operator's name matches nothing and would survive.
  return text.split(homeDirPath).join('~');
}

/**
 * @param {string} text
 * @return {string}
 */
function redact(text) {
  return text
    // The host says which certificate authority answered, which is worth
    // keeping; everything after it identifies the account, the order or the
    // authorization, and identifies the operator with it.
    .replace(/(https?:\/\/[^/\s]+)\/\S*/g, '$1/...')
    .replace(/[^\s:/@]+@[^\s:/@]+\.[^\s:/@]+/g, '[email]');
}

/**
 * The line that carries the evidence, or nothing.
 *
 * An allow-list rather than a position. Taking the first or last line instead
 * would mean storing an arbitrary slice of dashmate's own guidance, which is
 * the part of these errors that carries absolute paths and Docker's raw
 * output - and which the surface reading this is about to write for itself.
 *
 * @param {string} message
 * @param {number|null} providerCode
 * @return {string|null}
 */
function selectEvidence(message, providerCode) {
  const lines = message.split('\n').map((line) => line.trim()).filter(Boolean);

  // The last, for the same reason the type is taken from the end: evidence
  // quoting a problem that was recovered from would contradict the code beside
  // it, and the two are read together.
  const acmeLine = lines.findLast((line) => ACME_PROBLEM_PATTERN.test(line));

  if (acmeLine) {
    // The authority quotes back what it fetched from port 80, which on the
    // wrong-responder case is whatever page answered - arbitrary content, from
    // a machine that is by definition exposed. The classification lives before
    // that quote, so the echo is not worth carrying into a support ticket.
    const [beforeEcho] = acmeLine.split('"');

    return beforeEcho.trim();
  }

  // ZeroSSL answers with a code, and the message beside it is the provider's
  // own description of that code rather than anything dashmate composed.
  if (providerCode !== null && lines.length > 0) {
    return lines[0];
  }

  return null;
}

/**
 * @param {*} error
 * @return {number|null}
 */
function readProviderCode(error) {
  const code = error?.code;

  return typeof code === 'number' ? code : null;
}

/**
 * @param {*} error
 * @return {string}
 */
function classifyCode(error, message, provider) {
  // The typed errors describe how far the attempt got, which no amount of
  // reading the text can establish: whether the certificate check ever ran,
  // and whether an issuance was spent. They arrive as the cause because the
  // task that raises them replaces them with guidance written for a terminal.
  const cause = error?.cause;

  if (cause instanceof LegoArtifactsMissingError) {
    return RENEWAL_FAILURE_CODES.CERTIFICATE_ISSUED_NOT_SAVED;
  }

  if (cause instanceof LegoResultNotObservedError) {
    return RENEWAL_FAILURE_CODES.RESULT_UNKNOWN;
  }

  if (cause instanceof LegoDidNotStartError) {
    // Docker can reject a start it has already accepted, and the error carries
    // whether that was ruled out. When it was not, the certificate check may be
    // running and may already have asked the authority for a certificate -
    // so nothing may be claimed about what reached it, and the attempt has to
    // be treated as one that may already have spent an issuance.
    if (cause.neverRan === false) {
      return RENEWAL_FAILURE_CODES.HELPER_START_UNCONFIRMED;
    }

    // Bounded like everything else: this one comes from the Docker daemon,
    // which is the only message here that is not dashmate's or a certificate
    // authority's, and the pattern below is the one that is not linear.
    return PORT_BIND_PATTERN.test(readMessage(cause.cause).slice(0, MAX_EXAMINED_CHARS))
      ? RENEWAL_FAILURE_CODES.PORT_80_IN_USE
      : RENEWAL_FAILURE_CODES.HELPER_DID_NOT_START;
  }

  // Raised where the failure happened rather than recognised by its wording.
  // The authority copies a responder's page into its problem detail, so any
  // phrase these once matched can arrive from the machine being diagnosed -
  // and each of them ends in advice to stop and wait, which is the one thing a
  // stranger must not be able to tell an operator to do.
  const carried = [error, cause].find((candidate) => candidate instanceof ConfigurationLockLostError
    || candidate instanceof VerificationServerUnreachableError
    || candidate instanceof ProviderUnreachableError
    || candidate instanceof CertificateFileMissingError
    || candidate instanceof ProviderCredentialsRejectedError
    || candidate instanceof ConfigFileFormatTooNewError);

  // Only a refusal made when the lock was taken asked the authority for
  // nothing. Any later save comes after the renewal started.
  if (carried instanceof ConfigFileFormatTooNewError) {
    return carried.isBeforeAnyWork
      ? RENEWAL_FAILURE_CODES.HELPER_OUTDATED
      : RENEWAL_FAILURE_CODES.HELPER_OUTDATED_MID_RENEWAL;
  }

  if (carried instanceof ConfigurationLockLostError) {
    return RENEWAL_FAILURE_CODES.RENEWAL_INTERRUPTED;
  }

  if (carried instanceof VerificationServerUnreachableError) {
    return RENEWAL_FAILURE_CODES.PORT_80_CHECK_FAILED;
  }

  if (carried instanceof ProviderUnreachableError) {
    return RENEWAL_FAILURE_CODES.PROVIDER_UNREACHABLE;
  }

  if (carried instanceof CertificateFileMissingError) {
    return RENEWAL_FAILURE_CODES.CERTIFICATE_FILE_MISSING;
  }

  // A key this node never sent, so the provider returned no number to classify
  // it by. It is still a rejected account, and the repair is the same one.
  if (carried instanceof ProviderCredentialsRejectedError) {
    return RENEWAL_FAILURE_CODES.PROVIDER_AUTH;
  }

  // Before anything that reads the message. A provider answers with a number
  // and copies its own text onto the error beside it, so a provider message
  // carrying ACME wording could otherwise be read as an authority's verdict -
  // and a spent free tier would be reported as a rate limit that clears on its
  // own. It never clears: the remedy is a different provider.
  const providerCode = readProviderCode(error);

  if (providerCode !== null) {
    if (ZEROSSL_QUOTA_CODES.includes(providerCode)) {
      return RENEWAL_FAILURE_CODES.QUOTA_EXHAUSTED;
    }

    if (ZEROSSL_PLAN_CODES.includes(providerCode)) {
      return RENEWAL_FAILURE_CODES.PROVIDER_PLAN_REQUIRED;
    }

    if (ZEROSSL_AUTH_CODES.includes(providerCode)) {
      return RENEWAL_FAILURE_CODES.PROVIDER_AUTH;
    }

    return RENEWAL_FAILURE_CODES.PROVIDER_REJECTED;
  }

  // Only this provider's output is read this way, and only once everything
  // above has declined. Another provider's text is not lego's, and reading it
  // as though it were is how a ZeroSSL failure acquires a Let's Encrypt cause.
  if (provider === LETSENCRYPT_PROVIDER) {
    const acmeCause = readAcmeCause(message);

    if (acmeCause !== null) {
      return acmeCause;
    }
  }

  return RENEWAL_FAILURE_CODES.UNKNOWN;
}

/**
 * Remove control sequences and flatten to a single line.
 *
 * Applied where this text is written and again where it is read: a record can
 * be edited by hand, and a report can arrive from someone else entirely.
 *
 * @param {string} text
 * @return {string}
 */
export function sanitizeDetail(text) {
  return String(text ?? '')
    .replace(CONTROL_CHARACTERS, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/**
 * Name what stopped a renewal, and keep a bounded account of it for a person.
 *
 * @param {*} error - whatever the renewal threw; not necessarily an Error
 * @param {Object} [options]
 * @param {string|null} [options.homeDirPath] - collapsed out of the excerpt
 * @return {{code: string, detail: string|null}}
 */
export default function classifyRenewalFailure(
  error,
  { homeDirPath = null, apiKey = null, provider = null } = {},
) {
  // Bounded once, before anything examines it. lego writes single lines of
  // unbounded length and these patterns run on the helper's event loop - the
  // same loop that refreshes the configuration lock's lease, so a stall here
  // is a lease that stops being renewed while the helper still looks alive.
  // A stall guard and nothing more. Which cause is read no longer depends on
  // where anything sits, so a cut that drops a type falls back to a
  // neighbouring sentence or to the generic one - never to a different ending.
  const examined = readMessage(error).slice(0, MAX_EXAMINED_CHARS);

  const code = classifyCode(error, examined, provider);
  const evidence = selectEvidence(
    collapseHomeDir(examined, homeDirPath),
    readProviderCode(error),
  );

  if (evidence === null) {
    return { code, detail: null };
  }

  // Defence in depth: the provider's own client redacts its key before
  // throwing, but that pass is exact-substring only, so a key echoed back
  // altered would survive it.
  const withoutKey = apiKey
    ? evidence.split(apiKey).join('[REDACTED]')
    : evidence;

  return {
    code,
    detail: sanitizeDetail(redact(withoutKey)).slice(0, MAX_DETAIL_CHARS),
  };
}
