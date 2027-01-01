# Updating Dashmate

This guide explains how to update Dashmate and your node to the latest version.

For a dashnet-managed host, follow dashnet's update procedure.

## Basic Update

Run `dashmate update` in a terminal. Dashmate checks the installation channel and asks before installing a newer release and restarting the selected node. If the package is current but the node still runs older services, the offer is for a restart only. Press Enter to decline and check the gateway certificate and pull images as usual. A bare non-interactive invocation does the usual check and pull, with no package lookup or restart.

Use `dashmate update --upgrade` to authorize a final release within the current major version. On a Debian installation, Dashmate checks the locally installed release keys. At least one maintainer enrolled in the [release policy](../src/update/release/policy.js) must approve the release manifest with both OpenPGP and SLH-DSA. Dashmate verifies the hash and control fields of the downloaded package before installing it. Dashmate installs the local file with archive sources disabled so apt cannot substitute another file at the same version. If dependencies are missing, Dashmate first downloads them using the host's apt policy. Once a package with [the apt hook](#the-apt-hook) is installed, a plain `apt upgrade` passes the same signature check. Installing that first package trusts the online archive key alone.

Use the terminal offer to approve a new major version. To request a particular beta or release candidate, enable the [testing suite](installation.md#prereleases) and run, for example, `dashmate update --upgrade --prerelease 5.3.0-rc.2`. Manual installs honor package holds and can proceed with the timer disabled, as soon as any active tick finishes. On npm, manual upgrades require a terminal and trust the configured npm registry.

A successful update keeps the current and the previous Docker image of each service and removes older ones. See [Old Docker images](commands/update.md#old-docker-images).

### Install and apply while the node is running

For 5.1 → 5.2 and later upgrades within the same major version, install the new release using the same channel as your current installation. On a Debian package installation with the Dash apt repository configured, use apt.

```bash
sudo apt update && sudo apt install --only-upgrade dashmate
```

On an npm installation, use npm.

```bash
npm install -g dashmate
```

Confirm the new version with `dashmate --version`, then apply it as the user who owns the Dashmate home directory.

```bash
dashmate update --apply
```

When upgrading or applying as root, use a root-owned Dashmate home with root-owned files and directories that only root can write. Set `DASHMATE_HOME_DIR` in the environment to the real path if the home is in a custom location or behind a symlink. When run as root, `--upgrade`, `--apply`, and the terminal offer ignore the working directory's `.env` file.

If the running helper is missing or uses a different release, Dashmate pulls the images, renders the service files, and waits for a DKG-safe window before restarting the node. The wait can take minutes and has no upper bound. Use tmux or screen for remote sessions and avoid wrapping the command in `timeout`. If you interrupt the restart and the node is down, run `dashmate start`.

For a host with multiple configs, run the command once per config using `--config=<name>`. Stopped nodes stay stopped. Helpers built from local sources skip the restart. For a local network, follow [Local Network Updates](#local-network-updates).

## Automatic updates on Linux

The Debian package supports four modes. A stored `null` follows the network default, which is `on-lock-in` on mainnet and testnet and `off` elsewhere. Local configs never participate.

| Mode | What the timer can install |
| --- | --- |
| `off` | Nothing. Update manually before activation or the node can halt. |
| `on-lock-in` | A newer final release that advances protocol support toward a locked-in version beyond the running Drive's capabilities. |
| `patches` | The same upgrades plus patch releases and package rebuilds within the installed minor. |
| `all` | Every newer final release, including protocol, Dash Core and breaking changes. |

Choose a mode at setup with `--auto-update=patches`, or change it after setup. Use `null` to restore the network default.

```bash
dashmate config set dashmate.autoUpdate.mode patches --config=mainnet
dashmate config set dashmate.autoUpdate.mode null --config=mainnet
```

Development builds migrate `patch` to `patches`, `minor` and `major` to `all`, and the old seeded `off` to `null`. Set `off` again after migrating if you want to opt out.

### Debian packages

The Debian package enables `dashmate-auto-update.timer` when first installed or upgraded from 5.1.x. Later upgrades preserve an administrator's choice. To opt out for the whole host, including registered custom homes, run

```bash
sudo systemctl disable --now dashmate-auto-update.timer
```

To opt back in, run `sudo systemctl enable --now dashmate-auto-update.timer`. Check `dashmate status` for the reason a mode is inactive.

Each tick checks root and local accounts in `/etc/passwd` with UID 1000 or greater, excluding nobody and UID 65534. The account must own a real `~/.dashmate` directory and have access to the system Docker socket at `/var/run/docker.sock`. The account's Docker context must reach that same daemon. Rootless Docker is unsupported. The supervisor installs the package as root and runs node operations as each home owner.

#### Custom homes

For another home or an account outside the scan, register the owner. For example, run `sudo systemctl edit dashmate-auto-update@ubuntu.service` and enter an absolute path in the service drop-in.

```ini
[Service]
Environment=DASHMATE_HOME_DIR=/srv/ubuntu/dashmate
```

If you used `EnvironmentFile=` in a 5.2.0 prerelease, switch to the inline path above before upgrading. Remove any `EnvironmentFile=` paths from the drop-in and add an empty `EnvironmentFile=` under `[Service]` to clear inherited files. After saving, run `systemctl show -p Environment -p EnvironmentFiles dashmate-auto-update@ubuntu.service` and check that it shows the expected `DASHMATE_HOME_DIR` and no paths under `EnvironmentFiles`.

Then run `sudo systemctl enable --now dashmate-auto-update@ubuntu.timer`. This instance only registers the home. It never runs an update by itself. The owner's default home still participates if it qualifies. To unregister the extra home, run `sudo systemctl disable --now dashmate-auto-update@ubuntu.timer`.

#### Shared package

The Debian package is shared across homes on the same Docker host. Dashmate checks all participating homes before replacing it and honors the strictest participating mode. Only running nodes count. A running mainnet or testnet node on `off` vetoes package replacement. Stopped nodes start on whatever version is installed later. Core-only nodes and nodes with a custom or locally built Drive image abstain on `on-lock-in`. On `patches` they can hold every other node to the installed minor, even during lock-in. Update custom images yourself. An unreadable registered home blocks package replacement. An unreadable unregistered home is skipped unless it does not answer at all. Each tick checks the system daemon for unknown running projects before looking for releases and again while holding config locks before installation.

Unknown running projects block replacement by default. If you manage those projects centrally, set `Environment=DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE=1` in a drop-in for **`dashmate-auto-update.service`**. Move any existing setting from the per-account service. This accepts unknown projects only. A veto, a stricter policy or a failed registration still blocks the upgrade.

#### Homes that do not answer

The timer looks at the home of every account that can use Docker, whether or not it runs a node. A home counts as not answering only if its directory check gets no answer within 5 seconds or cannot be started. If the disk or network mount behind one of them does not answer, no new package is installed on this host, because that home may be set to `off`. The other homes still get a release that is already installed. If a home first fails to answer during the final check before installation, all homes wait until the next run. The service shows as `failed`, and `journalctl -u dashmate-auto-update.service` names the home. To get new packages again, do one of these:

- Repair the mount, or detach it with `sudo umount -f -l <mount point>`.
- If the account runs no node, remove it from the `docker` group: `sudo gpasswd -d <account> docker`.
- Unregister a custom home that is gone.
- Install the release by hand: `sudo apt update && sudo apt install --only-upgrade dashmate`. The next tick applies it to the other homes.

### Global npm installs

Automatic updates require the Debian package. Install it, run `npm uninstall -g dashmate` and `hash -r`, and check that `command -v dashmate` prints `/usr/bin/dashmate`.

### What a tick does

The timer checks every six hours. It asks local Drive for the locked-in protocol through gRPC on the container bridge. Make sure the host can reach port 26670 there. No external discovery runs while a participating `on-lock-in` node has no open lock-in, or while the installed package enrolls fewer than two signers. Nodes still check whether a manually installed package needs applying.

Two distinct enrolled maintainers must each sign the manifest with both OpenPGP and SLH-DSA. The wait starts when this host verifies both approvals. It lasts six hours within the installed minor and 72 hours otherwise. Dashmate selects the highest ready release allowed by every participant. A GitHub copy missing from a healthy apt index waits at least 48 hours from the first two approvals. That extra delay does not apply if apt refresh fails or the copy in apt is unusable. Local apt pins still apply.

For lock-in Dashmate stays at or below the locked-in protocol. It can restart onto a manually installed newer protocol. A release marked `unattended: false` requires manual installation and restart. Read the release notes before running `dashmate update` or, if already installed, `dashmate update --apply`.

A missed activation can leave Drive restarting. The timer retries the local probe and can reuse a prior observation for the same project, network, chain and image. Testnet's one-hour epoch is shorter than the wait, so expect downtime until a signed final release is ready. If Drive never answers and there is no saved observation, upgrade by hand. If `dashmate update --apply` refuses a partial restart, run `dashmate stop` and then `dashmate start` for the affected config. Check the Drive image if status reports `drive-outdated`.

Dashmate applies the installed version to running enrolled configs only when the step fits the config's policy. A DKG wait uses up to four hours and shares a five-hour window with the rest of the tick. When that window ends, Dashmate leaves Core running and resumes the remaining configs on the next tick. A restart already underway can finish after the pre-stop window. On Debian packages, systemd caps the entire tick at 5 hours 45 minutes. Check `dashmate status` for the last outcome and releases outside the policy. If status reports an interrupted restart, follow the config-specific `dashmate start` or `dashmate restart` command it prints.

To preview all homes, run `sudo dashmate auto-update --all-homes --dry-run --format json`. The first home rotates between ticks. A manual `sudo dashmate auto-update --user ubuntu` checks peers but applies only to that user's home. While the host timer is disabled this manual command can still apply an already installed package according to its mode. It cannot install a package. Use `dashmate update --upgrade` for an urgent manual upgrade.

## The apt hook

The Debian package registers a check with apt in `/etc/apt/apt.conf.d/90dashmate-verify`. Before apt hands a dashmate package to dpkg, through `apt upgrade`, `apt install`, unattended-upgrades or Dashmate's own installs, the installed dashmate checks the package. At least one maintainer enrolled in the [release policy](../src/update/release/policy.js) must sign the same release manifest with both OpenPGP and SLH-DSA. That manifest must list the package's SHA-256 under the version apt announced. Only then does the hook parse the package's control fields, which must match that version exactly. The apt index signature alone cannot authorize a different package or pass off an older signed package as a newer one.

Adding Dash's archive to the system's `unattended-upgrades` accepts the apt hook's single-maintainer threshold and bypasses the Dashmate timer's waiting period and mode checks.

For a plain apt run, the check downloads the release signatures from GitHub and gives up after 60 seconds. Dashmate's own installs leave the signatures they verified for the check, so it needs no network for them.

The check refuses:

- a package whose SHA-256 is missing from the signed release manifest, or a manifest without both signatures from the same enrolled maintainer;
- a downgrade. To roll back on purpose, check the older package by hand with the `gpgv` steps of the [installation guide](installation.md#debian-package-from-the-github-releases-page) and install it with `sudo dpkg --install`;
- dev and alpha builds: they are never signed by an enrolled maintainer, so the check has no exception for them. Install them with `sudo dpkg --install` after checking them by hand;
- a package file that a user other than root owns, or that its group or other users can write, even when the group is root's, or a package file in a directory that a user other than root can write or owns, such as a download under `/tmp`. dpkg opens the file again after the check, so only root may be able to replace it. Copy a downloaded package into a directory that only root can write and install it from there:

  ```bash
  sudo install -d -m 0700 /root/dashmate-deb \
    && sudo install -m 0644 "$DASHMATE_DEB" /root/dashmate-deb/ \
    && sudo apt install "/root/dashmate-deb/$(basename "$DASHMATE_DEB")"
  ```

- anything it cannot read with certainty: another hook protocol than version 3, a malformed or truncated line, or two dashmate packages in one run.

A refusal prints one line naming what failed and stops the whole apt run, so apt installs none of the run's packages. To install the other packages, hold dashmate, run apt again and release the hold:

```bash
sudo apt-mark hold dashmate
sudo apt upgrade
sudo apt-mark unhold dashmate
```

Then upgrade dashmate with `sudo dashmate update --upgrade`.

Removing dashmate is never checked, so a broken installation stays removable. `apt remove dashmate` deletes the hook together with the package. `90dashmate-verify` is part of the package and not a configuration file: every install of dashmate replaces it, even an edited copy.

`dpkg --install` runs no apt hook, so the check does not cover it. That is the manual path for a package checked by hand. Neither does the check protect the first install of dashmate, or the upgrade from a version without the hook to the first version with it.

The check does not read apt's proxy settings, such as `Acquire::https::Proxy`. On a host that reaches GitHub only through a proxy that apt alone is configured for, the check cannot download the signatures, so it refuses a plain apt upgrade of dashmate. Install dashmate there with `sudo dpkg --install` after checking the package by hand.

If the installed check itself fails on every run and blocks apt, turn it off:

```bash
sudo rm /etc/apt/apt.conf.d/90dashmate-verify
```

While the file is gone, apt installs dashmate on the strength of the archive key alone. The next dashmate install restores the file.

## Update with the node stopped

### Installing the new dashmate version

Install the new version of dashmate the same way you installed it originally (see [Installation](installation.md)).

#### Debian package

On Debian and Ubuntu, update dashmate with apt from Dash's apt repository. dashmate packages from 5.1.0-rc.2 on add the repository when they are installed, so it is configured whether you installed dashmate from the repository or from a downloaded package (see [A host without the repository](#a-host-without-the-repository) for older ones).
Download the new package before you stop the node, so a failed download never leaves the node stopped. This block refreshes apt's indexes, compares the installed version with the one apt would install, and downloads that version only if it is newer:

```bash
DASHMATE_VERSION=""
if sudo apt update --error-on=any; then
  DASHMATE_INSTALLED="$(dpkg-query -W -f='${Version}' dashmate)"
  DASHMATE_CANDIDATE="$(LC_ALL=C apt-cache policy dashmate | awk '$1 == "Candidate:" { print $2 }')"
  if [ -n "$DASHMATE_INSTALLED" ] && [ -n "$DASHMATE_CANDIDATE" ] \
    && dpkg --compare-versions "$DASHMATE_CANDIDATE" gt "$DASHMATE_INSTALLED"; then
    if sudo apt install --only-upgrade --download-only "dashmate=$DASHMATE_CANDIDATE"; then
      DASHMATE_VERSION="$DASHMATE_CANDIDATE"
      echo "Downloaded dashmate $DASHMATE_VERSION"
    else
      echo "Could not download dashmate $DASHMATE_CANDIDATE. Leave the node running and try again later." >&2
    fi
  else
    echo "No new dashmate package: apt offers none newer than ${DASHMATE_INSTALLED:-the installed one}. Leave the node running and skip the install step."
  fi
else
  echo "apt update failed. Leave the node running, fix the error and try again." >&2
fi
```

apt keeps the downloaded package in its cache. After stopping the node with `dashmate stop` (see the examples below), install that version in the same shell. `--no-download` makes apt use the cached package only, so the install never downloads anything while the node is stopped:

```bash
if [ -n "$DASHMATE_VERSION" ]; then
  sudo apt install --only-upgrade --no-download "dashmate=$DASHMATE_VERSION"
else
  echo "No downloaded dashmate version found, so nothing was installed. Run the download step again in this shell." >&2
fi
```

Use these commands to download the package before stopping the node and install only Dashmate.
If the download step prints `No new dashmate package`, there is no dashmate package to install, so leave the node running and skip the install step: a prerelease is offered only if you [follow prereleases](installation.md#prereleases). The component images can still have updates, so go on with `dashmate update` (see the [example update process](#example-update-process)).
Without `--error-on=any`, `apt update` succeeds even when it cannot reach a repository and goes on with the indexes it already has, so the block could miss a new release or report one apt can no longer download. With it, an error in any configured repository stops the block, so fix or disable a failing repository of another vendor before you update.

##### A host without the repository

dashmate packages older than 5.1.0-rc.2 do not add the repository, so on a host that runs one, `/etc/apt/sources.list.d/dashmate.sources` does not exist and apt finds no new dashmate.
Add the repository once with the [commands in the installation guide](installation.md#debian-and-ubuntu-dashs-apt-repository), which end with `sudo apt update` and install nothing, then update as above.
You can also download the new package from the GitHub releases page with the [download block in the installation guide](installation.md#debian-package-from-the-github-releases-page) before you stop the node, and install it after `dashmate stop` with the [install block](installation.md#installing-the-downloaded-package). It adds the repository, so later updates come through apt.

#### Node package

If you installed dashmate with NPM, install the new version after stopping the node with `dashmate stop`:

```bash
npm install -g dashmate
```

### Example update process:

Run the steps one at a time in the same shell, and stop at the first one that fails:

* With the Debian package, run `dashmate stop` only after the download step printed `Downloaded`.
* Before `dashmate update`, check that `dashmate --version` shows the new version.
* If a step after `dashmate stop` fails, run `dashmate start` to bring the node back on the version it has, then fix the problem and start over.
* If the download step printed `No new dashmate package`, there is no package to install: leave the node running, skip `dashmate stop`, the install step and the version check, and run `dashmate update`. If it shows `updated` for any service, run `dashmate restart` so the node uses the new images; if every service is `up to date`, there is nothing to restart.

```bash
# Debian package only: download the new package first (see above)
$ dashmate stop
# Install the new dashmate version (Debian package or NPM, see above)
$ dashmate --version
$ dashmate update
╔══════════════════╤══════════════════════════════╤════════════╗
║ Service          │ Image                        │ Updated    ║
╟──────────────────┼──────────────────────────────┼────────────╢
║ Core             │ dashpay/dashd:19.1.0         │ up to date ║
║ Drive ABCI       │ dashpay/drive:0.24           │ updated    ║
║ Drive Tenderdash │ dashpay/tenderdash:0.11.2    │ up to date ║
║ rs-dapi          │ dashpay/rs-dapi:0.24         │ updated    ║
║ Gateway          │ dashpay/envoy:0.24           │ updated    ║
║ Dashmate Helper  │ dashpay/dashmate-helper:0.24 │ updated    ║
╚══════════════════╧══════════════════════════════╧════════════╝
$ dashmate start
```

You can also use JSON format for programmatic access:

```bash
$  dashmate update --format=json --config local_1 | jq
```

```json
[
  {
    "name": "dashmate_helper",
    "title": "Dashmate Helper",
    "updated": "error",
    "image": "dashpay/dashmate-helper:3.0.0-dev.1"
  },
  {
    "name": "core",
    "title": "Core",
    "updated": "up to date",
    "image": "dashpay/dashd:23"
  },
  {
    "name": "drive_abci",
    "title": "Drive ABCI",
    "updated": "error",
    "image": "drive:local"
  },
  {
    "name": "drive_tenderdash",
    "title": "Drive Tenderdash",
    "updated": "up to date",
    "image": "dashpay/tenderdash:1.5"
  },
  {
    "name": "rs_dapi",
    "title": "rs-dapi (Rust DAPI)",
    "updated": "error",
    "image": "rs-dapi:local"
  },
  {
    "name": "gateway",
    "title": "Gateway",
    "updated": "up to date",
    "image": "dashpay/envoy:1.39.0-impr.1"
  }
]
```

## Major Updates

A major update installs and starts the same way as any other update, with no reset, unless the release notes say otherwise (see [Updates After a Platform Chain Restart](#updates-after-a-platform-chain-restart)).
Platform upgrades are protocol upgrades that the network activates, and dashmate applies any change to the configuration format itself through migrations when the new version first runs.
Follow the [example update process](#example-update-process) above: download the new Debian package before you stop the node, stop it, install the new version, check `dashmate --version`, run `dashmate update` and start the node.

## Updates After a Platform Chain Restart

A testnet or devnet may restart Platform from a new genesis, which starts its Platform chain again from block one. Mainnet Platform has not been restarted.
Only then is the node's old Platform data useless, and it has to be removed with `dashmate reset --platform`.
The reset asks for confirmation, then removes the Platform containers and the Drive and Tenderdash data, and keeps the configuration and the Core data.
Each testnet restart so far has shipped its new genesis in a dashmate release, as a configuration migration that applies when the new version first runs, so install that release before the reset.
A node that does not run Platform (`platform.enable` is `false`) can skip the reset. If it ran Platform before, it still has that old Platform data, and it would use it if Platform were enabled again. `dashmate reset --platform` clears that data on such a node too, and leaves its configuration as it is.

As with any update, run the steps one at a time in the same shell, and stop at the first one that fails:

* With the Debian package, run `dashmate stop` only after the download step printed `Downloaded`. If it printed `No new dashmate package`, leave the node running, unless `dashmate --version` already shows the release the restart needs: then skip the install step.
* Check that `dashmate --version` shows the new version before you reset Platform data.
* If a step fails before `dashmate reset --platform`, nothing has been removed: run `dashmate start` to bring the node back on the version it has, then fix the problem and start over.
* If `dashmate reset --platform` or a later step fails, fix the problem, run that step again and finish the remaining steps in order. Running the reset again is safe. The node starts with an empty Platform chain, which is what the restarted network needs.

```bash
# Debian package only: download the new package first (see above)
$ dashmate stop
# Install the new dashmate version (Debian package or NPM, see above)
$ dashmate --version
$ dashmate reset --platform
$ dashmate update
$ dashmate start
```

On a devnet, dashmate does not bring the new genesis. Set the genesis the devnet's operators publish with `dashmate config set platform.drive.tenderdash.genesis '<genesis JSON>'` before `dashmate start`.

Dashmate preserves the published `genesis.app_state`. If it is absent, check that
`platform.drive.tenderdash.initialProtocolVersion` matches the version the operators chose
for the first block. This setting takes precedence over the [legacy genesis version and default](config/tenderdash.md#tenderdash-genesis-configuration).

### Do not add `--hard`

`dashmate reset --platform --hard` is not needed for a chain restart, and it removes things the node still needs:

* It sets the whole Platform part of the configuration back to the defaults. On an evonode this clears the Tenderdash node key, whose node ID is registered on the network for this evonode, and dashmate does not create a new one for a masternode: the key stays empty until you set it again.
* It also resets the gateway and SSL settings, and deletes the configuration's `platform` directory in the dashmate home directory (`~/.dashmate/<config name>/platform` by default), which holds the SSL certificate and its private key.

Plain `dashmate setup` does not repair any of this: it refuses to run for a preset that is already configured, so it cannot be re-run on a configured node.
The reset it suggests instead, `dashmate reset --config <preset> --hard`, also removes the Core data and sets the preset's whole configuration, Core and Platform settings alike, back to the defaults, so it is not a way back for an evonode either.
The way back is `dashmate setup --platform`, which sets up only the Platform part again. An evonode needs the node key it had, so back it up before the hard reset: see [Starting Platform Over](#starting-platform-over).

A hard Platform reset looks up the defaults by the configuration's `group`, or by its name when it has no group. dashmate has defaults for `base`, `local`, `mainnet` and `testnet`. A configuration whose group is one of these is reset to that group's defaults whatever its own name is, so a configuration made with `dashmate config create` and put in group `testnet` is reset, not refused. Any other configuration, such as one with no group and a name of its own, or a member of a group with another name, has nothing to reset its Platform options to, so dashmate refuses the hard Platform reset there and changes nothing.

## Starting Platform Over

`dashmate reset --platform --hard` sets every Platform option back to the preset's defaults: the node key, the Platform ports, the certificate provider and the certificate. Nothing of Platform survives it. On mainnet it also disables Platform, because the mainnet preset does. Set Platform up again with `dashmate setup --platform`, which configures only Platform and leaves Core as it is.

An evonode's node key is bound to its registration (the ProRegTx or a later ProUpServTx records its node ID), and the hard reset keeps no copy of it, so the flow starts with a backup into a new directory in your home directory, named after the config, that only you can open. `mkdir` refuses a directory or file of that name that exists, so an earlier backup is never lost or written into; a failed export removes what it wrote, so the command can run again; and the parentheses keep the `umask` from staying set in your shell. Check that the backup is not empty before you reset, and keep it in that directory or another one only you can open:

```bash
$ dashmate stop --platform --config testnet            # skip if Platform is not running
$ (umask 077 && mkdir -m 700 "$HOME"/node-key-testnet && set -o noclobber && { dashmate config get platform.drive.tenderdash.node.key --config testnet > "$HOME"/node-key-testnet/node-key || { rm -f "$HOME"/node-key-testnet/node-key; rmdir "$HOME"/node-key-testnet; exit 1; }; })
$ dashmate reset --platform --hard --config testnet
$ dashmate setup --platform --config testnet --platform-node-key-file "$HOME"/node-key-testnet/node-key
$ dashmate update --config testnet                     # now pulls the Platform images
$ dashmate start --platform --config testnet           # or `dashmate start --config testnet` if Core is stopped
```

`setup --platform` reads the registration from the masternode list, through Core, and accepts only the key whose node ID is registered. If Core is stopped it starts Core for the duration of the command and waits until Core has synced. It also obtains the gateway certificate.

Run setup before `update`. On mainnet the reset disables Platform, so an earlier `update` pulls no Platform images, and `dashmate start` runs Core alone without saying so: nothing reminds you that Platform still has to be set up. On testnet an earlier `update` says that Platform must be set up first and skips its certificate check, and `start`, `restart` and `core reindex` refuse to start Platform, on a masternode and on an Evo fullnode, until it is set up. To run Core alone in the meantime, disable Platform with `dashmate config set platform.enable false --config testnet`; setup enables it again.

If `platform.quorumList.enabled` is `true`, stop the whole node with `dashmate stop --config testnet` instead: `stop --platform` also stops Core then.

To combine this with a dashmate upgrade, do the normal upgrade first (stop the node, install the new version, check `dashmate --version`), then continue from the backup above; Platform is already stopped.

Unattended, with the key read from stdin rather than the command line:

```bash
$ dashmate setup --platform testnet --non-interactive --ssl-provider letsencrypt \
    --platform-node-key-file - < "$HOME"/node-key-testnet/node-key
```

See [setup](./commands/setup.md#platform-only-setup) for every flag.

### Lost node key

dashmate cannot recover a deleted node key, and it does not change a registration. Register a new key first, then set Platform up with it:

1. Generate a key in DMT, or with `tenderdash gen-node-key` where Tenderdash is installed: it prints a `node_key.json`; redirect it into a file only you can read.
2. Submit a ProUpServTx with the new node ID and the existing endpoints: DMT "Update service", or `protx update_service_evo` in the Dash-Qt console. Its third argument is the operator BLS private key, so do not paste it into a shell. Update the DMT entry too, or a later DMT "Update service" sends the old node ID again.
3. Wait until the transaction is mined, then run `dashmate setup --platform --config testnet --platform-node-key-file <file>`. The check confirms the new registration.

Until then dashmate refuses to start Platform on the node. To run Core alone in the meantime, disable Platform with `dashmate config set platform.enable false --config testnet`; setup enables it again.

## Local Network Updates

Before applying an upgrade to a local network, stop it with `dashmate group stop --group local` and reset it with `dashmate group reset --group local --hard`, which removes the local configurations. Name the group: without `--group`, both commands act on the current default group, which may not be `local`. Then set it up again with `dashmate setup local`.

### Local networks and devnets upgraded from 5.1

A node builds the genesis of its Platform chain from `platform.drive.tenderdash.initialProtocolVersion`, so a node that joins a running network, or replays it after `dashmate reset --platform`, needs the version the chain started with. A network started by dashmate 5.1 started at `15`, and the upgrade pins that value.

dashmate 5.2.0-dev.1 and 5.2.0-dev.2 pinned `16` instead. A node of such a network stops at height `0` with `wrong Block.Header.ConsensusHash` after a reset, and so does a new node joining it. A later upgrade does not change the stored value: a network that was started at `16` has the same configuration. If the chain started at `15`, set the version on every node of the network, including `local_seed`, then reset the Platform data of the node that stopped:

```bash
$ dashmate config set platform.drive.tenderdash.initialProtocolVersion 15 --config local_1
$ dashmate reset --platform --force --config local_1
$ dashmate start --platform --config local_1
```

The reset leaves Core running, so only Platform is started. If Core is stopped, run `dashmate start --config local_1` instead.

On a devnet, use the version its operators started it with. Where `genesis.app_state` is set, it decides instead of `initialProtocolVersion`. If the whole network has been started again from genesis since it was upgraded, keep `16`.

## Notes on Compatibility

When upgrading between major versions, always check the release notes for any breaking changes or special upgrade instructions.
