// Parse the §4 catalog tables of an app's TEST_PLAN.md into testCase rows.
//
// Standard 7-column catalog rows look like:
//   | CORE-05 | Send Core L1 transaction | Core | Essential | ✅ |  | `SendTransactionView` ... |
// Columns: ID | Action(title) | Layer | Tier | Status(implStatus) | Tags | Entry point & notes
// Dual-platform 8-column rows (the React Native plan) split Status into iOS | Android:
//   | CORE-05 | **Send Core L1 transaction** | Core | Essential | ✅ | ✅ |  | ... |
// Each platform is its own app on chain (ReactNativeExampleApp-iOS and
// ReactNativeExampleApp-Android), so the parser reads one platform's column when
// it is given a platform, and joins both only when it is not.
// Tags is a comma-separated, lowercase cell (often empty); attached to the row only when non-empty.
// The Category/Domain is NOT a column — it comes from the section header, e.g.
//   ### 4.1 Core / Wallet — `Domain=Core`
// Only content between "## 4." and "## 5." is parsed.

import { readFileSync, existsSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { QA_DIR } from './sdk.mjs';

export const REPO_ROOT = resolve(QA_DIR, '..');
export const DEFAULT_TEST_PLAN = join(
  REPO_ROOT,
  'packages',
  'swift-sdk',
  'SwiftExampleApp',
  'TEST_PLAN.md',
);

// Each app's own test plan. seed.mjs reads the plan of the app it seeds, so
// `--app KotlinExampleApp` can never store the Swift catalog under the Kotlin
// app code. The React Native plan carries an iOS and an Android status column;
// `platform` says which one an app reads.
const REACT_NATIVE_TEST_PLAN = join(REPO_ROOT, 'packages', 'react-native-sdk', 'example', 'TEST_PLAN.md');
export const APP_TEST_PLANS = {
  SwiftExampleApp: { path: DEFAULT_TEST_PLAN },
  KotlinExampleApp: { path: join(REPO_ROOT, 'packages', 'kotlin-sdk', 'KotlinExampleApp', 'TEST_PLAN.md') },
  'ReactNativeExampleApp-iOS': { path: REACT_NATIVE_TEST_PLAN, platform: 'iOS' },
  'ReactNativeExampleApp-Android': { path: REACT_NATIVE_TEST_PLAN, platform: 'Android' },
  PlatformProtocol: { path: join(QA_DIR, 'plans', 'PLATFORM_PROTOCOL_TEST_PLAN.md') },
  Dashmate: { path: join(REPO_ROOT, 'packages', 'dashmate', 'TEST_PLAN.md') },
  DashEvoTool: { path: join(QA_DIR, 'plans', 'DASH_EVO_TOOL_TEST_PLAN.md') },
  JSEvoSDK: { path: join(REPO_ROOT, 'packages', 'js-evo-sdk', 'TEST_PLAN.md') },
};

// The plan an app is seeded from: `{ path, platform }`, where `platform` is set
// only for an app that reads one status column of a dual-platform plan.
export function testPlanFor(appName) {
  const plan = APP_TEST_PLANS[appName];
  if (!plan) {
    throw new Error(`No test plan known for app '${appName}'. Pass --plan <path to its TEST_PLAN.md>.`);
  }
  return plan;
}

// Resolve the TEST_PLAN commit to stamp on records: $PLAN_COMMIT, else the git
// short-sha of the plan file, else undefined.
export function resolvePlanCommit(planPath = DEFAULT_TEST_PLAN) {
  if (process.env.PLAN_COMMIT) return process.env.PLAN_COMMIT.trim();
  try {
    return execFileSync('git', ['log', '-1', '--format=%h', '--', planPath], {
      cwd: REPO_ROOT, encoding: 'utf8',
    }).trim() || undefined;
  } catch { return undefined; }
}

const TIERS = ['Essential', 'Common', 'Thorough', 'Uncommon', 'Manual'];
// A test id, with an optional lowercase letter for a row split into parts
// (DC-11a to DC-11d).
const ID_RE = /^[A-Z][A-Z0-9]*-\d+[a-z]?$/;

function normalizeTier(raw) {
  const t = (raw || '').trim();
  const hit = TIERS.find((x) => x.toLowerCase() === t.toLowerCase());
  return hit || 'Unspecified';
}

function splitRow(line) {
  // Split on pipes that are not escaped (\|), then unescape within each cell.
  const cells = line.split(/(?<!\\)\|/).map((c) => c.replaceAll('\\|', '|').trim());
  // A markdown row starts and ends with '|', producing empty first/last cells.
  if (cells.length && cells[0] === '') cells.shift();
  if (cells.length && cells[cells.length - 1] === '') cells.pop();
  return cells;
}

function isSeparator(cells) {
  return cells.length > 0 && cells.every((c) => /^:?-{2,}:?$/.test(c));
}

function firstCodeToken(notes) {
  const m = notes.match(/`([^`]+)`/);
  return m ? m[1] : '';
}

function truncate(s, max) {
  if (s == null) return undefined;
  const str = String(s);
  if (str.length <= max) return str;
  return `${str.slice(0, max - 1)}…`;
}

function stripOuterBold(raw) {
  const s = (raw || '').trim();
  const m = s.match(/^\*\*(.+)\*\*$/);
  return m ? m[1].trim() : s;
}

// `platform` ('iOS' or 'Android') picks that status column of a dual-platform
// table; without it both are kept as `iOS:<a> Android:<b>` when they differ.
export function parseTestPlan(planPath = DEFAULT_TEST_PLAN, planCommit, { platform } = {}) {
  if (platform !== undefined && platform !== 'iOS' && platform !== 'Android') {
    throw new Error(`Unknown platform '${platform}' (expected iOS or Android).`);
  }
  if (!existsSync(planPath)) throw new Error(`TEST_PLAN not found at ${planPath}`);
  const lines = readFileSync(planPath, 'utf8').split('\n');

  const rows = [];
  let inCatalog = false;
  let currentCategory;
  let dualPlatform = false;

  for (const line of lines) {
    const trimmed = line.trim();

    // Section bounds: enter at "## 4.", leave at "## 5.".
    if (/^##\s+4\./.test(trimmed)) { inCatalog = true; continue; }
    if (/^##\s+5\./.test(trimmed)) { inCatalog = false; continue; }
    if (!inCatalog) continue;

    // Track the current Domain/Category from section headers.
    const dom = trimmed.match(/Domain\s*=\s*([A-Za-z]+)/);
    if (dom) { currentCategory = dom[1]; dualPlatform = false; continue; }
    if (trimmed.startsWith('#')) { dualPlatform = false; continue; }

    if (!trimmed.startsWith('|')) continue;
    const cells = splitRow(trimmed);
    // Catalog rows are 7 cells (single Status) or 8 cells (iOS | Android status).
    // Require at least 7 so a short row can't shift Notes into the Tags cell.
    if (cells.length < 7) continue;
    if (isSeparator(cells)) continue;

    if (cells[0] === 'ID') {
      dualPlatform = cells.length >= 8
        && cells[4].toLowerCase() === 'ios'
        && cells[5].toLowerCase() === 'android';
      continue; // header row
    }

    let testId; let rawTitle; let layer; let tier; let status; let tagsCell; let rest;
    if (dualPlatform) {
      if (cells.length < 8) continue;
      let iosStatus; let androidStatus;
      [testId, rawTitle, layer, tier, iosStatus, androidStatus, tagsCell, ...rest] = cells;
      if (platform === 'iOS') status = iosStatus;
      else if (platform === 'Android') status = androidStatus;
      else {
        status = iosStatus === androidStatus
          ? iosStatus
          : `iOS:${iosStatus} Android:${androidStatus}`;
      }
    } else {
      [testId, rawTitle, layer, tier, status, tagsCell, ...rest] = cells;
    }

    // A row left out here would never be seeded, and its runs would be refused
    // with "No testCase", so an id of an unknown shape stops the parse.
    if (!ID_RE.test(testId)) {
      throw new Error(`Unrecognised test id '${testId}' in ${planPath}. `
        + 'Expected a form like CORE-05 or DC-11a.');
    }

    const title = stripOuterBold(rawTitle);
    const tags = (tagsCell || '')
      .split(',')
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean);
    const notes = rest.join(' | ').trim();
    rows.push({
      testId,
      title: truncate(title, 255),
      tier: normalizeTier(tier),
      category: currentCategory || 'Unknown',
      layer: layer || 'Unknown',
      implStatus: truncate(status || '?', 32),
      description: truncate(notes, 2048),
      entryPoint: truncate(firstCodeToken(notes), 512) || undefined,
      ...(tags.length ? { tags } : {}),
      ...(planCommit ? { planCommit: truncate(planCommit, 64) } : {}),
    });
  }
  return rows;
}

// Allow running directly for a quick sanity check: `node src/parse-test-plan.mjs`
if (import.meta.url === `file://${process.argv[1]}`) {
  const rows = parseTestPlan();
  console.log(`Parsed ${rows.length} catalog rows.`);
  const byCat = {};
  for (const r of rows) byCat[r.category] = (byCat[r.category] || 0) + 1;
  console.log('By category:', byCat);
  console.log('First 3:', JSON.stringify(rows.slice(0, 3), null, 2));
}
