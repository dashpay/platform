import chalk from 'chalk';

/**
 * Where every emergency switch stands, as `drive-abci emergency-switches` prints it. Drive
 * decides the list of switches, their names and whether each is paused or off; dashmate only
 * prints them.
 *
 * @typedef {Object} EmergencySwitchReport
 * @property {number} protocolVersion
 * @property {number} blockHeight
 * @property {number} blockTimeMs
 * @property {Array<{
 *   emergencySwitch: string,
 *   id: number,
 *   flippedEvonodes: number,
 *   totalEvonodes: number,
 *   pauseTiersFired: number,
 *   pausedUntilMs: number|null,
 *   offSinceMs: number|null,
 *   off: boolean,
 *   paused: boolean,
 * }>} switches
 */

/**
 * Read the report from the output of `drive-abci emergency-switches`
 *
 * @param {string} output
 * @returns {EmergencySwitchReport|null} null when the output holds no report
 */
export function parseEmergencySwitchReport(output) {
  if (typeof output !== 'string') {
    return null;
  }

  // The report is the last line. Anything a logger configured to write to stdout printed
  // comes before it.
  const lines = output.trim().split('\n');
  const lastLine = lines[lines.length - 1];

  let report;
  try {
    report = JSON.parse(lastLine);
  } catch {
    return null;
  }

  if (!report || !Array.isArray(report.switches)) {
    return null;
  }

  return report;
}

/**
 * @param {number} timeMs
 * @returns {string}
 */
function formatTime(timeMs) {
  return new Date(timeMs).toISOString().replace('T', ' ').replace(/\.\d+Z$/, ' UTC');
}

/**
 * @param {EmergencySwitchReport['switches'][0]} emergencySwitch
 * @returns {string|null} null when nobody has the switch flipped and it is neither paused nor off
 */
function describeSwitch(emergencySwitch) {
  const {
    flippedEvonodes, totalEvonodes, pausedUntilMs, offSinceMs, off, paused,
  } = emergencySwitch;
  const share = `${flippedEvonodes} of ${totalEvonodes} evonodes flipped`;

  if (off) {
    return chalk.red(`off since ${formatTime(offSinceMs)}`);
  }

  if (paused) {
    return chalk.red(`paused until ${formatTime(pausedUntilMs)}, ${share}`);
  }

  if (flippedEvonodes > 0) {
    const lastPause = pausedUntilMs !== null && pausedUntilMs !== undefined
      ? `, last pause ended ${formatTime(pausedUntilMs)}`
      : '';

    return chalk.yellow(`${share}${lastPause}`);
  }

  return null;
}

/**
 * The plain status rows for the emergency switches: a summary row, then one row for each
 * switch that is off, paused or flipped by some evonodes
 *
 * @param {EmergencySwitchReport|null} report
 * @returns {Object<string, string>}
 */
export function emergencySwitchStatusRows(report) {
  if (!report) {
    return { 'Emergency Switches': 'n/a' };
  }

  const described = report.switches
    .map((emergencySwitch) => [emergencySwitch, describeSwitch(emergencySwitch)])
    .filter(([, description]) => description !== null);

  if (described.length === 0) {
    return { 'Emergency Switches': chalk.green('none flipped') };
  }

  const off = described.filter(([emergencySwitch]) => emergencySwitch.off).length;
  const paused = described
    .filter(([emergencySwitch]) => !emergencySwitch.off && emergencySwitch.paused).length;
  const flipped = described.length - off - paused;

  const summary = [
    [off, 'off'],
    [paused, 'paused'],
    [flipped, 'flipped but not paused'],
  ]
    .filter(([count]) => count > 0)
    .map(([count, state]) => `${count} ${state}`)
    .join(', ');

  const rows = {
    'Emergency Switches': off + paused > 0 ? chalk.red(summary) : chalk.yellow(summary),
  };

  for (const [emergencySwitch, description] of described) {
    rows[`  ${emergencySwitch.emergencySwitch}`] = description;
  }

  return rows;
}
