# CI Tiers

CI runs in three tiers. A pull request runs what can fail because of its own
changes, a merge runs what two pull requests can break together, and the nightly
run tests everything.

| | Pull request | After a merge | Nightly, or by hand |
| --- | --- | --- | --- |
| Rust: format, clippy, dependency checks | whole workspace | whole workspace | whole workspace |
| Rust tests and chain simulations | crates the change can affect; all for a dependency change | crates changed since the last green run, and what is built on them | all; coverage on the default branch, or by hand if asked for |
| Rust shielded tests | if an affected crate has them and the change is about shielded code | if an affected crate has them | all |
| Rust on wasm32 | wasm crates and the browser transport; for other crates with wasm32 code, only that it compiles | – | all |
| Swift SDK | Swift sources and the FFI crates | the same | all |
| Kotlin SDK | Kotlin sources and the JNI crate | – | all |
| JS packages | JS packages and the crates published as one | – | all |
| End-to-end test suite | the legacy JS SDK, the suite, the images and local network | – | all |
| End-to-end in browsers | the suite itself | – | all |
| SDK functional tests on a local network | those tests themselves | – | all |
| Dashmate end-to-end | the images, compose files, templates and default configs | – | all |

A pull request that sets a new platform version runs every end-to-end test.
The wallet's Orchard proving tests (`wallet::shielded::`) run in no tier; run
them locally when you change that module. Drafts run nothing until they are
marked ready, and neither does a pull request into a feature branch. To run
everything on a branch, start the **Tests** and **Build and test Kotlin SDK**
workflows by hand from the Actions tab.

## Where it is defined

- `.github/package-filters/ci-tiers.yml` lists the files that start each job.
- `.github/scripts/ci-tier.py` maps those lists and the tier to jobs, and finds
  the last green commit that a push is compared with.
- `.github/scripts/rust-test-scope.py` works out the affected crates: the changed
  ones, every crate built on them, and every crate whose sources name a changed
  file of another package, such as a shared test fixture. A file it cannot place
  makes the run a full one.
- `.github/scripts/js-packages.py` plans the JS jobs.

Their tests are in `.github/scripts/tests` and run on every pull request.

## When the nightly run fails

The nightly run is the only one that starts the jobs marked "–" after a merge, so
a failure there is a bug on the development branch that no pull request showed.
It is posted to the CI channel in Slack. Look at what merged since the last green
nightly run before rerunning it.

A schedule runs on the default branch only. `tests-nightly-branches.yml` starts
the same tests on `master` and every other `vX.Y-dev` branch that changed that day.

## Moving a job between tiers

A pull request should run a job if the job finds problems that the change caused
and that no cheaper job reports. Look at what it found over the last month or
two. A failure that a rerun of the same commit fixes, or that appears on
unrelated branches at the same time, was not caused by the pull request and does
not count.
