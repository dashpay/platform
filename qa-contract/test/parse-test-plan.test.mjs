import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseTestPlan, testPlanFor, APP_TEST_PLANS } from '../src/parse-test-plan.mjs';
import { APPS, tierCode, categoryCode, checkTags } from '../src/codes.mjs';

function planWith(...rows) {
  const path = join(mkdtempSync(join(tmpdir(), 'qa-plan-')), 'TEST_PLAN.md');
  writeFileSync(path, [
    '## 4. Catalog',
    '### 4.1 Contracts — `Domain=Contract`',
    '| ID | Action | Layer | Tier | Status | Tags | Entry point & notes |',
    '|---|---|---|---|---|---|---|',
    ...rows,
    '## 5. After the catalog',
    '| ZZ-01 | Outside the catalog | Platform | Common | ✅ |  | ignored |',
  ].join('\n'));
  return path;
}

function dualPlatformPlanWith(...rows) {
  const path = join(mkdtempSync(join(tmpdir(), 'qa-plan-rn-')), 'TEST_PLAN.md');
  writeFileSync(path, [
    '## 4. Catalog',
    '### 4.1 Identity (`Domain=Identity`)',
    '| ID | Action | Layer | Tier | iOS | Android | Tags | Entry point & notes |',
    '|---|---|---|---|---|---|---|---|',
    ...rows,
    '## 5. After the catalog',
  ].join('\n'));
  return path;
}

test('should keep a row whose id ends in a lowercase letter', () => {
  const rows = parseTestPlan(planWith(
    '| DC-11 | Umbrella | Platform | Uncommon | ➖ |  | split |',
    '| DC-11a | Ban an identity | Platform | Uncommon | ✅ |  | `moderate.send` |',
    '| DC-11d | Propose a deletion | Platform | Uncommon | ✅ | proposal | notes |',
  ));
  assert.deepEqual(rows.map((r) => r.testId), ['DC-11', 'DC-11a', 'DC-11d']);
  assert.equal(rows[1].category, 'Contract');
  assert.equal(rows[1].entryPoint, 'moderate.send');
  assert.deepEqual(rows[2].tags, ['proposal']);
});

test('should parse dual-platform iOS/Android tables and strip bold titles', () => {
  const rows = parseTestPlan(dualPlatformPlanWith(
    '| ID-01 | **Create identity** | Cross | Essential | ✅ | ✅ | fees | `registerIdentity` |',
    '| RNID-03 | **Reveal key** | Platform | Uncommon | 🚫 | ✅ |  | `revealKey` |',
  ));
  assert.equal(rows.length, 2);
  assert.equal(rows[0].title, 'Create identity');
  assert.equal(rows[0].implStatus, '✅');
  assert.deepEqual(rows[0].tags, ['fees']);
  assert.equal(rows[1].title, 'Reveal key');
  assert.equal(rows[1].implStatus, 'iOS:🚫 Android:✅');
  assert.equal(rows[1].tags, undefined);
});

test('should read one status column of a dual-platform table when given a platform', () => {
  const plan = dualPlatformPlanWith(
    '| ID-01 | **Create identity** | Cross | Essential | ✅ | ✅ | fees | `registerIdentity` |',
    '| RNID-03 | **Reveal key** | Platform | Uncommon | 🚫 | ✅ |  | `revealKey` |',
  );
  const ios = parseTestPlan(plan, undefined, { platform: 'iOS' });
  const android = parseTestPlan(plan, undefined, { platform: 'Android' });
  assert.deepEqual(ios.map((r) => r.implStatus), ['✅', '🚫']);
  assert.deepEqual(android.map((r) => r.implStatus), ['✅', '✅']);
  assert.equal(ios[1].title, 'Reveal key');
  assert.throws(() => parseTestPlan(plan, undefined, { platform: 'Web' }), /Unknown platform 'Web'/);
});

test('should refuse a catalog row whose id it does not recognise', () => {
  const plan = planWith('| dc-12 | Lowercase prefix | Platform | Common | ✅ |  | notes |');
  assert.throws(() => parseTestPlan(plan), /Unrecognised test id 'dc-12'/);
});

test('should register a TEST_PLAN.md for every app in codes.mjs', () => {
  assert.deepEqual(
    APPS.map((a) => a.name).sort(),
    Object.keys(APP_TEST_PLANS).sort(),
  );
  // App lookups are immutable on chain: these names are already stored under
  // these codes on testnet, so they may never move.
  const stored = {
    0: 'SwiftExampleApp',
    1: 'KotlinExampleApp',
    2: 'ReactNativeExampleApp-iOS',
    3: 'ReactNativeExampleApp-Android',
  };
  for (const [code, name] of Object.entries(stored)) {
    assert.equal(APPS.find((a) => a.code === Number(code))?.name, name, `app code ${code}`);
  }
  assert.equal(new Set(APPS.map((a) => a.code)).size, APPS.length, 'app codes must be unique');
  assert.equal(APP_TEST_PLANS['ReactNativeExampleApp-iOS'].platform, 'iOS');
  assert.equal(APP_TEST_PLANS['ReactNativeExampleApp-Android'].platform, 'Android');
});

test('should parse every registered app plan with zero duplicates, valid codes/tags, and schema-safe bounds', () => {
  const globalKeys = new Set();

  for (const app of APPS) {
    const { path: planPath, platform } = testPlanFor(app.name);
    const rows = parseTestPlan(planPath, undefined, { platform });
    assert.ok(rows.length > 0, `${app.name} must have at least one parsed row`);

    for (const row of rows) {
      const key = `${row.testId}::${app.name}`;
      assert.ok(!globalKeys.has(key), `Duplicate (testId, app) key: ${key}`);
      globalKeys.add(key);

      // Every tier, category, and tag must resolve in codes.mjs.
      assert.doesNotThrow(() => tierCode(row.tier), `${key}: invalid tier '${row.tier}'`);
      assert.doesNotThrow(() => categoryCode(row.category), `${key}: invalid category '${row.category}'`);
      const checkedTags = checkTags(row.tags, `${app.name}:${row.testId}`);

      // Schema field length limits from qa-contract/schema/qa-contract.documents.json.
      assert.ok(row.testId.length >= 1 && row.testId.length <= 32, `${key}: testId exceeds 32 chars`);
      assert.ok(row.title.length >= 1 && row.title.length <= 255, `${key}: title exceeds 255 chars`);
      assert.ok(row.layer.length >= 1 && row.layer.length <= 16, `${key}: layer '${row.layer}' exceeds 16 chars`);
      assert.ok(row.implStatus.length >= 1 && row.implStatus.length <= 32, `${key}: implStatus exceeds 32 chars`);
      if (platform) {
        assert.ok(!row.implStatus.includes(':'), `${key}: implStatus '${row.implStatus}' joins two platforms`);
      }
      assert.ok((row.description || '').length <= 2048, `${key}: description exceeds 2048 chars`);
      if (row.entryPoint) {
        assert.ok(row.entryPoint.length <= 512, `${key}: entryPoint exceeds 512 chars`);
      }
      if (checkedTags.length) {
        assert.ok(checkedTags.join(',').length <= 200, `${key}: tags CSV exceeds 200 chars`);
      }
    }
  }
});

test('should include Kotlin DOC-20/DOC-21 parity and consolidated v5.2 rows', () => {
  const kotlinIds = new Set(parseTestPlan(testPlanFor('KotlinExampleApp').path).map((r) => r.testId));
  assert.ok(kotlinIds.has('DOC-20'), 'KotlinExampleApp should include DOC-20');
  assert.ok(kotlinIds.has('DOC-21'), 'KotlinExampleApp should include DOC-21');
  assert.ok(kotlinIds.has('ACL-18'), 'KotlinExampleApp should include ACL-18');
  assert.ok(kotlinIds.has('SW-13'), 'KotlinExampleApp should include SW-13');

  const dashmateIds = new Set(parseTestPlan(testPlanFor('Dashmate').path).map((r) => r.testId));
  assert.ok(dashmateIds.has('DM-08'), 'Dashmate should include consolidated DM-08');
  assert.ok(!dashmateIds.has('BATCH-01'), 'BATCH-01 should be consolidated into DM-08');
  assert.ok(!dashmateIds.has('MNP2SH-02'), 'MN-P2SH-02 should be consolidated into DM-08');

  const protocolIds = new Set(parseTestPlan(testPlanFor('PlatformProtocol').path).map((r) => r.testId));
  assert.ok(protocolIds.has('SW-09'), 'PlatformProtocol should include consolidated SW-09');
  assert.ok(!protocolIds.has('SP-02'), 'SP-02 should be consolidated into SW-09');
  assert.ok(!protocolIds.has('ACL-02'), 'ACL-02 should be consolidated into ACL-01');
});

test('should keep all v5.2 and updated recovery row descriptions below the 2048-char truncation limit', () => {
  const checkedRows = new Set(['DOC-20', 'DOC-21', 'SH-19']);
  for (const app of APPS) {
    const { path, platform } = testPlanFor(app.name);
    const rows = parseTestPlan(path, undefined, { platform });
    for (const row of rows) {
      const isV52 = /^(ACL|DM|MNP2SH|BATCH|SW|SP|TD|DOCF|FEE|FS|PRF|PRIV)-/.test(row.testId) || checkedRows.has(row.testId);
      if (!isV52) continue;
      assert.ok(
        !(row.description || '').endsWith('…'),
        `${app.name}:${row.testId} description was truncated past 2048 chars`,
      );
    }
  }
});
