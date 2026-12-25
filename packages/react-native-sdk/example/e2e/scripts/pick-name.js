/* global maestro, output */
// A Maestro script of e2e/smoke.yaml (Maestro's JavaScript, not Node). It
// reads searchNames' output, which the flow copied just before, and keeps
// the first result for resolveName.
const shown = JSON.parse(maestro.copiedText);
if (shown.ok !== true) {
  throw new Error('searchNames did not succeed: ' + maestro.copiedText);
}
if (!Array.isArray(shown.value) || shown.value.length === 0) {
  throw new Error(
    'searchNames returned no name to resolve: ' + maestro.copiedText,
  );
}
output.searchedName = shown.value[0].fullName;
output.searchedIdentityId = shown.value[0].identityId;
