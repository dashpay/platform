import analyseSamplesFactory from '../../../src/doctor/analyseSamplesFactory.js';
import Problem from '../../../src/doctor/Problem.js';
import { SEVERITY } from '../../../src/doctor/Prescription.js';
import Samples from '../../../src/doctor/Samples.js';
import { ACTIVATION_REASON } from '../../../src/update/probeActivationState.js';

describe('analyseSamplesFactory', () => {
  const LEAD = 'Run the commands below with the newer dashmate that wrote the config file';

  let samples;
  let analyseCertificate;
  let analyseActivation;
  let analyseSamples;

  /**
   * @param {Object} [migration]
   * @return {Object}
   */
  const activation = (migration = {}) => ({
    dashmateVersion: '5.2.0',
    migration: {
      state: 'unknown',
      reason: ACTIVATION_REASON.CONFIG_FORMAT_AHEAD,
      message: 'Config file is in format 5.2.1, which is newer than the 5.2.0 this dashmate produces',
      ...migration,
    },
    configs: [],
  });

  /**
   * @return {Problem[]}
   */
  const analyse = () => analyseSamples(samples).getOrderedProblems();

  beforeEach(function beforeEach() {
    samples = new Samples();

    analyseCertificate = this.sinon.stub().returns([]);
    analyseActivation = this.sinon.stub().returns([]);

    const none = () => [];

    analyseSamples = analyseSamplesFactory(
      none,
      none,
      none,
      analyseCertificate,
      none,
      none,
      analyseActivation,
    );
  });

  it('should advise Debian npm users how to enroll in verified updates at low severity', () => {
    samples.setSystemInfo({ dashmateInstallMethod: 'npm' });
    const [problem] = analyse();
    expect(problem.getSolution()).to.include('npm uninstall -g dashmate');
    expect(problem.getSeverity()).to.equal(SEVERITY.LOW);
  });

  // The config file was written by a newer dashmate, and this one refuses to
  // change it - so a command that changes the node, printed by this one, fails
  // when it is run, or takes the node back to older services. The newer one is
  // the only binary that can carry it out.
  describe('when a newer dashmate wrote the config file', () => {
    beforeEach(() => {
      samples.setActivation(activation());
    });

    it('should say which dashmate runs a command that changes the node', () => {
      analyseCertificate.returns([new Problem(
        'The installed certificate expired',
        'Get a working certificate:\ndashmate ssl obtain --config mainnet',
        SEVERITY.HIGH,
      )]);

      const [problem] = analyse();

      expect(problem.getSolution()).to.match(new RegExp(`^${LEAD}`));
      expect(problem.getSolution()).to.contain('not with dashmate 5.2.0');
      expect(problem.getSolution()).to.contain('which -a dashmate');
      expect(problem.getSolution()).to.contain('dashmate ssl obtain --config mainnet');
      expect(problem.getDescription()).to.equal('The installed certificate expired');
      expect(problem.getSeverity()).to.equal(SEVERITY.HIGH);
    });

    [
      'dashmate config set externalIp 198.51.100.7',
      'dashmate start --config mainnet',
      'dashmate restart --config mainnet --platform',
      'dashmate update --config mainnet',
      'dashmate setup',
      'dashmate reset --config mainnet',
    ].forEach((command) => {
      it(`should lead with it for ${command.split(' ').slice(0, 3).join(' ')}`, () => {
        analyseCertificate.returns([new Problem('problem', `Run:\n${command}`, SEVERITY.MEDIUM)]);

        const [problem] = analyse();

        expect(problem.getSolution()).to.match(new RegExp(`^${LEAD}`));
      });
    });

    // Nothing to run, or nothing that changes anything: the older dashmate
    // runs a read-only command as well as the newer one, and a lead above
    // advice with no command points at nothing.
    [
      ['no command', 'Nothing was requested from the certificate authority on that attempt.'],
      ['a read-only command', 'Check whether one arrived:\ndashmate doctor --config mainnet'],
      ['a status command', 'Check it is running: dashmate status --config mainnet platform'],
    ].forEach(([name, solution]) => {
      it(`should leave a problem with ${name} as it is`, () => {
        analyseCertificate.returns([new Problem('problem', solution, SEVERITY.HIGH)]);

        const [problem] = analyse();

        expect(problem.getSolution()).to.equal(solution);
      });
    });

    it('should not lead the activation finding, which already says it', () => {
      const solution = 'Do not restart the nodes on this host with dashmate 5.2.0.\n'
        + 'Run the newer dashmate that wrote the config file, or upgrade this one to it.\n'
        + 'dashmate restart --config mainnet';

      analyseActivation.returns([new Problem('ahead', solution, SEVERITY.MEDIUM)]);

      const [problem] = analyse();

      expect(problem.getSolution()).to.equal(solution);
    });

    it('should find the command through terminal colours', () => {
      const escape = String.fromCharCode(27);

      analyseCertificate.returns([new Problem(
        'problem',
        `Get one:\n${escape}[1m${escape}[96mdashmate ssl obtain --config mainnet${escape}[39m${escape}[22m`,
        SEVERITY.HIGH,
      )]);

      const [problem] = analyse();

      expect(problem.getSolution()).to.match(new RegExp(`^${LEAD}`));
    });

    // A report analysed with `doctor --samples` came from someone else, and
    // the version is the one free text the lead prints from it.
    it('should not print terminal escapes from the version that collected the samples', () => {
      const escape = String.fromCharCode(27);

      samples.setActivation({ ...activation(), dashmateVersion: `5.2.0${escape}[2J${escape}]0;x` });
      analyseCertificate.returns([new Problem('problem', 'dashmate ssl obtain', SEVERITY.HIGH)]);

      const [problem] = analyse();

      expect(problem.getSolution()).to.not.contain(escape);
      expect(problem.getSolution()).to.contain('not with dashmate 5.2.0');
    });

    [undefined, null, 42, '', '   '].forEach((dashmateVersion) => {
      it(`should still lead without a usable version (${JSON.stringify(dashmateVersion)})`, () => {
        samples.setActivation({ ...activation(), dashmateVersion });
        analyseCertificate.returns([new Problem('problem', 'dashmate ssl obtain', SEVERITY.HIGH)]);

        const [problem] = analyse();

        expect(problem.getSolution()).to.contain('not with this dashmate');
      });
    });
  });

  describe('when the config file is not ahead of this dashmate', () => {
    [
      ['no activation sample', undefined],
      ['a current config file', activation({ state: 'activated', reason: ACTIVATION_REASON.CONFIG_FORMAT_CURRENT })],
      ['a malformed sample', { dashmateVersion: '5.2.0' }],
    ].forEach(([name, sample]) => {
      it(`should leave every problem as it is with ${name}`, () => {
        samples.setActivation(sample);

        const solution = 'Get a working certificate:\ndashmate ssl obtain --config mainnet';

        analyseCertificate.returns([new Problem('problem', solution, SEVERITY.HIGH)]);

        const [problem] = analyse();

        expect(problem.getSolution()).to.equal(solution);
      });
    });
  });
});
