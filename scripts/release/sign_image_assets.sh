#!/usr/bin/env bash
set -euo pipefail

action="$1"
dir="$2"
tag="$3"
repo="$4"
signer="$5"
# sign only: --image-key=<encrypted-pem> or --image-piv, used when an approval is missing.
mode="${6:-}"
scripts="$(cd "$(dirname "$0")" && pwd)"
release_id="$(gh api "repos/$repo/releases/tags/$tag" --jq '.id')"
list_assets() {
  gh api --paginate --slurp "repos/$repo/releases/$release_id/assets?per_page=100" | jq '{assets: add}'
}
listing="$(list_assets)"
fetch_asset() {
  local name="$1" cap="$2" output="$3" id
  id="$(jq -er --arg n "$name" --argjson cap "$cap" '[.assets[] | select(.name==$n and .state=="uploaded" and .size>0 and .size<=$cap)] | select(length==1) | .[0].id' <<< "$listing")"
  gh api -H 'Accept: application/octet-stream' "repos/$repo/releases/assets/$id" > "$output"
  [[ "$(wc -c < "$output")" -le "$cap" ]]
}

if [[ "$action" == sign ]]; then
  fetch_asset image-lock.json 16384 "$dir/image-lock.json"
  fetch_asset image-core.payload 8192 "$dir/image-core.payload"
  fetch_asset image-core.cosig 1024 "$dir/image-core.cosig"
  missing=false
  for image in drive rs-dapi dashmate-helper; do
    fetch_asset "image-$image.payload" 8192 "$dir/image-$image.payload"
    sig="image-$image.$signer.cosig"
    if jq -e --arg n "$sig" '.assets | any(.name==$n)' <<< "$listing" >/dev/null; then
      fetch_asset "$sig" 1024 "$dir/$sig"
    else
      missing=true
    fi
  done
  approve=("$scripts/image_approvals.mjs" sign "$dir" "${tag#v}" "$(jq -cn --arg id "$signer" '[$id]')")
  # An approval already on the release is reused, so the key is needed only for a missing one.
  # Image signatures are ECDSA P-384 over SHA-384 and have no Rekor entry.
  if [[ "$missing" == false ]]; then
    node "${approve[@]}"
  elif [[ "$mode" == --image-key=* ]]; then
    # The passphrase reaches the signer on stdin, never in its arguments or environment.
    if [ -t 0 ]; then
      IFS= read -rs -p 'Image key passphrase: ' passphrase
    else
      IFS= read -r passphrase
    fi
    echo >&2
    printf %s "$passphrase" | node "${approve[@]}" "$mode"
    unset passphrase
  elif [[ "$mode" == --image-piv ]]; then
    # piv_sign.py runs under the Python of yubikey-manager.
    python="${DASHMATE_PIV_PYTHON:-}"
    if [ -z "$python" ]; then
      python=python3
      if command -v brew > /dev/null 2>&1; then
        ykman_python="$(brew --prefix ykman 2> /dev/null || true)/libexec/bin/python"
        [ ! -x "$ykman_python" ] || python="$ykman_python"
      fi
    fi
    if ! "$python" -I -c 'import ykman, yubikit.piv' > /dev/null 2>&1; then
      echo "Error: $python cannot import yubikey-manager. Install it (brew install ykman, or pip install yubikey-manager)," \
        "or set DASHMATE_PIV_PYTHON to the Python that has it." >&2
      exit 1
    fi
    DASHMATE_PIV_PYTHON="$python" node "${approve[@]}" "$mode"
  else
    echo "Error: an image approval is missing; pass --image-key=<encrypted-pem> or --image-piv" >&2
    exit 2
  fi
elif [[ "$action" == upload ]]; then
  for image in drive rs-dapi dashmate-helper; do
    sig="image-$image.$signer.cosig"
    if ! jq -e --arg n "$sig" '.assets | any(.name==$n)' <<< "$listing" >/dev/null; then
      gh release upload "$tag" "$dir/$sig" --repo "$repo"
    fi
    listing="$(list_assets)"
    fetch_asset "$sig" 1024 "$dir/attached-$sig"
    cmp "$dir/$sig" "$dir/attached-$sig"
  done
else
  exit 2
fi
