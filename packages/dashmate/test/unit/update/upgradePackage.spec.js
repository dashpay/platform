import { promises as fsPromises } from 'fs';
import os from 'os';
import path from 'path';
import { fileURLToPath } from 'url';

import { INSTALL_METHODS } from '../../../src/update/detectInstallMethod.js';
import upgradePackage, {
  assertArgv,
  PackageUpgradeError,
  PACKAGE_STATE,
  ROOT_ACCESS,
  UPGRADE_STEP,
} from '../../../src/update/upgradePackage.js';

const APT_GET = '/usr/bin/apt-get';
const SUDO = '/usr/bin/sudo';
const MODULE_PATH = fileURLToPath(new URL('../../../src/update/upgradePackage.js', import.meta.url));

const NPM_PREFIX = '/home/dash/.nvm/versions/node/v20.11.0';
const NPM_PATH = `${NPM_PREFIX}/bin/npm`;
const NPM_BIN_PATH = `${NPM_PREFIX}/bin/dashmate`;
const NPM_MANIFEST_PATH = `${NPM_PREFIX}/lib/node_modules/dashmate/package.json`;
const NODE_EXEC_PATH = `${NPM_PREFIX}/bin/node`;

const VERSION = '4.2.0';
const DEB_VERSION = '4.2.0-1';
const REGISTRY_URL = 'https://registry.npmjs.org/';
const NPM_INSTALL_MANUALLY = `npm install -g --prefix ${NPM_PREFIX} --registry ${REGISTRY_URL} dashmate@${VERSION}`;

/**
 * An environment of the kind a real operator shell hands us: the variables the module must pass
 * through, and the ones it must never let reach a package manager.
 */
const HOSTILE_ENV = {
  HOME: '/home/dash',
  LANG: 'ru_RU.UTF-8',
  PATH: '/tmp/evil:/usr/bin',
  APT_CONFIG: '/tmp/evil/apt.conf',
  NODE_OPTIONS: '--require /tmp/evil/preload.js',
  NODE_PATH: '/tmp/evil/modules',
  LD_PRELOAD: '/tmp/evil/lib.so',
  LD_LIBRARY_PATH: '/tmp/evil',
  DEBIAN_FRONTEND: 'readline',
};

/**
 * @param {Object} [overrides]
 * @return {Object}
 */
function commandResult(overrides = {}) {
  return {
    exitCode: 0, stdout: '', stderr: '', signal: null, spawnError: null, ...overrides,
  };
}

describe('upgradePackage', () => {
  let runCommand;
  let runInteractiveCommand;
  let pathExists;
  let readFile;

  /**
   * Every argv the module handed to a subprocess seam, in order.
   *
   * @return {Array<{file: string, args: string[], options: Object}>}
   */
  function invocations() {
    return [...runCommand.getCalls(), ...runInteractiveCommand.getCalls()]
      .map((call) => ({ file: call.args[0], args: call.args[1], options: call.args[2] }));
  }

  /**
   * @param {string} file
   * @return {Array<{file: string, args: string[], options: Object}>}
   */
  function invocationsOf(file) {
    return invocations().filter((invocation) => invocation.file === file);
  }

  /**
   * @param {Object} [overrides]
   * @return {Promise<Object>}
   */
  function upgrade(overrides = {}) {
    return upgradePackage({
      installMethod: INSTALL_METHODS.NPM,
      npmGlobalPrefix: NPM_PREFIX,
      version: VERSION,
      expectedDebVersion: DEB_VERSION,
      binPath: NPM_BIN_PATH,
      platform: 'linux',
      euid: 1000,
      env: HOSTILE_ENV,
      nodeExecPath: NODE_EXEC_PATH,
      runCommand,
      runInteractiveCommand,
      pathExists,
      readFile,
      ...overrides,
    });
  }

  beforeEach(function beforeEach() {
    runCommand = this.sinon.stub().resolves(commandResult());
    runInteractiveCommand = this.sinon.stub().resolves(commandResult());
    pathExists = this.sinon.stub().resolves(false);
    readFile = this.sinon.stub().rejects(Object.assign(new Error('ENOENT'), { code: 'ENOENT' }));
  });

  describe('npm', () => {
    /**
     * @param {Object} [overrides]
     * @return {Promise<Object>}
     */
    function upgradeNpm(overrides = {}) {
      return upgrade({
        installMethod: INSTALL_METHODS.NPM,
        expectedDebVersion: null,
        binPath: NPM_BIN_PATH,
        npmGlobalPrefix: NPM_PREFIX,
        rootAccess: null,
        ...overrides,
      });
    }

    beforeEach(() => {
      pathExists.withArgs(NPM_PATH).resolves(true);
    });

    it('should install the requested version globally and read the installed version back', async () => {
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ name: 'dashmate', version: VERSION }));

      const result = await upgradeNpm();

      expect(result.method).to.equal(INSTALL_METHODS.NPM);
      expect(result.packageState).to.equal(PACKAGE_STATE.UPGRADED);
      expect(result.installedVersion).to.equal(VERSION);
      expect(result.versionScheme).to.equal('semver');
      expect(result.elevation).to.equal(ROOT_ACCESS.NONE);

      const [npm] = invocationsOf(NPM_PATH);

      expect(npm.args).to.deep.equal([
        'install', '-g', '--prefix', NPM_PREFIX, '--registry', REGISTRY_URL, `dashmate@${VERSION}`,
      ]);
    });

    it('should release the lease when npm cannot be launched', async () => {
      let held = false;
      const authorizeBeforeLaunch = async () => {
        expect(pathExists.calledWith(NPM_PATH)).to.equal(true);
        held = true;
        return {
          assertHeld: () => expect(held).to.equal(true),
          release: () => { held = false; },
        };
      };
      runCommand.withArgs(NPM_PATH).callsFake(() => {
        expect(held).to.equal(true);
        throw new Error('npm cannot start');
      });
      await expect(upgradeNpm({ authorizeBeforeLaunch })).to.be.rejectedWith('npm cannot start');
      expect(held).to.equal(false);
    });

    it('should verify the upgrade by running the installed binary when the manifest cannot be read', async () => {
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({
        stdout: 'dashmate/4.2.0 linux-x64 node-v20.11.0',
      }));

      const result = await upgradeNpm();

      expect(result.installedVersion).to.equal(VERSION);
      expect(result.verifiedBy).to.equal(`${NPM_BIN_PATH} --version`);
      expect(invocationsOf(NPM_BIN_PATH)[0].options.env.PATH.split(':')[0]).to.equal(path.dirname(NODE_EXEC_PATH));
    });

    it('should install from the selected registry in the prefix verification reads', async () => {
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ version: VERSION }));
      const registryUrl = 'https://mirror.example.com/npm/';

      await upgradeNpm({ registryUrl });

      expect(invocationsOf(NPM_PATH)[0].args).to.deep.equal([
        'install', '-g', '--prefix', NPM_PREFIX, '--registry', registryUrl, `dashmate@${VERSION}`,
      ]);
      expect(readFile).to.have.been.calledOnceWith(NPM_MANIFEST_PATH);
    });

    it('should preserve a prefix containing spaces and Unicode in npm arguments and recovery', async () => {
      const prefix = '/home/dash/Préfixe npm';
      pathExists.withArgs(path.join(prefix, 'bin', 'npm')).resolves(true);
      runCommand.withArgs(path.join(prefix, 'bin', 'npm')).resolves(commandResult({ exitCode: 1 }));

      const error = await expect(upgradeNpm({ npmGlobalPrefix: prefix, binPath: null }))
        .to.be.rejectedWith(PackageUpgradeError);

      expect(error.instructions).to.include(
        `npm install -g --prefix '${prefix}' --registry ${REGISTRY_URL} dashmate@${VERSION}`,
      );
      expect(runCommand.firstCall.args[1]).to.include(prefix);
    });

    it('should allow npm upgrades as root', async () => {
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ version: VERSION }));

      const result = await upgradeNpm({ euid: 0 });

      expect(result.elevation).to.equal(ROOT_ACCESS.ALREADY_ROOT);
      expect(result.warnings).to.deep.equal([]);
    });

    it('should fail when npm exits 0 but the installed version is not the one requested', async () => {
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ version: '4.1.0' }));

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VERIFY_INSTALLED_VERSION);
      expect(error.packageState).to.equal(PACKAGE_STATE.UNAPPROVED);
      expect(error.installedVersion).to.equal('4.1.0');
    });

    it('should not report an upgrade it could not verify as done, and not call it broken either', async () => {
      const error = await expect(upgradeNpm({ binPath: null }))
        .to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VERIFY_INSTALLED_VERSION);
      expect(error.packageState).to.equal(PACKAGE_STATE.UNVERIFIED);
      expect(error.message).to.include('probably did happen');
    });

    it('should keep the unprivileged command and give ownership guidance on EACCES instead of suggesting sudo npm', async () => {
      runCommand.withArgs(NPM_PATH).resolves(commandResult({
        exitCode: 243,
        stderr: 'npm ERR! code EACCES\nnpm ERR! syscall mkdir\nnpm ERR! path /usr/lib/node_modules/dashmate',
      }));
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({ stdout: 'dashmate/4.1.0 linux-x64' }));

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.NPM_INSTALL);
      expect(error.instructions).to.deep.equal([NPM_INSTALL_MANUALLY]);
      expect(error.message).to.not.include('sudo npm');
      expect(error.message).to.include('ownership');
      expect(error.message).to.include('nvm');
      expect(error.packageState).to.equal(PACKAGE_STATE.INTACT);
    });

    it('should never recommend sudo npm when EPERM or permission text appears in npm output', async () => {
      runCommand.withArgs(NPM_PATH).resolves(commandResult({
        exitCode: 1,
        stderr: 'npm ERR! code EPERM\nnpm ERR! Registry error: permission denied',
      }));
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({ stdout: 'dashmate/4.1.0 linux-x64' }));

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.instructions).to.deep.equal([NPM_INSTALL_MANUALLY]);
      expect(error.message).to.not.include('sudo npm');
    });

    it('should print the plain form of the command when npm failed for another reason', async () => {
      runCommand.withArgs(NPM_PATH).resolves(commandResult({
        exitCode: 1,
        stderr: 'npm ERR! code ETARGET\nnpm ERR! notarget No matching version found for dashmate@4.2.0',
      }));
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({ stdout: 'dashmate/4.1.0 linux-x64' }));

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.instructions).to.deep.equal([NPM_INSTALL_MANUALLY]);
      expect(error.message).to.include('No matching version found');
    });

    it('should not repeat the same command twice in what it tells the operator to run', async () => {
      runCommand.withArgs(NPM_PATH).resolves(commandResult({ exitCode: 1, stderr: 'npm ERR! network timeout' }));
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({ exitCode: 127 }));

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.packageState).to.equal(PACKAGE_STATE.UNCERTAIN);
      expect(error.instructions).to.deep.equal([NPM_INSTALL_MANUALLY]);
    });

    it('should never retry a failed global install', async () => {
      runCommand.withArgs(NPM_PATH).resolves(commandResult({ exitCode: 1, stderr: 'npm ERR! network timeout' }));
      runCommand.withArgs(NPM_BIN_PATH).resolves(commandResult({ stdout: 'dashmate/4.1.0 linux-x64' }));

      await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(invocationsOf(NPM_PATH)).to.have.lengthOf(1);
    });

    it('should never ask sudo for anything on the npm path', async () => {
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ version: VERSION }));

      await upgradeNpm();

      expect(invocationsOf(SUDO)).to.have.lengthOf(0);
      expect(runInteractiveCommand).to.have.not.been.called();
    });

    it('should never install globally without a detected destination', async () => {
      const error = await expect(upgradeNpm({ npmGlobalPrefix: null }))
        .to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
      expect(runCommand).to.have.not.been.called();
    });

    it('should reject an invalid install registry before running npm', async () => {
      const error = await expect(upgradeNpm({ registryUrl: 'http://mirror.example.com/npm/' }))
        .to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
      expect(runCommand).to.have.not.been.called();
    });

    it('should let verbose npm finish and keep the end of its diagnostic', async () => {
      const prefix = await fsPromises.mkdtemp(path.join(os.tmpdir(), 'dashmate-npm-test-'));

      try {
        const bin = path.join(prefix, 'bin');
        await fsPromises.mkdir(bin);
        await fsPromises.writeFile(path.join(bin, 'npm'), `#!${process.execPath}
const verbose = 'x'.repeat(9 * 1024 * 1024);
process.stdout.write(verbose);
process.stderr.write(verbose + '\\nfinal npm diagnostic');
process.exitCode = 17;
`, { mode: 0o755 });
        pathExists.withArgs(path.join(bin, 'npm')).resolves(true);

        const error = await expect(upgradeNpm({
          npmGlobalPrefix: prefix, binPath: null, runCommand: undefined,
        })).to.be.rejectedWith(PackageUpgradeError);

        expect(error.exitCode).to.equal(17);
        expect(error.packageState).to.equal(PACKAGE_STATE.UNVERIFIED);
        expect(error.output).to.include('final npm diagnostic');
        expect(error.output.length).to.be.below(5000);
      } finally {
        await fsPromises.rm(prefix, { recursive: true });
      }
    });

    it('should refuse to look npm up on PATH when it cannot be found beside the installation', async () => {
      pathExists.resolves(false);
      pathExists.withArgs(NPM_PATH).resolves(false);

      const error = await expect(upgradeNpm()).to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.LOCATE_NPM);
      expect(error.packageState).to.equal(PACKAGE_STATE.UNCHANGED);
      expect(error.instructions).to.deep.equal([NPM_INSTALL_MANUALLY]);
    });
  });

  describe('input validation', () => {
    const malformedVersions = [
      'git+https://evil.example/dashmate.git',
      'file:/tmp/dashmate',
      'npm:dashmate@1.0.0',
      'https://evil.example/dashmate.tgz',
      'latest',
      '4.2.0 --registry=http://evil.example',
      '4.2.0;reboot',
      '4.2.0`id`',
      '$(id)',
      '../../../etc/passwd',
      'v4.2.0',
      '4.2',
      '4.2.0+build.1',
      '',
      null,
      undefined,
      42,
      { toString: () => '4.2.0' },
    ];

    malformedVersions.forEach((version) => {
      it(`should refuse ${JSON.stringify(version)} before running any subprocess`, async () => {
        const error = await expect(upgrade({ version })).to.be.rejectedWith(PackageUpgradeError);

        expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
        expect(error.packageState).to.equal(PACKAGE_STATE.UNCHANGED);
        expect(runCommand).to.have.not.been.called();
        expect(runInteractiveCommand).to.have.not.been.called();
      });
    });

    it('should refuse a malformed version on the npm path, where it would become a package specifier', async () => {
      const error = await expect(upgrade({
        installMethod: INSTALL_METHODS.NPM,
        expectedDebVersion: null,
        version: 'git+https://evil.example/dashmate.git',
        rootAccess: null,
      })).to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
      expect(runCommand).to.have.not.been.called();
    });

    it('should refuse an install method it cannot drive', async () => {
      const error = await expect(upgrade({ installMethod: INSTALL_METHODS.TARBALL }))
        .to.be.rejectedWith(PackageUpgradeError);

      expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
      expect(error.message).to.include('by hand');
      expect(runCommand).to.have.not.been.called();
    });

    [
      ['binPath', 'relative/dashmate'],
      ['binPath', '/usr/lib/../lib/dashmate/bin/dashmate'],
      ['npmGlobalPrefix', 'usr/local'],
      ['nodeExecPath', 'node'],
    ].forEach(([option, value]) => {
      it(`should refuse ${option} of "${value}", which it would execute`, async () => {
        const error = await expect(upgrade({ [option]: value })).to.be.rejectedWith(PackageUpgradeError);

        expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
        expect(runCommand).to.have.not.been.called();
      });
    });

    [
      ['installTimeoutMs', -1],
      ['installTimeoutMs', Number.NaN],
    ].forEach(([option, value]) => {
      it(`should refuse ${option} of ${JSON.stringify(value)}`, async () => {
        const error = await expect(upgrade({ [option]: value })).to.be.rejectedWith(PackageUpgradeError);

        expect(error.step).to.equal(UPGRADE_STEP.VALIDATE_INPUT);
        expect(runCommand).to.have.not.been.called();
      });
    });

    it('should give npm the node that is running dashmate rather than one found on PATH', async () => {
      pathExists.withArgs(NPM_PATH).resolves(true);
      readFile.withArgs(NPM_MANIFEST_PATH).resolves(JSON.stringify({ version: VERSION }));

      await upgrade({
        installMethod: INSTALL_METHODS.NPM,
        expectedDebVersion: null,
        binPath: NPM_BIN_PATH,
        npmGlobalPrefix: NPM_PREFIX,
        rootAccess: null,
      });

      const [npm] = invocationsOf(NPM_PATH);

      expect(npm.options.env.PATH).to.equal(`${path.dirname(NODE_EXEC_PATH)}:/usr/sbin:/usr/bin:/sbin:/bin`);
      expect(npm.options.env.HOME).to.equal('/home/dash');
      expect(Object.keys(npm.options.env)).to.not.include('NODE_OPTIONS');
    });
  });

  describe('subprocess discipline', () => {
    it('should not build any command through a shell', async () => {
      // The seams are stubbed in every other test, so the source itself is what pins this:
      // one exec() or one shell: true anywhere below would make every argv guarantee moot.
      const source = await fsPromises.readFile(MODULE_PATH, 'utf8');

      expect(source).to.not.match(/\bshell\b\s*:/);
      expect(source).to.not.match(/(?<!execFile)(?<!\.)\bexec\s*\(/);
      expect(source).to.not.match(/\bexecSync\b/);
      expect(source).to.not.match(/\bspawnSync\b/);
      expect(source).to.not.match(/\bchildProcess\.exec\b/);
    });

    it('should refuse an executable that is not named by absolute path', () => {
      expect(() => assertArgv('apt-get', ['install'])).to.throw(TypeError, 'absolute path');
      expect(() => assertArgv(null, [])).to.throw(TypeError);
    });

    it('should refuse an argument that is not a plain single-line string', () => {
      expect(() => assertArgv(APT_GET, ['install', 'dashmate\nrm -rf /'])).to.throw(TypeError);
      expect(() => assertArgv(APT_GET, ['install', `x${String.fromCharCode(0)}`])).to.throw(TypeError);
      expect(() => assertArgv(APT_GET, ['install', 42])).to.throw(TypeError);
      expect(() => assertArgv(APT_GET, 'install')).to.throw(TypeError);
      expect(() => assertArgv(APT_GET, ['install', '--only-upgrade'])).to.not.throw();
    });
  });
});
