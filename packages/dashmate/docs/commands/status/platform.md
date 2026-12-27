# status platform

The `status platform` command displays detailed information about the Dash Platform components.

## Usage

```bash
dashmate status platform [OPTIONS]
```

## Options

| Option | Description | Default |
|--------|-------------|--------|
| `-c, --config=<name>` | Configuration to check | *Uses default config if not specified* |
| `--format=<format>` | Display output format (`plain`, `json`, `yaml`) | `plain` |

## Description

This command provides detailed information about the status of Dash Platform components.

It displays metrics and status information for Tenderdash, Drive, and related services, including:
- Platform activation status
- HTTP, P2P, and RPC service status
- Network ports and their states
- Docker container status for Tenderdash and Drive
- Service status for Tenderdash and Drive
- Network information
- Tenderdash version and protocol versions
- Block height and peer count
- Current application hash
- Emergency switches: which Platform features the evonodes have paused or turned off

The information is color-coded for better readability:
- Running services are shown in green
- Stopped services are shown in red
- Warning states are shown in yellow

This command is useful for diagnosing issues with Platform services, checking synchronization status, and monitoring the health of Platform components.

## Examples

```bash
# Show Platform status for the default configuration
dashmate status platform

# Show Platform status for a specific configuration
dashmate status platform --config=testnet

# Show Platform status in JSON format
dashmate status platform --format=json
```

Example output:
```
Platform Activation: enabled
HTTP service: envoy
HTTP port: 3000 open
P2P service: tenderdash
P2P port: 26656 open
RPC service: tenderdash
Tenderdash Docker Status: running
Tenderdash Service Status: running
Drive Docker Status: running
Drive Service Status: running
Network: dash-local
Tenderdash Version: 0.10.0
Protocol Version: v1
Desired Protocol Version: v1
Block height: 1000
Peer count: 3
App hash: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
Emergency Switches: n/a
```

## Witness history

After witness activation, Tenderdash 3 can report where the node's continuous
witness history begins.

- `Witness base` is the lowest height from which the node holds all required
  witness sidecars through its latest block.
- `Validated base` is the lowest height from which the node has validated all
  required witnesses through its latest block.

Each row appears when Tenderdash reports a positive height. With `--format=json`,
the corresponding fields are `tenderdash.witnessBase` and
`tenderdash.validatedBase`, with `null` when a height is unavailable.

## Emergency switches

From protocol version 16 the evonodes can pause or turn off single Platform features by
flipping an emergency switch (see the Dash Platform Book, "Emergency Switches"). The
`Emergency Switches` row reads them from Drive at its last committed block, and names that
block (on a node that is catching up it is not the network's latest). Drive answers without
Core, so the row is filled even while Core is down or syncing:

- `none flipped at block <height>`: no evonode has a switch flipped.
- A summary such as `1 off, 1 paused, 1 flipped but not paused at block <height>`, followed by
  one row for each of those switches:

```
Emergency Switches: 1 off, 1 paused, 1 flipped but not paused at block 1000
  stopTransfersToCore: off since 2026-12-07 11:00:00 UTC
  assetLockFunding: paused until 2026-12-07 17:30:00 UTC, 210 of 412 evonodes flipped
  keyTypeBls12381: 15 of 412 evonodes flipped
```

- `n/a`: Drive could not tell, because it is not running or not responding, its version
  predates the switches, or the network runs a protocol version below 16.

With `--format=json`, `emergencySwitches` holds every switch Drive knows at the network's
protocol version, with the share of evonodes that flipped it, the pause end and whether it is
paused or off at that block, or `null` when Drive could not tell. `dashmate status` shows the
same row and has the same field under `platform`.

## Related Commands

- [status](./status.md) - Show overall node status
- [status core](./core.md) - Show Core status
- [status services](./services.md) - Show all services status
