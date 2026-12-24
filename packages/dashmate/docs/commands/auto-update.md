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

Run this command from the [systemd timer or generated cron entry](../update.md#automatic-updates-on-linux). Exit status 1 indicates a failed lookup, apply, or interrupted restart. An off policy, a version still in its soak window, or an expired DKG wait can defer work with exit status 0.
