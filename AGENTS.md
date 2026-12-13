# Repository Guidelines

Guidance for AI coding agents (Claude Code, Codex, etc.) working in this repository.

## Project Structure & Module Organization
- Monorepo using Yarn workspaces and a Rust Cargo workspace.
- Source packages live in `packages/*` (JS/TS and Rust crates). Examples: `packages/js-dash-sdk`, `packages/rs-drive`, `packages/rs-dpp`.
- End-to-end tests and helpers: `packages/platform-test-suite`.
- Docs in `docs/`, scripts in `scripts/`, Docker config at repo root, local fixtures in `db/`.

## Architecture

### Technology Stack
- **Rust**: Core platform components (Drive, DAPI server, DPP implementation)
- **JavaScript/TypeScript**: Client SDKs, developer tools, test suite
- **WebAssembly**: Bridge between Rust and JavaScript implementations
- **gRPC**: Service communication protocol
- **Docker**: Local development environment

### Key Components
- **Drive** (`packages/rs-drive`): Platform's decentralized storage component, implementing a replicated state machine for storing and retrieving application data.
- **DAPI** (`packages/dapi`): Decentralized API server that provides a unified interface for interacting with the Dash network and Platform.
- **DPP** (`packages/rs-dpp`, `packages/wasm-dpp`): Dash Platform Protocol implementation that defines data structures and validation rules.
- **SDK** (`packages/js-evo-sdk`, `packages/rs-sdk`): Client libraries providing high-level interfaces for building applications on Dash Platform. `js-evo-sdk` is the recommended JavaScript SDK, built on the Rust/WASM layer with proof verification support. `packages/js-dash-sdk` is a legacy SDK used internally by the platform test suite and is not recommended for new projects. See [packages/rs-sdk/README.md](packages/rs-sdk/README.md) for the Rust SDK checklist for implementing new `Fetch`/`FetchMany` queries.
- **WASM SDK** (`packages/wasm-sdk`): WebAssembly bindings for browser-based applications. See [AI_REFERENCE.md](packages/wasm-sdk/AI_REFERENCE.md) for comprehensive API documentation.
- **Dashmate** (`packages/dashmate`): Node management tool for setting up and managing Dash Platform nodes.

### Data Contracts
Platform uses data contracts to define application data schemas:
- `dpns-contract`: Dash Platform Naming Service
- `dashpay-contract`: Social payments functionality
- `masternode-reward-shares-contract`: Masternode reward distribution
- `withdrawals-contract`: Platform credit withdrawals

### Development Workflow
1. **Monorepo Structure**: Uses Yarn workspaces to manage multiple packages
2. **Cross-language Integration**: WASM bindings connect Rust and JavaScript code
3. **Local Development**: Docker Compose environment managed by dashmate
4. **Testing**: Comprehensive test suites at unit, integration, and e2e levels
5. **WASM SDK Development**:
   - Build with `./build.sh` in `packages/wasm-sdk`
   - Test with web interface at `index.html`
   - Keep docs in sync: `python3 generate_docs.py`

### Important Patterns
- **Platform Versioning**: Uses `rs-platform-version` for protocol versioning
- **Serialization**: Custom serialization with `rs-platform-serialization`
- **Value Handling**: `rs-platform-value` for cross-language data representation
- **Proof Verification**: `rs-drive-proof-verifier` for cryptographic proofs
- **State Transitions**: Documents and data contracts use state transitions for updates

## Build, Test, and Development Commands

### Setup and Development
 Set up the agent environment: `bash scripts/setup-ai-agent-environment.sh`
- Initial setup (installs deps, builds, and configures): `yarn setup`
- Start local development environment: `yarn start`
- Stop local environment: `yarn stop`
- Restart services: `yarn restart`
- Rebuild after changes: `yarn build`
- Complete reset of data and builds: `yarn reset` (or `yarn run dashmate group reset --hard`, cautiously)
- Access dashmate CLI: `yarn dashmate`
- Test net config: `yarn configure:tests:network`

### Testing
- Run full test suite (requires running node from `yarn start`): `yarn test`
- Test specific suites: `yarn test:suite` (platform test suite), `yarn test:dapi` (DAPI components), `yarn test:sdk` (JavaScript SDK), `yarn test:dpp` (Dash Platform Protocol), `yarn test:drive` (Drive storage layer), `yarn test:wallet-lib` (wallet library), `yarn test:dapi-client` (DAPI client)
- Test specific workspace: `yarn workspace <package_name> test`

### Rust Development
- Run Rust tests for a specific package: `cargo test -p <package_name>`
- Run all Rust tests: `cargo test --workspace`
- Check Rust code: `cargo check --workspace`
- Run clippy linter: `cargo clippy --workspace`
- Format Rust code: `cargo fmt --all`

### Other Commands
- Run linters: `yarn lint`

## Coding Style & Naming Conventions
- Follow `.editorconfig`: 2-space indent by default; 4 spaces for `*.rs`,
  Swift and Kotlin (`*.swift`, `*.kt`, `*.kts`), and
  `packages/swift-sdk/scripts/*.py`, preserving the existing Python script style.
  Use LF, UTF‑8, and a final newline.
- JS/TS: ESLint (Airbnb/TypeScript rules via package configs). Use camelCase for variables/functions, PascalCase for classes; prefer kebab-case filenames within JS packages.
- Rust: Follow rustfmt defaults; keep code clippy-clean. Modules `snake_case`, types `PascalCase`, constants `SCREAMING_SNAKE_CASE`.
- Architecture rules for Rust and its consumers (FFI, WASM, Swift and Kotlin SDKs) live in The Dash Platform Book (`book/`). Read [book/src/contributing/coding-conventions.md](book/src/contributing/coding-conventions.md) before changing Rust, FFI, WASM, Swift or Kotlin code, and check the change against it before finishing; it states each rule, why it exists, and links to the chapter with the mechanics. Key rules: new behaviour is a new `vN` selected only by the unreleased protocol version's tables, and a shipped `vN` is edited in place only when the edit provably cannot modify consensus there, with the reason in the PR description's "In-place changes to shipped generations" section; numbers go in `SystemLimits`, fees in named `FEE_VERSION*` schedules; `platform_version` is the last parameter; no `unwrap`/`expect` on block-execution paths (a panic halts the chain); imports at the top, no inline `crate::` paths; latest-generation tests use `PlatformVersion::latest()`; FFI, WASM, Swift and Kotlin wrappers marshal rather than decide; validation lives once in its owner and is not duplicated outside it; a write Drive cannot apply stays an internal error and is never rolled back and re-run as a paid refusal (the check goes in validation).
- When a protocol version counts as shipped: once it is released as a **stable** version or activated on **testnet or mainnet**, whichever comes first. Alpha, beta and RC releases alone do not ship it. Until then, the generations that only the unreleased protocol version selects, and its version tables, may be changed in place; a prerelease that contains the previous behaviour is not by itself a reason for a new protocol number or a new `vN`. A generation that a shipped protocol version also selects is a shipped `vN`, and the rule above still decides whether it may be edited in place. Check the actual release and activation status instead of assuming it. Allowing in-place changes does not make different development binaries compatible with each other, so do not promise that compatibility. The book states this in [book/src/contributing/coding-conventions.md](book/src/contributing/coding-conventions.md#when-a-protocol-version-counts-as-shipped).

## Testing Guidelines
- Unit/integration tests live alongside each package (e.g., `packages/<name>/tests`). E2E lives in `packages/platform-test-suite`.
- Name tests descriptively, starting with "should …".
- Unit/integration tests should not perform network calls; mock dependencies.
- Run targeted suites during development (examples above) and full `yarn test`/`cargo test --workspace` in CI.

## Commit & Pull Request Guidelines
- Conventional Commits for titles and commits: `<type>(scope): <description>` (e.g., `feat(sdk): add identity fetch`). Use `!` for breaking changes. Types are specified in `.github/workflows/pr.yml`.
- Keep PRs focused, link issues, include tests, and fill the PR template (`.github/PULL_REQUEST_TEMPLATE.md`).
- Branching: bugfixes and new features to the current `vX-dev` branch.

## Specs are working artifacts — never commit them here
A design doc / spec / plan written to drive a change (the problem, chosen approach, alternatives rejected, failure modes, test plan) exists to guide the work, not to ship in this repository. It goes stale the moment the code lands.
- Keep it in the working tree but **never stage or commit it to this repository**. Enforce this by discipline, not git plumbing: stage with explicit paths (`git add <file> …`), never a blind `git add -A`/`git add .`. Do NOT edit `.git/info/exclude`, add a `.gitignore` entry, or use any other git trick to hide it — just don't add it.
- When the task ships, a spec with lasting value (why it is built this way, alternatives rejected, failure modes, review findings) goes to the private repository [`dashpay/design-specs`](https://github.com/dashpay/design-specs), under `platform/<topic>/` (for example `platform/document-permissions/`), with a row in that repository's README topic table. It is private because specs hold cost analysis, attack paths and review logs. Ask a maintainer for access if you cannot push there. Then delete the spec from the working tree. A spec with no lasting value is just deleted.
- If a branch already committed one, `git rm --cached <path>` before merge; the file stays on disk for the life of the task.
- Only commit documentation the project keeps long-term: user/developer guides, architecture references, runbooks, API docs. A fact worth keeping after merge goes in a code comment, a test name, the commit message, the PR description, or a GitHub issue for public-safe decisions and deferred work — not a design doc.

## AI Skills
Project skills live in `.claude/skills/` (`.agents/skills`, where Codex looks, and `.codex/skills` link to the same folder). [book/src/contributing/ai-skills.md](book/src/contributing/ai-skills.md) lists them, with what each does and when to use it.
- When you add, rename or remove a skill, update that page's table in the same change; a test in `.github/scripts/tests` checks that the two agree.
- A pull request that has gone through about four review rounds or more usually has a design problem, not a reviewer problem. Run the `review-rounds` skill on it before pushing another round of fixes. To judge someone else's pull request, run the skill from a clean checkout of a long-lived branch (`master` or a `vX-dev` branch), not of the pull request: it reads the pull request by number, and a pull request must not supply the instructions it is judged by.

## Agent-Specific Instructions

**Always use the `swift-rust-ffi-engineer` agent for:**
- Any Swift/Rust FFI integration work
- Swift wrapper implementations over FFI functions
- Debugging Swift/FFI type compatibility issues
- iOS SDK and SwiftExampleApp development
- Memory management across Swift/Rust boundaries
- Refactoring Swift code to properly wrap FFI functions

## iOS Development

iOS/FFI artifacts live in `packages/rs-sdk-ffi` (Rust FFI layer) and the Swift app in `packages/swift-sdk`.

See [packages/swift-sdk/BUILD_GUIDE_FOR_AI.md](packages/swift-sdk/BUILD_GUIDE_FOR_AI.md) for detailed instructions on building the iOS components. For SwiftExampleApp-specific guidance including token querying and data models, see [packages/swift-sdk/SwiftExampleApp/CLAUDE.md](packages/swift-sdk/SwiftExampleApp/CLAUDE.md).

iOS Simulator MCP server: see [packages/swift-sdk/IOS_SIMULATOR_MCP.md](packages/swift-sdk/IOS_SIMULATOR_MCP.md) for Codex config, tools, and usage. Default output dir set via `IOS_SIMULATOR_MCP_DEFAULT_OUTPUT_DIR`.

Quick build commands:
```bash
# Build unified iOS framework (includes Core + Platform)
cd packages/swift-sdk
./build_ios.sh --target sim                  # release profile (the default)
./build_ios.sh --target sim --profile dev    # local iteration ONLY — debug
                                             # assertions abort the host app

# Build SwiftExampleApp
cd packages/swift-sdk
xcodebuild -project SwiftExampleApp/SwiftExampleApp.xcodeproj \
  -scheme SwiftExampleApp \
  -sdk iphonesimulator \
  -destination 'platform=iOS Simulator,name=iPhone 16,arch=arm64' \
  -quiet clean build
```

### iOS Architecture

**Unified SDK**: The iOS SDK combines both Core (SPV wallet) and Platform (identity/documents) functionality:
- Core SDK functions: `dash_core_sdk_*` prefix
- Platform SDK functions: `dash_sdk_*` prefix
- Unified SDK functions: `dash_unified_sdk_*` prefix

**SwiftExampleApp**: Demonstrates integration of both layers:
- Uses SwiftUI for UI and SwiftData for persistence
- `UnifiedAppState` coordinates Core and Platform features
- `WalletService` manages SPV wallet operations
- `PlatformService` handles identity and document operations

**Common iOS Build Issues**:
- Missing xcframework: Create symlink or update Package.swift
- Type visibility: Make DPP types public in Swift
- C header issues: Use pointers for opaque FFI types
- After merges: Always clean and rebuild from scratch

## Security & Configuration Tips
- Do not commit secrets; prefer local env setup via `scripts/configure_dotenv.sh`.
- Run gitleaks on the staged changes before every commit: the `gitleaks` hook from `.pre-commit-config.yaml` (`pre-commit install`), or `gitleaks git --pre-commit --staged`. Never bypass it (`--no-verify`, `SKIP=gitleaks` or similar). A false positive on a public test fixture gets an exact-match allowlist entry in `.gitleaks.toml`, not a bypass.
- When resetting local data, use `yarn reset` or `yarn run dashmate group reset --hard` cautiously.
