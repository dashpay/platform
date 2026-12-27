// The testCase document a plan row is stored as, and the replacement seed.mjs
// --update writes over a stored one. No network: tested in test/case-document.test.mjs.

import { tierCode, categoryCode, checkTags } from './codes.mjs';

const CONTENT_FIELDS = [
  'testId', 'app', 'tier', 'category', 'title', 'layer', 'implStatus',
  'description', 'entryPoint', 'prerequisites', 'planCommit', 'tags',
];

export function testCaseProps(row, app) {
  const props = {
    testId: row.testId,
    app,
    tier: tierCode(row.tier),
    category: categoryCode(row.category),
    title: row.title,
    layer: row.layer,
    implStatus: row.implStatus,
  };
  for (const f of ['description', 'entryPoint', 'prerequisites', 'planCommit']) {
    if (row[f]) props[f] = row[f];
  }
  // DPP document schemas don't support typed arrays, so tags are stored as a
  // comma-separated string (the dashboard splits on ',').
  const tags = checkTags(row.tags, row.testId);
  if (tags.length) props.tags = tags.join(',');
  return props;
}

// The plan row is the whole record: a field it leaves empty (tags, notes) is
// dropped, so clearing it in the plan clears it on chain. Only planCommit is
// carried forward, for a run where git history is unavailable, so --update
// never silently drops provenance.
export function replacementProps(stored, props) {
  const out = { ...props };
  if (out.planCommit === undefined && stored?.planCommit !== undefined) out.planCommit = stored.planCommit;
  return out;
}

export function contentEquals(a, b) {
  return CONTENT_FIELDS.every((f) => (a?.[f] ?? undefined) === (b?.[f] ?? undefined));
}
