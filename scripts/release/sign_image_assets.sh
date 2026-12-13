#!/usr/bin/env bash
set -euo pipefail

action="$1"
dir="$2"
tag="$3"
repo="$4"
signer="$5"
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
  for image in drive rs-dapi dashmate-helper; do
    fetch_asset "image-$image.payload" 8192 "$dir/image-$image.payload"
    sig="image-$image.$signer.cosig"
    if jq -e --arg n "$sig" '.assets | any(.name==$n)' <<< "$listing" >/dev/null; then
      fetch_asset "$sig" 1024 "$dir/$sig"
    fi
  done
  COSIGN="$(python3 "$scripts/cosign_binary.py" "$dir" sign)"
  export COSIGN
  node "$scripts/image_approvals.mjs" sign "$dir" "${tag#v}" "$(jq -cn --arg id "$signer" '[$id]')"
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
