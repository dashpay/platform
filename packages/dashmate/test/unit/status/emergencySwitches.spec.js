import chalk from 'chalk';
import {
  emergencySwitchStatusRows,
  parseEmergencySwitchReport,
} from '../../../src/status/emergencySwitches.js';

describe('emergencySwitches', () => {
  const blockTimeMs = Date.UTC(2026, 11, 7, 12, 0, 0);

  /**
   * @param {Object} fields
   * @returns {Object} a switch as `drive-abci emergency-switches` writes it
   */
  function emergencySwitch(fields) {
    return {
      emergencySwitch: 'stopTransfersToCore',
      id: 0,
      flippedEvonodes: 0,
      totalEvonodes: 400,
      pauseTiersFired: 0,
      pausedUntilMs: null,
      offSinceMs: null,
      off: false,
      paused: false,
      ...fields,
    };
  }

  /**
   * @param {Object[]} switches
   * @returns {Object} a report as `drive-abci emergency-switches` writes it
   */
  function report(switches) {
    return {
      protocolVersion: 16,
      blockHeight: 1234,
      blockTimeMs,
      switches,
    };
  }

  describe('#parseEmergencySwitchReport', () => {
    it('should read the report Drive prints', () => {
      const printed = report([emergencySwitch({})]);

      expect(parseEmergencySwitchReport(`${JSON.stringify(printed)}\n`)).to.deep.equal(printed);
    });

    it('should read the report from the last line when a logger printed before it', () => {
      const printed = report([emergencySwitch({})]);

      expect(parseEmergencySwitchReport(`{"level":"INFO","fields":{}}\n${JSON.stringify(printed)}\n`))
        .to.deep.equal(printed);
    });

    it('should return null for output that holds no report', () => {
      expect(parseEmergencySwitchReport(undefined)).to.be.null();
      expect(parseEmergencySwitchReport('')).to.be.null();
      expect(parseEmergencySwitchReport('error: unrecognized subcommand')).to.be.null();
      expect(parseEmergencySwitchReport('null')).to.be.null();
      expect(parseEmergencySwitchReport('{"protocolVersion":16}')).to.be.null();
    });

    it('should return null for a report with an entry this version cannot print', () => {
      const unprintable = [
        null,
        'stopTransfersToCore',
        emergencySwitch({ emergencySwitch: 7 }),
        emergencySwitch({ flippedEvonodes: '3' }),
        emergencySwitch({ paused: 'yes' }),
        emergencySwitch({ off: true }),
        emergencySwitch({ off: true, offSinceMs: 'yesterday' }),
        emergencySwitch({ paused: true }),
        emergencySwitch({ paused: true, pausedUntilMs: 1e20 }),
        emergencySwitch({ pausedUntilMs: 'soon' }),
      ];

      for (const entry of unprintable) {
        expect(parseEmergencySwitchReport(JSON.stringify(report([emergencySwitch({}), entry]))))
          .to.be.null();
      }

      const { blockHeight, ...withoutHeight } = report([emergencySwitch({})]);
      expect(blockHeight).to.equal(1234);
      expect(parseEmergencySwitchReport(JSON.stringify(withoutHeight))).to.be.null();
    });
  });

  describe('#emergencySwitchStatusRows', () => {
    let chalkLevel;

    beforeEach(() => {
      chalkLevel = chalk.level;
      chalk.level = 0;
    });

    afterEach(() => {
      chalk.level = chalkLevel;
    });

    it('should show the switches as not available without a report', () => {
      expect(emergencySwitchStatusRows(null)).to.deep.equal({ 'Emergency Switches': 'n/a' });
    });

    it('should show one row when nobody has a switch flipped', () => {
      const rows = emergencySwitchStatusRows(report([
        emergencySwitch({}),
        emergencySwitch({ emergencySwitch: 'platformAddressSpends', id: 1 }),
      ]));

      expect(rows).to.deep.equal({ 'Emergency Switches': 'none flipped at block 1234' });
    });

    it('should list every switch that is off, paused or flipped, with the time in UTC', () => {
      const rows = emergencySwitchStatusRows(report([
        emergencySwitch({
          flippedEvonodes: 300,
          pauseTiersFired: 3,
          pausedUntilMs: Date.UTC(2026, 11, 17, 11, 0, 0),
          offSinceMs: Date.UTC(2026, 11, 7, 11, 0, 0),
          off: true,
          paused: true,
        }),
        emergencySwitch({ emergencySwitch: 'platformAddressSpends', id: 1 }),
        emergencySwitch({
          emergencySwitch: 'assetLockFunding',
          id: 8,
          flippedEvonodes: 200,
          pauseTiersFired: 2,
          pausedUntilMs: Date.UTC(2026, 11, 7, 17, 30, 0),
          paused: true,
        }),
        emergencySwitch({
          emergencySwitch: 'keyTypeBls12381',
          id: 3,
          flippedEvonodes: 120,
          pauseTiersFired: 1,
          pausedUntilMs: Date.UTC(2026, 11, 6, 9, 15, 0),
        }),
        emergencySwitch({
          emergencySwitch: 'shieldedPools',
          id: 7,
          flippedEvonodes: 12,
        }),
      ]));

      expect(rows).to.deep.equal({
        'Emergency Switches': '1 off, 1 paused, 2 flipped but not paused at block 1234',
        '  stopTransfersToCore': 'off since 2026-12-07 11:00:00 UTC',
        '  assetLockFunding': 'paused until 2026-12-07 17:30:00 UTC, 200 of 400 evonodes flipped',
        '  keyTypeBls12381': '120 of 400 evonodes flipped, last pause ended 2026-12-06 09:15:00 UTC',
        '  shieldedPools': '12 of 400 evonodes flipped',
      });
    });

    it('should show a switch whose pause ended and whose flips were withdrawn as not flipped', () => {
      const rows = emergencySwitchStatusRows(report([
        emergencySwitch({
          pauseTiersFired: 1,
          pausedUntilMs: Date.UTC(2026, 11, 6, 9, 15, 0),
        }),
      ]));

      expect(rows).to.deep.equal({ 'Emergency Switches': 'none flipped at block 1234' });
    });
  });
});
