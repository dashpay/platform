import { NPM_MIGRATION } from '../update/autoUpdateScheduler.js';
import { Prescription, SEVERITY } from './Prescription.js';
import Problem from './Problem.js';
import { ACTIVATION_REASON } from '../update/probeActivationState.js';
import { sanitizeDetail } from '../ssl/renewal-failure.js';

/**
 * The dashmate commands that change a node. Every other one an analyser prints
 * - doctor, status, logs - only reads, and runs the same with any version.
 */
const NODE_CHANGING_COMMAND = /\bdashmate (?:ssl obtain|config set|start|restart|update|setup|reset)\b/;

/**
 * Terminal colour codes, which sit between the words of a highlighted command.
 */
// eslint-disable-next-line no-control-regex -- matching them is the point
const COLOUR_CODES = /\u001B\[[0-9;]*m/g;

/**
 * Whether a newer dashmate wrote the config file than the one whose samples
 * these are.
 *
 * @param {Object|undefined} activation
 * @return {boolean}
 */
function isConfigFormatAhead(activation) {
  return activation?.migration?.reason === ACTIVATION_REASON.CONFIG_FORMAT_AHEAD;
}

/**
 * The dashmate that collected the samples, as an operator reads it.
 *
 * A report analysed with `doctor --samples` came from someone else, so the
 * version is stripped of anything a terminal would act on before it is printed.
 *
 * @param {*} version
 * @return {string}
 */
function describeCollectingDashmate(version) {
  const sanitized = typeof version === 'string' ? sanitizeDetail(version).slice(0, 64) : '';

  return sanitized ? `dashmate ${sanitized}` : 'this dashmate';
}

/**
 * @param {analyseSystemResources} analyseSystemResources
 * @param {analyseServiceContainers} analyseServiceContainers
 * @param {analyseConfig} analyseConfig
 * @param {analyseGatewayCertificate} analyseGatewayCertificate
 * @param {analyseCore} analyseCore
 * @param {analysePlatform} analysePlatform
 * @param {analyseActivation} analyseActivation
 * @return {analyseSamples}
 */
export default function analyseSamplesFactory(
  analyseSystemResources,
  analyseServiceContainers,
  analyseConfig,
  analyseGatewayCertificate,
  analyseCore,
  analysePlatform,
  analyseActivation,
) {
  /**
   * Name the dashmate that can carry out a problem's commands, when it is not
   * the one that collected the samples.
   *
   * A config file written by a newer dashmate is one this dashmate refuses to
   * change, and restarting a node with it takes the node back to older
   * services. Each analyser words its repair as though this dashmate could run
   * it, so the lead is added here, once, to every problem whose repair changes
   * the node - and to nothing that only reads, or has no command at all.
   *
   * @param {Problem[]} problems
   * @param {Object|undefined} activation
   * @return {Problem[]}
   */
  function leadWithNewerDashmate(problems, activation) {
    if (!isConfigFormatAhead(activation)) {
      return problems;
    }

    const lead = `Run the commands below with the newer dashmate that wrote the config file, not with ${
      describeCollectingDashmate(activation.dashmateVersion)} (\`which -a dashmate\` lists every copy).`;

    return problems.map((problem) => {
      const solution = problem.getSolution();

      if (typeof solution !== 'string'
        || !NODE_CHANGING_COMMAND.test(solution.replace(COLOUR_CODES, ''))) {
        return problem;
      }

      return new Problem(
        problem.getDescription(),
        `${lead}\n\n${solution}`,
        problem.getSeverity(),
      );
    });
  }

  /**
   * @typedef {Function} analyseSamples
   * @param {Samples} samples
   * @return {Prescription}
   */
  function analyseSamples(samples) {
    const problems = [];

    if (samples.getSystemInfo()?.dashmateInstallMethod === 'npm') {
      problems.push(new Problem('npm installs cannot receive verified automatic updates.', NPM_MIGRATION, SEVERITY.LOW));
    }

    // System resources
    problems.push(...analyseSystemResources(samples));

    // Docker
    const dockerError = samples.getStringifiedDockerError();
    if (dockerError) {
      problems.push(new Problem(
        'Docker installation error',
        dockerError,
        SEVERITY.HIGH,
      ));
    }

    problems.push(...analyseServiceContainers(samples));

    problems.push(...analyseConfig(samples));

    problems.push(...analyseGatewayCertificate(samples));

    problems.push(...analyseCore(samples));

    problems.push(...analysePlatform(samples));

    // The activation finding already says which dashmate to run, so it is the
    // one problem the lead is not added to.
    return new Prescription([
      ...leadWithNewerDashmate(problems, samples.getActivation()),
      ...analyseActivation(samples),
    ]);
  }

  return analyseSamples;
}
