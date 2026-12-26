# auto-update

Check the installation channel and apply the installed release to running, enrolled nodes when the version step fits their policy.

```bash
dashmate auto-update [--user <name>] [--dry-run] [--format json]
```

| Option | Description |
|--------|-------------|
| `--user <name>` | Select the home owner on a Linux Debian-package installation. Requires root. Use `root` for a root-owned home. |
| `--dry-run` | Preview the package and node steps without refreshing apt lists, saving state, upgrading packages, or restarting services. |
| `--format json` | Write one JSON report with the package result, installed version, and per-config outcomes. |

Run this command from the [Debian systemd timer](../update.md#automatic-updates-on-linux). The default on mainnet and testnet is `on-lock-in`. Use `patches` to include patch releases, `all` for all final releases, or `off` to opt out. A dry run uses cached two-signer observations. Exit status 1 indicates a failed lookup, failed apply, interrupted restart or outdated Drive. An off policy, a version still in its soak window, or an expired DKG wait can defer work with exit status 0.
