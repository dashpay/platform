/* global maestro, output */
// A Maestro script of e2e/smoke.yaml (Maestro's JavaScript, not Node). It
// reads resolveName's output, which the flow copied just before, and fails
// unless the name resolved to the identity searchNames listed it with.
const shown = JSON.parse(maestro.copiedText);
if (shown.ok !== true || shown.value !== output.searchedIdentityId) {
  throw new Error(
    'resolveName("' +
      output.searchedName +
      '") should return ' +
      output.searchedIdentityId +
      ': ' +
      maestro.copiedText,
  );
}
