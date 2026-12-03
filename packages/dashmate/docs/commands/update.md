# update

The `update` command checks the gateway certificate where applicable and pulls the configured Docker images. In a terminal it can also install a newer Dashmate package and apply it to the selected node.

## Usage

```bash
dashmate update [OPTIONS]
```

## Options

| Option | Description | Default |
|--------|-------------|--------|
| `--config=<name>` | Configuration to update | *Uses the default config* |
| `--format=<format>` | Display output format (`plain`, `json`) | `plain` |
| `--upgrade` | Install a newer Dashmate package within the current major version and apply it to the selected node | Off |
| `--apply` | Restart the selected node in a DKG-safe window if it runs services from another Dashmate release | Off |
| `-v, --verbose` | Use verbose output | Off |
| `--non-interactive` | Disable package, restart, and certificate prompts | Off |
| `--skip-certificate-check` | Run and report the certificate check with enforcement disabled | Off |

## Description

This command updates the Docker images used by a Dash node to their latest versions.
It pulls the latest images specified in the configuration and reports on which services were updated.

The command displays a table showing:
- Service names
- Docker image identifiers
- Update status (updated, up to date, or error)

Services that were updated are highlighted in yellow, services that were already up to date are shown in green, and any errors are displayed in red.

In a terminal, bare `dashmate update` offers to install an available new release or to restart if the node still runs older services. The default answer is No. Without a terminal, under CI, or with JSON output or `--non-interactive`, bare `dashmate update` checks the certificate and pulls images.

Use `--upgrade` to authorize an upgrade within the current major version, including in cron. An available new major must be accepted from a terminal. A held package, unavailable candidate, or new major makes `--upgrade` exit 1 after applying the installed version if needed. The npm path trusts the registry as `npm install -g` does. The apt path uses Dash's signed channel.

Use `--apply` after a manual apt or npm package upgrade, including 5.1 → 5.2. It pulls images and renders the selected configuration's service files before restarting a running node whose helper is missing or uses a different release. It leaves stopped nodes stopped and skips local networks and locally built helpers. Choose one of `--upgrade` and `--apply`.

A failed image pull or certificate files the gateway cannot load prevent the restart. Certificate expiry and trust failures are reported and make the command exit 1 even if the restart succeeds. Apply still requires the gateway to be able to load its files when certificate enforcement is skipped. If the config changes during the DKG wait, apply leaves the node running and asks you to run it again. A DKG wait has no upper bound. Use tmux or screen and avoid `timeout`. See [Updating Dashmate](../update.md) for the package upgrade, cron and local network procedures.

With `--format=json`, ordinary updates print an array of image updates. When `--apply` or `--upgrade` reaches the apply step with `--format=json`, the command prints an object with `ok`, `dashmate`, `images` and `node`. The `images` array has the same format. The `node` object gives the config name, a message when applicable, and one of `restarted`, `up-to-date`, `not-running`, `skipped` or `failed`. The command exits 0 when all requested steps complete and 1 on failure.

## Examples

```bash
# Update the default configuration
dashmate update

# Update a specific configuration
dashmate update --config=testnet

# Update and display results in JSON format
dashmate update --format=json

# Upgrade within the current major and apply to mainnet
dashmate update --upgrade --config=mainnet

# Apply the newly installed Dashmate version to testnet
dashmate update --apply --config=testnet
```

Example output:
```
┌─────────────────┬──────────────────────────────┬────────────┐
│ Service         │ Image                        │ Updated    │
├─────────────────┼──────────────────────────────┼────────────┤
│ Core            │ dashpay/dashd:19.2.0        │ up to date │
│ Drive ABCI      │ dashpay/drive:1.0.0         │ updated    │
│ Tenderdash      │ dashpay/tenderdash:0.10.0   │ updated    │
│ DAPI API        │ dashpay/dapi:1.0.0          │ up to date │
│ Envoy Gateway   │ dashpay/platform-gateway:1.0 │ up to date │
└─────────────────┴──────────────────────────────┴────────────┘
```

## Related Commands

- [restart](./restart.md) - Restart node to apply updates
- [docker build](./docker/build.md) - Build custom Docker images
