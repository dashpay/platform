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
| Platform Test Suite (Rust) | smoke for changes to the suite, its workflow, images or local network setup | – | full |
| SDK functional tests on a local network | those tests themselves | – | all |
| Dashmate end-to-end | the images, compose files, templates and default configs | – | all |

The wallet's Orchard proving tests (`wallet::shielded::`) run in no tier; run
them locally when you change that module. Drafts run nothing until they are
marked ready, and neither does a pull request into a feature branch.

## Running everything on a pull request

A pull request runs everything the nightly run does, coverage aside, when:

- it sets a new platform version (the `version =` line of the root
  `Cargo.toml`), as a release pull request does; or
- it carries the `full-ci` label. Add the label to run everything on demand;
  later pushes keep running everything while it stays.

This includes the Kotlin SDK. Adding any other label runs no tests. To run
everything on a branch or tag, start the **Tests** and **Build and test Kotlin
SDK** workflows by hand from the Actions tab.

## The release gate

`release.yml` starts by checking that full CI passed on what it is about to
build. A release of any version but a `-dev` one (stable, `-rc`, `-beta` and the
rest) stops there without a pass of both **Tests** and **Build and test Kotlin
SDK**. A `-dev` release only warns.

A full run whose jobs all passed uploads an artifact named after the git tree it
tested, kept for 90 days, and the gate looks for the tree of the released commit.
The single-node network tests are not among those jobs. They run nightly and by
hand, and their failure does not hold back a release.
A run can be green and record nothing: a pull request from a fork gets no
secrets, so it skips the image builds and the tests that need them. Its record
job says so in a warning.
A pull request run counts only for the head that was merged into `master` or a
`vX.Y-dev` branch: an open or abandoned pull request proves nothing, whatever its
jobs say. The run of a release pull request therefore counts once it is merged,
when nothing landed on the base branch between that run and the merge. If
something did, or the released commit is not the merge itself, start both
workflows on the release tag and re-run the failed jobs of the release once they
are green:

```sh
gh workflow run tests.yml --ref v<version>
gh workflow run kotlin-sdk-build.yml --ref v<version>
```

A manual dispatch of `release.yml` can set `skip_ci_gate`, and it still pushes
the Docker images under the tag it is given. A published release cannot.

The gate guards against releasing a tree nobody tested in full. It is part of the
released tree, as are the workflows, so it cannot stop a merged change that
weakens them: review changes under `.github/` with that in mind. It also covers
only `release.yml`. Dispatching `release-kotlin-sdk.yml`,
`release-swift-sdk.yml` or `release-react-native-sdk.yml` to re-run one SDK
release does not check anything, so run the gate by hand first:

```sh
git fetch origin tag v<version>
TAG=v<version> GH_TOKEN="$(gh auth token)" python3 .github/scripts/check-release-full-ci.py verify --commit v<version>
```

## Where it is defined

- `.github/package-filters/ci-tiers.yml` lists the files that start each job.
- `.github/scripts/ci-tier.py` maps those lists and the tier to jobs, finds the
  last green commit that a push is compared with, and decides which pull
  requests run everything and which build the Kotlin SDK.
- `.github/workflows/full-ci.yml` starts both workflows when the `full-ci` label
  is added.
- `.github/scripts/check-release-full-ci.py` records a full pass and checks for
  it at release time.
- `.github/scripts/rust-test-scope.py` works out the affected crates: the changed
  ones, every crate built on them, and every crate whose sources name a changed
  file of another package, such as a shared test fixture. A file it cannot place
  makes the run a full one. A change to such a file alone starts the Rust job
  only if `rust-inputs` in `ci-tiers.yml` lists it, and a test checks that it
  lists every one. The Kotlin SDK's sources are among them: the JNI crate's tests
  hold each `external fun` to its export, so a Kotlin-only pull request runs
  those tests and no other Rust tests.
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
