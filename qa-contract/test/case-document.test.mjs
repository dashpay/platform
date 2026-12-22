import { test } from 'node:test';
import assert from 'node:assert/strict';
import { testCaseProps, replacementProps, contentEquals } from '../src/case-document.mjs';

function row(fields = {}) {
  return {
    testId: 'ID-23',
    title: 'Stop retrying a pending operation',
    tier: 'Uncommon',
    category: 'Identity',
    layer: 'Platform',
    implStatus: '✅',
    description: 'Notes',
    entryPoint: 'WalletDetailView',
    tags: [],
    planCommit: 'fcda40ff48',
    ...fields,
  };
}

// What the chain returns for a stored testCase: content plus system fields.
function stored(props) {
  return { $id: 'doc', $revision: 3, $ownerId: 'owner', ...props };
}

test('should drop a stored field the plan row no longer sets', () => {
  const before = stored(testCaseProps(row({ tags: ['post-quantum'], entryPoint: 'OldView' }), 0));
  const props = testCaseProps(row({ entryPoint: undefined }), 0);

  const next = replacementProps(before, props);

  assert.equal(next.tags, undefined);
  assert.equal(next.entryPoint, undefined);
  assert.equal(contentEquals(before, next), false);
});

test('should keep the stored planCommit only when the run has none', () => {
  const before = stored(testCaseProps(row({ planCommit: '9d8961424a' }), 0));

  assert.equal(replacementProps(before, testCaseProps(row({ planCommit: undefined }), 0)).planCommit, '9d8961424a');
  assert.equal(replacementProps(before, testCaseProps(row({ planCommit: 'fcda40ff48' }), 0)).planCommit, 'fcda40ff48');
  assert.equal(replacementProps(stored({}), testCaseProps(row({ planCommit: undefined }), 0)).planCommit, undefined);
});

test('should find a stored testCase written from the same row unchanged', () => {
  const props = testCaseProps(row({ tags: ['post-quantum', 'signing'] }), 0);
  const before = stored(replacementProps(undefined, props));

  assert.equal(contentEquals(before, replacementProps(before, props)), true);
  // A run without git history keeps the stored planCommit, so it is still unchanged.
  const noCommit = testCaseProps(row({ tags: ['post-quantum', 'signing'], planCommit: undefined }), 0);
  assert.equal(contentEquals(before, replacementProps(before, noCommit)), true);
});
