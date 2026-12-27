import { Listr } from 'listr2';
import fs from 'fs';
import path from 'path';
import os from 'os';
import { PassThrough } from 'stream';
import { utilityImage } from '../../../../update/images/direct.js';

import { ERRORS } from '../../../../ssl/letsencrypt/validateLetsEncryptCertificateFactory.js';
import LegoCertificate from '../../../../ssl/letsencrypt/LegoCertificate.js';
import { LETSENCRYPT_ACME_DIRECTORY_URL } from '../../../../constants.js';
import LegoArtifactsMissingError from '../../../../ssl/errors/LegoArtifactsMissingError.js';
import LegoDidNotStartError from '../../../../ssl/errors/LegoDidNotStartError.js';
import LegoResultNotObservedError from '../../../../ssl/errors/LegoResultNotObservedError.js';
import promptOrThrow from '../../../../util/promptOrThrow.js';
import renderConfigFlag from '../../../../util/renderConfigFlag.js';

/**
 * How long to wait for a container's output after it has already exited.
 *
 * The stream is attached and mostly drained by then, so this only bounds a
 * daemon that stops producing without closing the connection - a renewal runs
 * unattended, and one that never returns reports nothing at all.
 */
const OUTPUT_DRAIN_TIMEOUT_MS = 10000;

/**
 * How long to wait for Docker to finish removing the container an earlier run
 * left behind.
 *
 * Removal usually finishes within a second. The bound is for a daemon that
 * never answers: a renewal runs unattended, and one that hangs here reports
 * nothing at all.
 */
const STALE_CONTAINER_REMOVAL_TIMEOUT_MS = 30000;

/**
 * Start collecting a container's output while it is still running.
 *
 * `AutoRemove` deletes a container the moment it exits, and takes its logs with
 * it - so reading them after `wait()` returns is a race against the daemon that
 * the daemon usually wins. Losing it drops the certificate authority's own
 * account of the failure, which is the only part worth reporting: what remains
 * is an exit code, and every cause looks alike. Attaching first means the
 * output has already been read by the time the container can be removed.
 *
 * @param {Object} container
 * @return {function(): Promise<string>}
 */
function collectContainerOutput(container) {
  const chunks = [];

  const attaching = container.logs({ follow: true, stdout: true, stderr: true });

  const collected = attaching
    .then((stream) => new Promise((resolve) => {
      const sink = new PassThrough();
      let finished = false;

      // The connection can both end and close; ending the sink twice makes it
      // raise, and this must not turn evidence into a failure.
      const finish = () => {
        if (!finished) {
          finished = true;
          sink.end();
        }
      };

      sink.on('data', (chunk) => chunks.push(chunk));

      // Resolved when the sink drains rather than when the connection ends:
      // the last frames are still in flight at that point, and a reader that
      // stops there loses the end of the output - which is where lego says
      // what went wrong.
      sink.on('end', resolve);

      // Docker frames stdout and stderr into a single connection unless a TTY
      // was allocated, and lego is run without one. Undemultiplexed, each
      // frame's eight-byte header lands in the middle of the text - which is
      // read by an operator and stored as the recorded reason for the failure.
      container.modem.demuxStream(stream, sink, sink);

      stream.on('end', finish);
      stream.on('close', finish);
      stream.on('error', finish);
    }))
    // Output is evidence, never the outcome. A daemon that will not hand it
    // over leaves the error thinner, and must not replace it.
    .catch(() => {});

  // Resolved once the daemon has handed over the stream. Awaiting this before
  // the result is waited on is what makes the attach ordered rather than
  // merely started: without it the request is in flight while the container
  // may already have exited and been removed.
  const attached = attaching.then(() => {}, () => {});

  const read = async () => {
    // The timer is cleared whichever side wins. Left running it keeps this
    // callback's closure - and the buffered output - reachable for another ten
    // seconds on every renewal, and holds the event loop open for a command
    // that has otherwise finished.
    let timer;

    try {
      await Promise.race([
        collected,
        new Promise((resolve) => {
          timer = setTimeout(resolve, OUTPUT_DRAIN_TIMEOUT_MS);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }

    return Buffer.concat(chunks).toString();
  };

  return { attached, read };
}

/**
 * Let's Encrypt allows five failed authorizations per address per account per
 * hour, and that budget is shared with the helper's renewal of a still-valid
 * certificate, so an attempt is not free. Three is enough for an operator who
 * is fixing a firewall rule between attempts and few enough to leave the
 * helper room.
 */
const MAX_OBTAIN_ATTEMPTS = 3;

/**
 * Port 80 is a standing requirement, not a step.
 *
 * An IP-address certificate lasts about six days and every renewal performs a
 * fresh challenge, so a rule opened once for a migration and closed afterwards
 * - or one that does not survive a reboot - takes the node dark within a week,
 * and nothing reports it. The operator who has just succeeded is the one least
 * likely to hear this otherwise, because they never saw a failure.
 */
export const PORT_80_PERMANENCE = 'Keep inbound port 80 reachable from the internet permanently,'
  + ' for certificate reissue.';

/**
 * The command that asks for the certificate again
 *
 * The entry point that ran the obtain may give its own. Platform setup does:
 * `ssl obtain` there would record a provider and enable TLS behind setup's
 * back, and setup would then refuse to run again.
 *
 * @param {Config} config
 * @param {string} [retryCommand]
 * @return {string}
 */
function renderRetryCommand(config, retryCommand) {
  return retryCommand ?? `dashmate ssl obtain ${renderConfigFlag(config.getName())} --provider letsencrypt`;
}

/**
 * What to tell an operator who has run out of attempts.
 *
 * No claim about when to come back: a long-failing address may be paused rather
 * than rate-limited, and waiting never clears a pause - which is exactly the
 * state a node that has been dark for months is likely to be in.
 *
 * @param {Config} config
 * @param {number} attempts
 * @param {string} [retryCommand]
 * @return {string}
 */
function renderGiveUpGuidance(config, attempts, retryCommand) {
  const cfg = renderConfigFlag(config.getName());

  return `No certificate after ${attempts} attempt${attempts === 1 ? '' : 's'}.

In upcoming versions dashmate will not start a node without a valid certificate.

Do not keep retrying - Let's Encrypt limits how often this node may fail.

Open inbound port 80, on the machine's firewall and your hosting provider's.
Then:
    ${renderRetryCommand(config, retryCommand)}

${PORT_80_PERMANENCE}

Still stuck? Send a report to Dash support:
    dashmate doctor report ${cfg}`;
}

/**
 * What to tell an operator whose helper never started.
 *
 * Nothing reached the certificate authority, so none of the authority-side
 * consequences apply: nothing was validated, no issuance budget was spent, and
 * no address can have been paused. Saying otherwise would send them to a
 * rate-limit portal over a local port conflict.
 *
 * @param {Config} config
 * @param {Error} cause
 * @param {boolean} [neverRan] - whether the helper is known not to have run
 * @param {string} [retryCommand]
 * @return {string}
 */
function renderHelperDidNotStartGuidance(config, cause, neverRan = true, retryCommand = undefined) {
  // Nothing is claimed about this node's allowance unless it is known.
  return `dashmate could not start the certificate helper.${neverRan
    ? " It never contacted Let's Encrypt."
    : ''}

Docker reported:

${cause.message}

Common causes: another process already using port 80, Docker not running, or
this user not permitted to use it.

    sudo ss -lntp 'sport = :80'
    ${renderRetryCommand(config, retryCommand)}`;
}

/**
 * What to tell an operator whose certificate was issued but never landed.
 *
 * The issuance is the fact that matters: it is spent whether or not the files
 * arrived, so the one thing this must not do is invite another attempt.
 *
 * @param {Config} config
 * @param {string} missingPath
 * @param {string} [retryCommand]
 * @return {string}
 */
function renderArtifactsMissingGuidance(config, missingPath, retryCommand) {
  return `Let's Encrypt issued a certificate, but dashmate could not find the
file it should have written:

    ${missingPath}

That certificate counted against this node's issuance limit - five per address
per week - and it cannot be recovered: a file that was never written cannot be
read back, and the authority does not re-send it. Running the command again
requests a replacement, which spends the limit a second time.

So fix the local cause first. Check the disk for space and for permissions, and
that the helper is allowed to write there. Only then:

    ${renderRetryCommand(config, retryCommand)}`;
}

/**
 * What to tell an operator when the helper ran and its result was never read.
 *
 * A request may have been made, so it would be wrong to say nothing reached the
 * authority - and nothing was read, so it is equally wrong to report what the
 * authority said. Both claims are withheld and the state is described instead.
 *
 * @param {Config} config
 * @param {Error} cause
 * @param {string} [retryCommand]
 * @return {string}
 */
function renderResultNotObservedGuidance(config, cause, retryCommand) {
  return `The certificate helper started, but dashmate could not read how it
finished:

${cause.message}

So dashmate does not know whether a certificate was requested. Check whether
one arrived before trying again - a request that did reach Let's Encrypt
counts against this node's limits whether or not dashmate saw the answer:

    dashmate doctor ${renderConfigFlag(config.getName())}
    ${renderRetryCommand(config, retryCommand)}`;
}

const LEGO_CA_CERTIFICATE_MOUNT_PATH = '/acme-ca.pem';

/**
 * @param {Docker} docker
 * @param {prepareDockerImage} prepareDockerImage
 * @param {StartedContainers} startedContainers
 * @param {HomeDir} homeDir
 * @param {validateLetsEncryptCertificate} validateLetsEncryptCertificate
 * @param {saveCertificateTask} saveCertificateTask
 * @param {string|null} legoCaCertificatePath - CA that signed the ACME
 *   directory's own certificate, for a directory that is not publicly trusted
 * @param {Object} legoContainerOptions - Docker create-container overrides for
 *   the lego container, so it can be reached over a network of the caller's
 *   choosing rather than the host's port 80
 * @return {obtainLetsEncryptCertificateTask}
 */
export default function obtainLetsEncryptCertificateTaskFactory(
  docker,
  prepareDockerImage,
  startedContainers,
  homeDir,
  validateLetsEncryptCertificate,
  saveCertificateTask,
  legoCaCertificatePath,
  legoContainerOptions,
) {
  /**
   * Free the container name for this run, waiting out a removal Docker has
   * already started.
   *
   * Every run auto-removes its container, but Docker does that just after it
   * reports the exit. So a run that starts right after another one - the retry
   * below, an operator running the command again, the helper's renewal - can
   * find the previous container half removed. Docker then refuses to remove it
   * a second time (409, "removal ... is already in progress") and refuses a new
   * container under the same name until the first one is gone.
   *
   * @param {string} containerName
   * @return {Promise<void>}
   */
  async function clearStaleLegoContainer(containerName) {
    let existingContainer;

    try {
      existingContainer = await docker.getContainer(containerName);

      await existingContainer.remove({ force: true });
    } catch (e) {
      // Nothing holds the name.
      if (e.statusCode === 404) {
        return;
      }

      // A forced removal conflicts only with a removal already in progress,
      // which is waited for below like one this call made.
      if (e.statusCode !== 409) {
        throw e;
      }
    }

    const abortController = new AbortController();
    let timer;

    try {
      await Promise.race([
        existingContainer.wait({ condition: 'removed', abortSignal: abortController.signal }),
        new Promise((resolve, reject) => {
          timer = setTimeout(() => {
            reject(new Error(
              `Docker did not finish removing the ${containerName} container left by an earlier run`
              + ` within ${STALE_CONTAINER_REMOVAL_TIMEOUT_MS / 1000} seconds`,
            ));

            // Drops the request still waiting on the daemon.
            abortController.abort();
          }, STALE_CONTAINER_REMOVAL_TIMEOUT_MS);
        }),
      ]);
    } catch (e) {
      // Already gone: removed by the call above, or by Docker in between.
      if (e.statusCode !== 404) {
        throw e;
      }
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * Create and start the lego container, reporting a failure to do either as
   * distinct from a failure the certificate authority returned.
   *
   * A failure to create means the helper never existed. A failure to start one
   * that was created is ambiguous, and is reported as such.
   *
   * @param {Object} options - Docker create-container options
   * @return {Promise<Object>} the started container
   */
  async function startLegoContainer(options, onCreated) {
    let container;

    try {
      container = await docker.createContainer(options);
    } catch (e) {
      throw new LegoDidNotStartError(e);
    }

    // Recorded before the start is attempted, not after it succeeds. Docker can
    // reject a start it has already accepted, and a container nobody recorded
    // is a container nobody cleans up.
    onCreated();

    try {
      await container.start();
    } catch (e) {
      // Not known never to have run. If Docker accepted the start before
      // failing to say so, the helper is running and may already have made its
      // request.
      throw new LegoDidNotStartError(e, false);
    }

    return container;
  }

  /**
   * @typedef {obtainLetsEncryptCertificateTask}
   * @param {Config} config
   * @return {Listr}
   */
  function obtainLetsEncryptCertificateTask(config) {
    return new Listr([
      {
        title: 'Initialize configuration',
        task: async (ctx) => {
          // Always load config values (needed even when --force is used)
          ctx.email = config.get('platform.gateway.ssl.providerConfigs.letsencrypt.email');
          ctx.acmeDirectoryUrl = config.get('platform.gateway.ssl.providerConfigs.letsencrypt.acmeDirectoryUrl');
          ctx.externalIp = config.get('externalIp');
          ctx.legoDir = homeDir.joinPath(config.getName(), 'platform', 'gateway', 'lego');
          ctx.sslConfigDir = homeDir.joinPath(config.getName(), 'platform', 'gateway', 'ssl');
          ctx.configurationUpdateRequired = !config.get('platform.gateway.ssl.enabled')
            || config.get('platform.gateway.ssl.provider') !== 'letsencrypt';

          if (!ctx.externalIp) {
            throw new Error('External IP is not set. Please set it in the config file');
          }

          // Ensure lego directories exist
          fs.mkdirSync(ctx.legoDir, { recursive: true });
          fs.mkdirSync(path.join(ctx.legoDir, 'certificates'), { recursive: true });
          fs.mkdirSync(path.join(ctx.legoDir, 'accounts'), { recursive: true });

          // Set paths
          ctx.legoCertPath = path.join(ctx.legoDir, 'certificates', `${ctx.externalIp}.crt`);
          ctx.legoKeyPath = path.join(ctx.legoDir, 'certificates', `${ctx.externalIp}.key`);

          // When force is used, skip validation and obtain new certificate
          if (ctx.force) {
            ctx.certificateValid = false;
            ctx.isRenewal = false;
          }
        },
      },
      {
        title: 'Check if certificate already exists and is valid',
        skip: (ctx) => ctx.force,
        task: async (ctx, task) => {
          const expirationDays = ctx.expirationDays ?? LegoCertificate.EXPIRATION_LIMIT_DAYS;
          const { error, data } = await validateLetsEncryptCertificate(config, expirationDays);

          // Merge validation data (but don't overwrite already-set values)
          Object.keys(data).forEach((key) => {
            if (ctx[key] === undefined) {
              ctx[key] = data[key];
            }
          });

          switch (error) {
            case undefined:
              ctx.certificateValid = true;
              // eslint-disable-next-line no-param-reassign
              task.output = `Certificate is valid and expires at ${ctx.certificate.expires}`;
              break;
            case ERRORS.EXTERNAL_IP_IS_NOT_SET:
              throw new Error('External IP is not set. Please set it in the config file');
            case ERRORS.CERTIFICATE_NOT_FOUND:
              // eslint-disable-next-line no-param-reassign
              task.output = 'Certificate not found, obtaining a new one';
              ctx.certificateValid = false;
              ctx.isRenewal = false;
              break;
            case ERRORS.PRIVATE_KEY_NOT_FOUND:
              // eslint-disable-next-line no-param-reassign
              task.output = 'Private key not found, obtaining a new certificate';
              ctx.certificateValid = false;
              ctx.isRenewal = false;
              break;
            case ERRORS.CERTIFICATE_EXPIRES_SOON:
              // eslint-disable-next-line no-param-reassign
              task.output = `Certificate expires soon at ${ctx.certificate.expires}, renewing`;
              ctx.certificateValid = false;
              ctx.isRenewal = true;
              break;
            case ERRORS.CERTIFICATE_IP_MISMATCH:
              throw new Error(`Certificate does not match external IP ${ctx.externalIp}.\n`
                + 'Please change the external IP in config or use --force to obtain a new certificate.');
            case ERRORS.CERTIFICATE_NOT_VALID:
              // eslint-disable-next-line no-param-reassign
              task.output = 'Certificate is not valid, obtaining a new one';
              ctx.certificateValid = false;
              ctx.isRenewal = false;
              break;
            case ERRORS.CERTIFICATE_NOT_INSTALLED:
              // The certificate itself is fine; it just never reached the
              // files the gateway loads. Issuing another one would spend an
              // issuance to fix a copy, and the helper schedules this same
              // path whenever the pair is not installed - so without this case
              // an affected node retries hourly and throws every time.
              // eslint-disable-next-line no-param-reassign
              task.output = 'Certificate is valid but not installed for the gateway';
              ctx.certificateValid = true;
              break;
            default:
              throw new Error(`Unknown error: ${error}`);
          }
        },
      },
      {
        title: 'Pull lego Docker image',
        skip: (ctx) => ctx.certificateValid,
        task: async (ctx) => {
          ctx.legoImage = utilityImage('lego');
          ctx.legoPlatform = await prepareDockerImage(ctx.legoImage);
        },
      },
      {
        title: 'Obtain certificate using lego',
        options: { persistentOutput: true },
        skip: (ctx) => ctx.certificateValid,
        task: async (ctx, task) => {
          const { uid, gid } = os.userInfo();

          let acmeDirectoryUrl;
          try {
            acmeDirectoryUrl = new URL(ctx.acmeDirectoryUrl);
          } catch {
            throw new Error('ACME directory URL must use HTTPS');
          }

          if (acmeDirectoryUrl.protocol !== 'https:') {
            throw new Error('ACME directory URL must use HTTPS');
          }

          // Named before the request rather than after it. Until now the
          // directory only appeared inside lego's own output, so a node
          // pointed at staging - or at production when staging was meant -
          // could not be told apart until an authorization had been spent.
          const isProductionDirectory = acmeDirectoryUrl.toString()
            === LETSENCRYPT_ACME_DIRECTORY_URL;

          // eslint-disable-next-line no-param-reassign
          task.output = `Certificate authority: ${acmeDirectoryUrl.toString()}`
            + `${isProductionDirectory ? '' : ' (NOT the production directory)'}`;

          // Determine if this is initial run or renewal
          const command = ctx.isRenewal ? 'renew' : 'run';

          // Build lego command arguments
          // --disable-cn is needed for IP address certificates
          // --key-type rsa2048 is needed because node-forge doesn't support ECDSA
          // lego keys its on-disk ACME account directory by the contact
          // address, so an empty --email is a different account from no
          // --email at all. Nothing asks for one any more, and RFC 8555 makes
          // the contact optional, so an unset value omits the argument rather
          // than passing it empty.
          const legoArgs = [
            `--server=${acmeDirectoryUrl.toString()}`,
            ...(ctx.email ? ['--email', ctx.email] : []),
            '--accept-tos',
            '--http',
            '--http.port', ':80',
            '--domains', ctx.externalIp,
            '--disable-cn',
            '--key-type', 'rsa2048',
            '--path', '/data',
            command,
          ];

          // shortlived profile is required for IP address certificates
          legoArgs.push('--profile', 'shortlived');

          if (ctx.isRenewal) {
            legoArgs.push('--days', '30');
          }

          const containerName = 'dashmate-letsencrypt-lego';

          const runLego = async () => {
            // Clearing a stale container from a previous run happens before
            // lego exists, so a failure here is as far from a response by the
            // certificate authority as a refused port binding is.
            try {
              await clearStaleLegoContainer(containerName);
            } catch (e) {
              throw new LegoDidNotStartError(e);
            }

            const binds = [`${ctx.legoDir}:/data`];
            const env = [];

            // An ACME directory that is not publicly trusted - a staging or local
            // server - presents a certificate lego rejects unless told which CA
            // signed it.
            if (legoCaCertificatePath) {
              binds.push(`${legoCaCertificatePath}:${LEGO_CA_CERTIFICATE_MOUNT_PATH}:ro`);
              env.push(`LEGO_CA_CERTIFICATES=${LEGO_CA_CERTIFICATE_MOUNT_PATH}`);
            }

            // From here to the container running, any failure means the helper
            // never ran and nothing reached the authority.
            const container = await startLegoContainer(
              {
              name: containerName,
              Image: ctx.legoImage,
              platform: ctx.legoPlatform,
              Cmd: legoArgs,
              Env: env,
              User: `${uid}:${gid}`,
              ExposedPorts: { '80/tcp': {} },
              ...legoContainerOptions,
              HostConfig: {
                // Auto-removed, with the residual this leaves documented on
                // collectContainerOutput. Retaining it instead is worse here:
                // every run shares one container name, and the stale-container
                // cleanup force-removes whatever holds it - which kills a live
                // lego, observed as exit 137 across the Pebble suite.
                AutoRemove: true,
                Binds: binds,
                PortBindings: { '80/tcp': [{ HostPort: '80' }] },
                ...legoContainerOptions.HostConfig,
              },
              },
              () => startedContainers.addContainer(containerName),
            );

            // eslint-disable-next-line no-param-reassign
            task.output = `Running lego ${command}...`;

            const { attached, read: readOutput } = collectContainerOutput(container);

            // Confirmed, not merely requested. The daemon deletes an
            // auto-removed container the moment it exits, so a stream still
            // being set up when the process ends can arrive empty.
            await attached;

            // The container is running, so a request may have been made - but a
            // result nobody read is not a result that can be reported.
            let result;
            try {
              result = await container.wait();
            } catch (e) {
              throw new LegoResultNotObservedError(e);
            }

            const output = await readOutput();

            if (result.StatusCode !== 0) {
              // lego's own output is the best account of what went wrong -
              // Boulder answers "why did port 80 fail" in prose better than any
              // classifier dashmate could keep current.
              let errorMessage = `Lego exited with code ${result.StatusCode}`;

              if (output.length > 0) {
                errorMessage += `\n${output}`;
              }

              throw new Error(`Failed to obtain Let's Encrypt certificate: ${errorMessage}`);
            }

            // The authority has issued by this point, so the issuance counts
            // against this node's weekly limit however the rest of this run
            // goes. Recorded before anything else can fail, so a later problem
            // cannot hide it.
            ctx.certificateObtained = true;

            // Said here, next to the issuance, rather than once the whole
            // command has succeeded. An operator who opened port 80 for this
            // one migration has to hear it stays open even if a later step
            // fails - and they are about to close it either way.
            // eslint-disable-next-line no-param-reassign
            task.output = PORT_80_PERMANENCE;

            // Verify certificate and key were created
            if (!fs.existsSync(ctx.legoCertPath)) {
              throw new LegoArtifactsMissingError(ctx.legoCertPath);
            }

            if (!fs.existsSync(ctx.legoKeyPath)) {
              throw new LegoArtifactsMissingError(ctx.legoKeyPath);
            }
          };

          for (let attempt = 1; attempt <= MAX_OBTAIN_ATTEMPTS; attempt += 1) {
            try {
              await runLego();

              break;
            } catch (e) {
              // Each of these replaces the typed error with guidance written
              // for a terminal, so the original is carried as the cause. How
              // far the attempt got - whether the certificate check ever ran,
              // whether an issuance was spent - cannot be recovered by reading
              // that prose, and an unattended renewal has to record it.
              //
              // The helper never ran, so there is nothing the authority could
              // tell us and nothing to retry against - the fix is local.
              if (e instanceof LegoDidNotStartError) {
                throw new Error(
                  renderHelperDidNotStartGuidance(
                    config,
                    e.cause,
                    e.neverRan,
                    ctx.certificateRetryCommand,
                  ),
                  { cause: e },
                );
              }

              if (e instanceof LegoResultNotObservedError) {
                throw new Error(
                  renderResultNotObservedGuidance(config, e.cause, ctx.certificateRetryCommand),
                  { cause: e },
                );
              }

              // A certificate exists. Retrying would ask for another one for a
              // problem that is entirely local to this machine.
              if (e instanceof LegoArtifactsMissingError) {
                throw new Error(
                  renderArtifactsMissingGuidance(config, e.missingPath, ctx.certificateRetryCommand),
                  { cause: e },
                );
              }

              // Prompting needs a positive opt-in from the entry point. The
              // helper renews inside a container with no terminal, where a
              // prompt would never settle and would hold the config lock -
              // and its event loop never drains, so it would hang forever.
              const canRetry = attempt < MAX_OBTAIN_ATTEMPTS
                && ctx.noRetry !== true
                && ctx.interactive === true;

              // Default No: an immediate retry cannot succeed, because the
              // operator has not left the terminal to change a firewall rule,
              // and each attempt spends one of the five failed authorizations
              // per hour this node shares with its own automatic renewal.
              const retry = canRetry && await promptOrThrow(task, {
                type: 'toggle',
                header: `  Let's Encrypt did not issue a certificate for ${ctx.externalIp}:

  ${e.message}

  Read the error above. Inbound port 80 being closed is the usual cause - open
  it, then answer Yes. Retrying without changing anything fails the same way.`,
                message: `Try again? [attempt ${attempt + 1} of ${MAX_OBTAIN_ATTEMPTS}]`,
                enabled: 'Yes',
                disabled: 'No',
                initial: false,
              }, { interactive: ctx.interactive });

              if (!retry) {
                throw new Error(`${e.message}\n\n${renderGiveUpGuidance(
                  config,
                  attempt,
                  ctx.certificateRetryCommand,
                )}`);
              }
            }
          }

          ctx.configurationUpdateRequired = true;

          // eslint-disable-next-line no-param-reassign
          task.output = 'Certificate obtained successfully';
        },
      },
      {
        title: 'Save certificate',
        skip: (ctx) => ctx.certificateValid && ctx.isCertificatePairInstalled,
        options: { persistentOutput: true },
        task: async (ctx, task) => {
          // Read certificate and key from lego output
          ctx.certificateFile = fs.readFileSync(ctx.legoCertPath, 'utf8');
          ctx.privateKeyFile = fs.readFileSync(ctx.legoKeyPath, 'utf8');
          ctx.configurationUpdateRequired = true;

          // Recorded here rather than after the issuance, so installing a
          // certificate that was already issued - a run recovering from an
          // interrupted one - counts as the gateway's certificate changing.
          ctx.certificateObtained = true;

          // eslint-disable-next-line no-param-reassign
          task.output = PORT_80_PERMANENCE;

          // Save to gateway SSL directory
          return saveCertificateTask(config);
        },
      },
      {
        title: 'Update configuration',
        enabled: (ctx) => ctx.configurationUpdateRequired,
        task: async () => {
          config.set('platform.gateway.ssl.enabled', true);
          config.set('platform.gateway.ssl.provider', 'letsencrypt');
        },
      },
    ], {
      rendererOptions: {
        showErrorMessage: true,
      },
    });
  }

  return obtainLetsEncryptCertificateTask;
}
