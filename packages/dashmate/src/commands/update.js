import childProcess from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Flags } from '@oclif/core';
import chalk from 'chalk';
import dotenv from 'dotenv';
import { Listr } from 'listr2';
import semver from 'semver';

import {
  DASHMATE_VERSION, NETWORK_MAINNET, NETWORK_TESTNET, OUTPUT_FORMATS,
} from '../constants.js';
import ConfigBaseCommand from '../oclif/command/ConfigBaseCommand.js';
import MuteOneLineError from '../oclif/errors/MuteOneLineError.js';
import printArrayOfObjects from '../printers/printArrayOfObjects.js';
import CertificateUnresolvedError from '../ssl/errors/CertificateUnresolvedError.js';
import { describeStatus } from '../ssl/checkGatewayCertificateFactory.js';
import {
  reportUnresolved as reportUnresolved_,
  writeDiagnostics,
} from '../ssl/certificateReporting.js';
import isEnvironmentFlagSet from '../util/isEnvironmentFlagSet.js';
import isInteractiveSession from '../util/isInteractiveSession.js';
import restartUpdatedNode from '../update/restartUpdatedNode.js';

/**
 * Networks whose certificate has to be publicly trusted. Local and devnet nodes
 * are self-signed by design and disposable.
 */
const GATED_NETWORKS = [NETWORK_MAINNET, NETWORK_TESTNET];

export default class UpdateCommand extends ConfigBaseCommand {
  // The certificate check can obtain a certificate and record the provider that
  // issued it. Apply releases the configuration lock before a restart wait.
  static mutatesConfig = true;

  static description = 'Update node software';

  static flags = {
    ...ConfigBaseCommand.flags,
    apply: Flags.boolean({
      description: 'apply the installed dashmate version with a DKG-safe restart if needed',
      default: false,
    }),
    format: Flags.string({
      description: 'display output format',
      default: OUTPUT_FORMATS.PLAIN,
      options: Object.values(OUTPUT_FORMATS),
    }),
    'skip-certificate-check': Flags.boolean({
      description: 'do not act on the gateway certificate check. It still runs and still reports,'
        + ' but nothing is prompted, obtained or blocked. Also DASHMATE_SKIP_CERTIFICATE_CHECK',
      default: false,
    }),
    'non-interactive': Flags.boolean({
      description: 'never prompt. The certificate is checked and reported, nothing is obtained or'
        + ' changed. Also DASHMATE_NON_INTERACTIVE. Use CI=0 to prompt on a machine that exports CI',
      default: false,
    }),
  };

  async init() {
    // Keep the ordinary update on the base command's initialization path.
    if (this.argv?.some((arg) => arg === '--apply' || arg.startsWith('--apply='))) {
      const { flags } = await this.parse(this.constructor);
      this.parsedFlags = flags;

      if (flags.apply && process.geteuid?.() === 0) {
        // BaseCommand also loads .env before resolving the home directory.
        dotenv.config();
        const home = process.env.DASHMATE_HOME_DIR ?? path.resolve(os.homedir(), '.dashmate');
        const owner = fs.statSync(home, { throwIfNoEntry: false });

        if (owner && owner.uid !== 0) {
          let user = `UID ${owner.uid}`;
          try {
            user = childProcess.execFileSync('/usr/bin/id', ['-nu', String(owner.uid)], {
              encoding: 'utf8',
              stdio: ['ignore', 'pipe', 'ignore'],
            }).trim() || user;
          } catch {
            // A deleted or unavailable account can still own the directory.
          }
          throw new Error(`Dashmate home ${home} belongs to ${user}. Please run as ${user}; dashmate asks for sudo itself.`);
        }
      }
    }

    await super.init();
  }

  async catch(error) {
    if (!this.parsedFlags?.apply) {
      await super.catch(error);
    }
  }

  async finally(error) {
    if (!this.parsedFlags?.apply) {
      return super.finally(error);
    }

    let failure = error;
    try {
      await super.finally(error);
    } catch (cleanupError) {
      failure ??= cleanupError;
      if (error) {
        process.stderr.write(`${cleanupError.message}\n`);
      }
    }

    const node = {
      config: this.applyConfigName ?? this.parsedFlags.config ?? null,
      ...(failure
        ? { state: 'failed', message: failure.message }
        : this.appliedNode),
    };
    const ok = !failure && process.exitCode === 0;
    process.exitCode = ok ? 0 : 1;

    if (failure) {
      process.stderr.write(`${failure.message}\n`);
    }
    if (this.parsedFlags.format === OUTPUT_FORMATS.JSON) {
      const previousVersion = semver.valid(process.env.DASHMATE_UPDATED_FROM);
      this.log(JSON.stringify({
        ok,
        dashmate: {
          version: DASHMATE_VERSION,
          previousVersion,
          package: previousVersion ? 'upgraded' : 'not-requested',
        },
        images: this.appliedImages ?? [],
        node,
      }));
    } else if (!failure) {
      this.log(node.message ?? `Restarted ${node.config} with dashmate ${DASHMATE_VERSION}.`);
    }

    return undefined;
  }

  async applyUpdate(config, {
    docker, dockerCompose, assertPlatformCanStart, flags,
  }) {
    const repository = this.container.resolve('configFileRepository');
    // Save the authoritative config before rendering. On a lost lock, write
    // preserves a rescue copy and throws before any service file is touched.
    repository.write(this.container.resolve('configFile'));
    this.container.resolve('writeConfigTemplates')(config);
    repository.release();
    this.holdsConfigLock = false;

    if (this.pullError) {
      throw this.pullError;
    }
    if (this.pullResult.failed > 0) {
      throw new Error('The node was not restarted because some images failed to pull.');
    }

    return restartUpdatedNode(config, {
      docker,
      dockerCompose,
      assertPlatformCanStart,
      getServiceList: this.container.resolve('getServiceList'),
      homeDir: this.container.resolve('homeDir'),
      restartNodeTask: this.container.resolve('restartNodeTask'),
      flags,
    });
  }

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {docker} docker
   * @param {Config} config
   * @param {updateNode} updateNode
   * @param {checkGatewayCertificate} checkGatewayCertificate
   * @param {gatewayCertificateTask} gatewayCertificateTask
   * @param {DockerCompose} dockerCompose
   * @param {RenewalRecordRepository} renewalRecordRepository
   * @param {assertPlatformCanStart} assertPlatformCanStart
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    flags,
    docker,
    config,
    updateNode,
    checkGatewayCertificate,
    gatewayCertificateTask,
    dockerCompose,
    renewalRecordRepository,
    assertPlatformCanStart,
  ) {
    const {
      apply,
      format,
      verbose: isVerbose,
    } = flags;

    if (apply) {
      this.applyConfigName = config.getName();
    }

    const skipCertificateCheck = flags['skip-certificate-check'] === true
      || isEnvironmentFlagSet(process.env.DASHMATE_SKIP_CERTIFICATE_CHECK);

    const isGated = config.get('platform.enable') === true
      && GATED_NETWORKS.includes(config.get('network'));

    const interactive = isInteractiveSession({ flags });

    // A node whose Platform part is not set up (after `reset --platform
    // --hard`) is set up before it is updated, and setup obtains the
    // certificate. The certificate check is skipped until then: its remedies
    // (an obtain, `ssl obtain`) would configure TLS behind setup's back, and
    // setup would then refuse to run.
    const platformSetupError = await assertPlatformCanStart.findPendingSetup(config);

    if (platformSetupError !== null) {
      const heading = platformSetupError.canStart
        ? `Platform setup of ${config.getName()} did not finish`
        : `Platform of ${config.getName()} cannot run yet`;

      process.stderr.write(`${heading}: ${platformSetupError.problem ?? platformSetupError.message}.\n`
        + `${platformSetupError.remedy ?? ''}\n`
        + `${isGated ? 'The gateway certificate check is skipped until then.\n' : ''}\n`);
    }

    const reportUnresolved = (verdict, obtainAttemptFailed = false) => reportUnresolved_({
      config,
      verdict,
      dockerCompose,
      renewalRecordRepository,
      pull: this.pullResult ?? null,
      obtainAttemptFailed,
    });

    // A prompt that leaks past the interactivity guard neither throws nor
    // settles: the event loop simply drains and the process exits 0 with
    // nothing done. Failing closed here turns that silence into an exit code.
    process.exitCode = 1;

    // Both handlers are attached the moment the pull is created, so the minutes
    // the certificate task may spend at a prompt are not a window in which an
    // unhandled rejection can take the process down. updateNode is async and
    // calls getServiceList synchronously, and docker.pull can throw
    // synchronously inside its executor, so this promise really can reject.
    const settled = updateNode(config).then(
      (info) => ({ ok: true, info }),
      (error) => ({ ok: false, error }),
    );

    let pullReported = false;

    const reportPull = async () => {
      if (pullReported) {
        return;
      }
      pullReported = true;

      const result = await settled;

      if (!result.ok) {
        // Nothing was fetched at all - not a per-image failure, which resolves
        // as an error row and is reported further down. Retained so it can be
        // raised once the certificate has had its say: returning quietly here
        // hands `update && start` a node whose images were never downloaded,
        // with no exit code for the caller to catch.
        this.pullResult = { ok: false, failed: 0, total: 0 };
        this.pullError = result.error;

        return;
      }

      this.pullResult = {
        ok: true,
        failed: result.info.filter(({ updated }) => updated === 'error').length,
        total: result.info.length,
      };

      const colors = {
        updated: chalk.yellow,
        'up to date': chalk.green,
        'built locally': chalk.gray,
        error: chalk.red,
      };

      const rows = result.info.map(({
        name, title, updated, image, error,
      }) => (format === OUTPUT_FORMATS.PLAIN
        ? { Service: title, Image: image, Updated: colors[updated](updated) }
        : {
          name, title, updated, image, error,
        }));
      if (apply && format === OUTPUT_FORMATS.JSON) {
        this.appliedImages = rows;
      } else {
        printArrayOfObjects(rows, format);
      }

      const failedServices = result.info.filter(({ updated }) => updated === 'error');

      if (failedServices.length > 0) {
        const reasons = failedServices
          .map(({ title, image, error }) => `  ${title} (${image}): ${error}`)
          .join('\n');

        // Reported on stderr so machine-readable output on stdout stays parseable
        // eslint-disable-next-line no-console
        console.error(`\nFailed to update ${failedServices.length} of ${result.info.length} images:\n\n${reasons}\n`);
      }
    };

    const tasks = new Listr(
      [
        {
          title: 'Gateway certificate',
          enabled: () => isGated && platformSetupError === null,
          task: gatewayCertificateTask(config, { interactive, skipCertificateCheck }),
        },
        {
          title: 'Update node software',
          task: () => reportPull(),
        },
      ],
      {
        // The certificate task signals an unresolved certificate by throwing,
        // because throwing is the only way to render a listr2 task as failed.
        // Without this the throw would skip the pull report entirely, hiding
        // the table - including any image that failed to download.
        exitOnError: false,
        // Interactivity beats --verbose: the verbose renderer manages no prompt
        // area, and -v is exactly what an operator adds when the check has just
        // failed.
        renderer: (format === OUTPUT_FORMATS.JSON && 'silent')
          || (interactive && 'default')
          || (isVerbose && 'verbose')
          || 'default',
        rendererOptions: {
          showTimer: isVerbose,
          clearOutput: false,
          collapse: false,
          showSubtasks: true,
          removeEmptyLines: false,
        },
      },
    );

    const context = {};

    try {
      await tasks.run(context);
    } finally {
      // Covers what task 2 cannot: an exception from run() itself, or from the
      // reporting path. The guard makes the second call harmless, and the table
      // is rendered before any failure is reported either way.
      await reportPull();
    }

    // listr2 wraps what a task threw, so the sentinel is one level down.
    const errors = (tasks.err ?? []).map((error) => error?.error ?? error);
    const unresolved = errors.find((error) => error instanceof CertificateUnresolvedError);
    const unexpected = errors.find((error) => !(error instanceof CertificateUnresolvedError));

    // Keep the certificate diagnostics separate from the JSON report.
    if (format === OUTPUT_FORMATS.JSON && context.certificate) {
      writeDiagnostics(context.certificate, config, {
        // Not `skipped`: that name belongs to the verdict's list of checks that
        // could not run, and an extra field of the same name overwrites it.
        enforcementSkipped: context.certificateSkipped === true,
        pull: this.pullResult ?? null,
      });
    }

    (context.certificateWarnings ?? []).forEach((warning) => {
      process.stderr.write(`${warning}\n\n`);
    });

    if (context.certificateSkipped) {
      process.stderr.write(`Gateway certificate enforcement was skipped.`
        + ` The check still ran, and the certificate ${describeStatus(context.certificate.status)}.\n\n`);
    }

    if (context.certificateSuccess) {
      process.stderr.write(`${context.certificateSuccess}\n`);
    }

    // A lost lock, a failed reload or a programming error is a real failure and
    // must not be reduced to a certificate message. exitOnError would otherwise
    // have swallowed it.
    if (unexpected) {
      // A pull that fetched nothing renders no table and carries no message of
      // its own - it is raised further down instead. Only one error can be
      // thrown, so without saying it here the operator is told the certificate
      // failed and never learns their images never arrived. One Docker daemon
      // being down produces both at once.
      if (this.pullError) {
        process.stderr.write(`Images could not be pulled: ${this.pullError.message}\n\n`);
      }

      throw unexpected;
    }

    // Printed before either failure is raised, so an operator whose node has
    // both problems still gets the remediation for the one they can act on.
    if (unresolved) {
      await reportUnresolved(
        unresolved.getVerdict(),
        Boolean(context.certificateObtainError),
      );
    }

    if (apply) {
      this.appliedNode = await this.applyUpdate(config, {
        docker, dockerCompose, assertPlatformCanStart, flags,
      });
      process.exitCode = unresolved ? 1 : 0;

      return;
    }

    // A pull that fetched nothing is what this command exists to do, so it
    // outranks the certificate: the caller has to see a non-zero exit and the
    // reason, not a muted certificate message.
    if (this.pullError) {
      throw this.pullError;
    }

    if (unresolved) {
      throw new MuteOneLineError(unresolved);
    }

    // An image that failed to download is reported as a row in the table rather
    // than thrown, so the exit code is the only thing that tells a caller apart
    // an update that fetched everything from one that fetched some of it.
    process.exitCode = this.pullResult?.failed > 0 ? 1 : 0;
  }
}
