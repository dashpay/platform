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
| `--skip-image-cleanup` | Keep Docker images older than the previous version of each service | Off |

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

### Old Docker images

A successful update removes old Dash images and keeps two versions of each service: the current one and the previous one, so the node can go back to it without a download. With `--apply` or `--upgrade` the cleanup runs after the restart. The first run also removes images left by earlier updates.

An image is current if a configuration in this Dashmate home uses it, or if any container on the host does, running or stopped. The previous version is the one the node ran before, which Dashmate finds as the image built before the running one. An image that was pulled and replaced before the node started it is removed. After an update without a restart, the node still runs the old version, so the version before that one stays as well until a later update. Images newer than the current one also stay. If another configuration on the host stops using a version built between the two this node ran, that version counts as the previous one. The version this node ran before can then be removed, and going back to it needs a download. The same can happen if the cleanup fails before it removes an image that was pulled and never started.

Only images from the Docker Hub repositories Dashmate ships or has shipped are considered: `dashpay/dashd`, `dashpay/drive`, `dashpay/rs-dapi`, `dashpay/dapi`, `dashpay/tenderdash`, `dashpay/dashmate-helper`, `dashpay/envoy`, `dashpay/quorum-list-server`, `dashpay/insight` and `dashpay/insight-api`. Third-party images, local builds and images that also carry another name are left alone. Containers, volumes, networks and the build cache are never touched, and no removal is forced.

Nothing is removed if an image pull, the certificate check or the restart fails. A problem during the cleanup is reported on stderr and does not fail the update. Use `--skip-image-cleanup` to keep all images. Automatic updates clean up in the same way.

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
