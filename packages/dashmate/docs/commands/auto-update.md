# auto-update

Check the installation channel and apply the installed release to running, enrolled nodes when the version step fits their policy.

```bash
sudo dashmate auto-update [--all-homes | --user <name>] [--dry-run] [--format json]
```

| Option | Description |
|--------|-------------|
| `--all-homes` | Run one host tick for all discovered and registered homes. Requires root, the Debian package and an enabled host timer. Unset `DASHMATE_HOME_DIR` first. |
| `--user <name>` | Check the shared package policy and apply only to this owner's home. Requires root. Use `root` for a root-owned home. Set `DASHMATE_HOME_DIR` to select a custom path. |
| `--dry-run` | Preview the package and node steps without refreshing apt lists, saving state, upgrading packages, or restarting services. |
| `--format json` | Write one JSON report per home, one per line, with the package result, installed version, and per-config outcomes. |

The [Debian host timer](../update.md#automatic-updates-on-linux) runs `--all-homes`. Use `sudo systemctl disable --now dashmate-auto-update.timer` to opt out across the host. Per-account timers only [register custom homes](../update.md#custom-homes). With the host timer disabled, a manual `--user` run can apply an installed package but cannot replace it.

The default on mainnet and testnet is `on-lock-in`. Use `patches` to include patch releases, `all` for all final releases, or `off` to opt out. A dry run uses cached two-signer observations. Exit status 1 indicates a failed lookup, failed apply, interrupted restart or outdated Drive. An `--all-homes` run also exits with at least 1 if a home does not answer or a registered home cannot be checked. An off policy, a version still in its soak window, or an expired DKG wait can defer work with exit status 0.
