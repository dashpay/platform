# Driving the simulator with `idb`

This text was moved from the previous `SKILL.md` and shortened. It was not run again when it was moved.

Use it only when your client has no simulator tool. It replaces the taps, typing and screen reads of [SKILL.md](../SKILL.md); the simulator, build, network, wallet, secrets, data and log sections there apply unchanged. `$U` is your simulator's UDID, `$B` the bundle id and `$S` a scratch folder outside the repository.

## Install and connect

```bash
brew install facebook/fb/idb-companion
pipx install --python /opt/homebrew/bin/python3.12 fb-idb
export PATH="$HOME/.local/bin:$PATH"
xcrun simctl boot $U; xcrun simctl bootstatus $U -b
idb connect $U
```

- Python 3.12 is required: fb-idb 1.1.7 fails on 3.14 with "There is no current event loop in thread 'MainThread'".
- If `idb connect` hangs, or `describe-all` returns one root element with empty bounds, the companion is stale. Find the `idb_companion` process that serves your simulator (`pgrep -fl idb_companion`), `kill` it and connect again. Do not kill all of them: other sessions may use theirs.
- Install and start the app with `xcrun simctl install $U <path to SwiftExampleApp.app>` and `xcrun simctl launch $U $B`.

## Read, tap, type

```bash
idb ui describe-all   --udid $U > $S/tree.json       # accessibility tree, JSON
idb ui describe-point --udid $U X Y                  # element under a point
idb ui tap    --udid $U X Y
idb ui swipe  --udid $U X1 Y1 X2 Y2 --duration 0.3
idb ui text   --udid $U "hello"                      # into the focused field: tap it first
idb ui key    --udid $U 40                           # 40 return, 42 backspace, 43 tab, 44 space
idb ui button --udid $U HOME                         # HOME, LOCK, SIDE_BUTTON, SIRI
xcrun simctl io $U screenshot $S/screen.png
```

Coordinates are points, the same as the frames in the tree. Do not write them down: find the element and tap the centre of its frame. `idb` sees accessibility identifiers (`AXUniqueId`), so the identifiers in `TEST_PLAN.md` work here directly and are safer than labels.

```bash
export PATH="$HOME/.local/bin:$PATH"     # again in each shell
# tap_ui <UDID> <identifier or label>: exact identifier, then exact label, then part of a label
tap_ui() {
    idb ui describe-all --udid "$1" > "$S/tree.json" || return 1
    TREE="$S/tree.json" UDID="$1" WANT="$2" python3 << 'PY'
import json, os, subprocess
want = os.environ['WANT']
with open(os.environ['TREE']) as f:
    items = [i for i in json.load(f) if i.get('enabled')]
tests = (
    lambda i: i.get('AXUniqueId') == want,
    lambda i: i.get('AXLabel') == want,
    lambda i: want in (i.get('AXLabel') or ''),
)
hit = next((i for test in tests for i in items if test(i)), None)
if hit is None:
    raise SystemExit(f'no enabled element matches {want!r}')
frame = hit['frame']
x = int(frame['x'] + frame['width'] / 2)
y = int(frame['y'] + frame['height'] / 2)
subprocess.run(['idb', 'ui', 'tap', '--udid', os.environ['UDID'], str(x), str(y)], check=True)
print(f"tapped {hit.get('AXLabel')!r} at ({x},{y})")
PY
}

tap_ui "$U" wallets.addWalletButton
```

## Pitfalls

- `describe-all` also returns disabled and passive elements: filter on `enabled`.
- `AXLabel` is not unique ("Confirmed", chevrons). Prefer `AXUniqueId`, or narrow by the frame's `y`.
- Tab bar items may be missing from `describe-all`, which then shows one "Tab Bar" group. `describe-point` at the tab's position returns the item with its label and frame.
- Menu items enter the tree only after you tap the menu's button. Read the tree again after that, and after every navigation, sheet or alert.
- Save the tree to a file before you look at it: `head` cuts the JSON in the middle.
- Pass values to Python through the environment and a heredoc, as above, not into `python3 -c`.
- On the recovery phrase screen `describe-all` contains the phrase, so neither it nor `tap_ui` may run there. Ask the user to do that step by hand: write the phrase down, unless the wallet is disposable, turn on "I wrote it down", then tap "Create Wallet". Go on only when the user says that the wallet list is back: the app writes the wallet to the store before it closes that screen.
