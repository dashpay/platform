#!/usr/bin/env bash

set -euo pipefail

cmd_usage="Usage: scripts/release/sign_dashmate_checksums.sh --tag=<tag> --key=<fingerprint> --commit=<sha> --slh-key=<encrypted-pem> (--image-key=<encrypted-pem> | --image-piv) [--upload]

Signs the SHA256SUMS of a published release with a maintainer's OpenPGP and SLH-DSA keys. It first checks
that the release workflow made the file from the given commit, that the dashmate jobs of its runs
are done (the SDK builds may still run), and that the file is exactly the list of the dashmate
packages the release serves, downloaded into a new empty directory.

Each first-party image is signed with the signer's enrolled ECDSA P-384 image key, either an encrypted
PKCS#8 key on disk (--image-key) or a YubiKey holding it in PIV slot 9C (--image-piv, which needs
yubikey-manager on the signing host). Image signatures have no Rekor entry.
Without --upload the signatures are made and verified, then discarded. With --upload every check runs again, the release is checked once
more right before the upload, and the per-signer assets are attached and read back before finalization.

  Options:
  --tag=TAG                  - release tag, e.g. v5.1.0
  --key=FINGERPRINT          - full fingerprint of the primary key to sign with; spaces are
                               allowed. gpg signs with its newest signing subkey.
  --commit=SHA               - full sha of the release PR's merge commit; the tag and the newest
                               release.yml run of the tag must both name it
  --slh-key=FILE             - encrypted SLH-DSA PKCS#8 private key
  --image-key=FILE           - encrypted P-384 PKCS#8 image key; its passphrase is asked for
                               only when an image approval is missing
  --image-piv                - sign images with the YubiKey holding the image key in PIV slot 9C
  --upload                   - attach both approvals and dispatch finalization
  --repo=OWNER/NAME          - repository, default dashpay/platform
  -h          --help         - show help
"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
fail() {
  echo "Error: $*" >&2
  exit 1
}

usage_error() {
  echo "Error: $*" >&2
  echo "$cmd_usage" >&2
  exit 2
}

TAG=""
KEY=""
SLH_KEY=""
IMAGE_KEY=""
IMAGE_PIV=false
COMMIT=""
UPLOAD=false
REPO="dashpay/platform"

for i in "$@"
do
  case ${i} in
    -h|--help)
      echo "$cmd_usage"
      exit 0
      ;;
    --tag=*)
      TAG="${i#*=}"
      ;;
    --key=*)
      KEY="${i#*=}"
      ;;
    --slh-key=*)
      SLH_KEY="${i#*=}"
      ;;
    --commit=*)
      COMMIT="${i#*=}"
      ;;
    --image-key=*)
      IMAGE_KEY="${i#*=}"
      ;;
    --image-piv)
      IMAGE_PIV=true
      ;;
    --upload)
      UPLOAD=true
      ;;
    --repo=*)
      REPO="${i#*=}"
      ;;
    *)
      usage_error "unknown option ${i}"
      ;;
  esac
done

# Matched as one string, so a value spanning lines cannot pass on one of them.
tag_pattern='^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'
if ! [[ "${TAG}" =~ ${tag_pattern} ]]; then
  usage_error "--tag must be a release tag such as v5.1.0, got '${TAG}'"
fi

# A short key id can match more than one key, so only a full fingerprint is accepted.
KEY="$(echo "${KEY}" | tr -d ' ' | tr 'a-f' 'A-F')"
key_pattern='^([0-9A-F]{40}|[0-9A-F]{64})$'
if ! [[ "${KEY}" =~ ${key_pattern} ]]; then
  usage_error "--key must be the key's full fingerprint, got '${KEY}'"
fi

COMMIT="$(echo "${COMMIT}" | tr 'A-F' 'a-f')"
commit_pattern='^[0-9a-f]{40}$'
if ! [[ "${COMMIT}" =~ ${commit_pattern} ]]; then
  usage_error "--commit must be the full sha of the release PR's merge commit, got '${COMMIT}'"
fi

for tool in gh gpg gpgv node; do
  command -v "${tool}" > /dev/null || fail "${tool} is not installed"
done
[ -f "${SLH_KEY}" ] || usage_error "Pass the encrypted SLH-DSA key with --slh-key"
if [ -n "${IMAGE_KEY}" ] && [ "${IMAGE_PIV}" = true ]; then
  usage_error "Pass either --image-key or --image-piv, not both"
elif [ "${IMAGE_PIV}" = true ]; then
  IMAGE_MODE=--image-piv
elif [ -n "${IMAGE_KEY}" ]; then
  [ -f "${IMAGE_KEY}" ] || usage_error "--image-key must name the encrypted image key file, got '${IMAGE_KEY}'"
  IMAGE_MODE="--image-key=${IMAGE_KEY}"
else
  usage_error "Pass the image key with --image-key, or sign images on a YubiKey with --image-piv"
fi
node --input-type=module -e 'const [major, minor] = process.versions.node.split(".").map(Number); if (major < 24 || (major === 24 && minor < 8)) throw Error("Signing requires Node >=24.8.0")'
SIGNER="$(node "${SCRIPT_DIR}/verify_dashmate_assets.mjs" signer "${KEY}")"
GPGV="$(command -v gpgv)"

# GNU sha256sum, or shasum where it is missing. The sha256sum macOS ships is another tool,
# which passes checks GNU's refuses.
if [[ "$(sha256sum --version 2>/dev/null)" == *'GNU coreutils'* ]]; then
  sha256=(sha256sum)
elif command -v shasum > /dev/null 2>&1; then
  sha256=(shasum -a 256)
else
  fail "neither GNU sha256sum nor shasum is installed"
fi

# pinentry asks for the passphrase in this terminal when there is one.
if [ -t 0 ]; then
  GPG_TTY="$(tty)"
  export GPG_TTY
fi

hash_of() {
  "${sha256[@]}" "$1" | cut -d' ' -f1
}

# One line per asset: name, state, uploader, digest, id.
release_assets() {
  gh api --paginate "repos/${REPO}/releases/${RELEASE_ID}/assets?per_page=100" \
    --jq '.[] | [.name, .state, .uploader.login, (.digest // ""), .id, .size] | @tsv'
}

# The fields of SHA256SUMS in a release_assets listing: state, uploader, digest, id.
sums_asset() {
  echo "$1" | awk -F'\t' '$1 == "SHA256SUMS" {print $2 "\t" $3 "\t" $4 "\t" $5}'
}

# The dashmate package jobs of one attempt of a release.yml run (run id, attempt): name, id,
# status and conclusion. The other jobs of the run, the SDK builds, do not touch the packages.
dashmate_jobs() {
  gh api --paginate "repos/${REPO}/actions/runs/$1/attempts/$2/jobs?per_page=100" --jq '.jobs[]
    | select((.name | startswith("Build Dashmate packages")) or (.name | startswith("Release Dashmate packages"))
        or .name == "Release Dashmate checksums")
    | [.name, .id, .status, (.conclusion // "none")] | @tsv' < /dev/null
}

# The dashmate side of the release must be done, though the rest of the run may still go: in the
# newest attempt of the newest release.yml run of the tag the Release Dashmate checksums job
# succeeded, and no dashmate job of that attempt, or of the newest attempt of any other unfinished
# run of the tag, is still to finish. A re-run makes a new attempt, so a success of an earlier
# attempt never counts. Prints the newest run's id, the commit it built, its attempt and the id
# of that attempt's Release Dashmate checksums job. Reports a refusal through the function named
# by $1, `fail` by default.
dashmate_done() {
  local on_fail="${1:-fail}" runs again newest newest_id id status attempt state jobs last pending="" checksums=""
  runs="$(gh api --paginate "repos/${REPO}/actions/workflows/release.yml/runs?event=release&branch=${TAG}&per_page=100" \
    --jq '.workflow_runs[] | [.id, .status, .head_sha, .run_attempt] | @tsv')" || "${on_fail}" "could not list the release.yml runs of ${TAG}"
  [ -n "${runs}" ] || "${on_fail}" "found no release.yml run for ${TAG}"
  newest="$(echo "${runs}" | head -n 1)"
  newest_id="$(echo "${newest}" | cut -f1)"
  while IFS=$'\t' read -r id status _ attempt; do
    [ "${id}" = "${newest_id}" ] || [ "${status}" != completed ] || continue
    # A requested re-run shows as a queued run before its attempt number moves on, so an
    # unfinished run counts only while it is running the attempt it names. Waiting is running too:
    # an SDK job can wait on its environment.
    if [ "${status}" != completed ]; then
      state="$(gh api "repos/${REPO}/actions/runs/${id}/attempts/${attempt}" --jq '.status' < /dev/null)" \
        || "${on_fail}" "could not read attempt ${attempt} of release.yml run ${id}"
      case "${status}:${state}" in
        in_progress:in_progress | in_progress:waiting | waiting:in_progress | waiting:waiting) ;;
        in_progress:completed | waiting:completed)
          # Finished between the two reads, as when the SDK builds end, if the run says so too.
          if [ "$(gh api "repos/${REPO}/actions/runs/${id}" --jq '[.status, .run_attempt] | @tsv' < /dev/null)" \
            != "$(printf 'completed\t%s' "${attempt}")" ]; then
            pending="${pending} run ${id} (${status}; attempt ${attempt}: ${state})"
            continue
          fi
          [ "${id}" = "${newest_id}" ] || continue
          ;;
        *)
          pending="${pending} run ${id} (${status}; attempt ${attempt}: ${state})"
          continue
          ;;
      esac
    fi
    jobs="$(dashmate_jobs "${id}" "${attempt}")" || "${on_fail}" "could not list the jobs of release.yml run ${id} attempt ${attempt}"
    pending="${pending}$(echo "${jobs}" | awk -F'\t' -v run="${id}" -v attempt="${attempt}" \
      'NF && $3 != "completed" {printf " %s (run %s attempt %s, %s)", $1, run, attempt, $3}')"
    # The checksums job is the last dashmate stage: once it has finished, no dashmate job of the
    # attempt runs any more. An active run creates it only after the jobs it needs.
    last="$(echo "${jobs}" | awk -F'\t' '$1 == "Release Dashmate checksums"')"
    if [ "${id}" = "${newest_id}" ]; then
      checksums="${last}"
    elif [ -z "${last}" ]; then
      pending="${pending} Release Dashmate checksums (run ${id} attempt ${attempt}, not created yet)"
    fi
  done < <(echo "${runs}")
  [ -z "${pending}" ] || "${on_fail}" "dashmate jobs of ${TAG} are not finished:${pending}; sign once they are, and re-run none of them"
  attempt="$(echo "${newest}" | cut -f4)"
  case "${checksums}" in
    '') "${on_fail}" "the Release Dashmate checksums job of run ${newest_id} attempt ${attempt} did not succeed (not found)" ;;
    *$'\n'*) "${on_fail}" "run ${newest_id} attempt ${attempt} has more than one Release Dashmate checksums job" ;;
  esac
  [ "$(echo "${checksums}" | cut -f4)" = success ] \
    || "${on_fail}" "the Release Dashmate checksums job of run ${newest_id} attempt ${attempt} did not succeed ($(echo "${checksums}" | cut -f4))"
  # Listed again: a run or re-run that started while the jobs were read is not in the answer above.
  # The same runs, commits and attempts, and a run that was running may only have gone on running
  # or finished, as when the SDK builds end.
  again="$(gh api --paginate "repos/${REPO}/actions/workflows/release.yml/runs?event=release&branch=${TAG}&per_page=100" \
    --jq '.workflow_runs[] | [.id, .status, .head_sha, .run_attempt] | @tsv')" || "${on_fail}" "could not list the release.yml runs of ${TAG} again"
  if [ "$(echo "${again}" | cut -f1,3,4)" != "$(echo "${runs}" | cut -f1,3,4)" ] \
    || paste <(echo "${runs}" | cut -f2) <(echo "${again}" | cut -f2) | awk -F'\t' '$1 != $2 \
      && !(($1 == "in_progress" || $1 == "waiting") && ($2 == "in_progress" || $2 == "waiting" || $2 == "completed")) \
      {changed = 1} END {exit !changed}'; then
    "${on_fail}" "the release.yml runs of ${TAG} changed while they were checked; run this again"
  fi
  printf '%s\t%s\t%s\t%s\n' "${newest_id}" "$(echo "${newest}" | cut -f3)" "${attempt}" "$(echo "${checksums}" | cut -f2)"
}

# The tag must name the commit the release was approved at. Reports a refusal through the
# function named by $1, `fail` by default.
check_tag() {
  local on_fail="${1:-fail}" tagged
  tagged="$(gh api "repos/${REPO}/commits/refs/tags/${TAG}" --jq '.sha')" || "${on_fail}" "could not resolve ${TAG} to a commit"
  [ "${tagged}" = "${COMMIT}" ] || "${on_fail}" "${TAG} names ${tagged}, not ${COMMIT}"
}

# The newest run (id, commit) must have built that commit. Reports a refusal through the function
# named by $2, `fail` by default.
check_run_commit() {
  [ "$(echo "$1" | cut -f2)" = "${COMMIT}" ] \
    || "${2:-fail}" "release.yml run $(echo "$1" | cut -f1) built $(echo "$1" | cut -f2), not ${COMMIT}"
}

# The newest run (id, commit) and the tag must both name the commit the release was approved at.
check_commit() {
  check_run_commit "$1" "${2:-fail}"
  check_tag "${2:-fail}"
}

# The tag still names --commit, and the dashmate side is still done in the run, attempt and
# checksums job checked first. The runs are read last, so that a re-run requested during the other
# reads is seen. Reports a refusal through the function named by $1 and a changed run with the
# message $2.
check_same_run() {
  local latest
  check_tag "$1"
  latest="$(dashmate_done "$1")" || exit 1
  check_run_commit "${latest}" "$1"
  [ "${latest}" = "${RUN}" ] || "$1" "$2"
}

# A job's log as GitHub stores it. The runner colours the commands it echoes there, and newer gh
# versions refuse a response with terminal escape sequences unless told to allow them; older
# versions do not know that option.
job_log() {
  local help
  # Read whole: a reader that stopped at the first match would cut gh off, and pipefail would
  # then report the check as failed.
  help="$(gh api --help 2> /dev/null || true)"
  case "${help}" in
    *--allow-escape-sequences*) gh api --allow-escape-sequences "repos/${REPO}/actions/jobs/$1/logs" ;;
    *) gh api "repos/${REPO}/actions/jobs/$1/logs" ;;
  esac
}

# The digests GitHub reports for the release's dashmate assets must be exactly SHA256SUMS, byte
# for byte. Prints the difference and returns 1 when they are not.
check_published_packages() {
  local published="${WORK_DIR}/published"
  echo "$1" | awk -F'\t' '$1 ~ /^dashmate/ {
      print ($2 == "uploaded" && $4 ~ /^sha256:/ ? substr($4, 8) : "missing") "  " $1
    }' | LC_ALL=C sort -k2,2 > "${published}"
  if ! cmp -s "${published}" "$2"; then
    diff "${published}" "$2" >&2 || true
    return 1
  fi
}

RELEASE_ID="$(gh api "repos/${REPO}/releases/tags/${TAG}" --jq '.id')" || fail "no release ${TAG} in ${REPO}"
ASSETS="$(release_assets)" || fail "could not list the assets of ${TAG}"


SUMS="$(sums_asset "${ASSETS}")"
[ -n "${SUMS}" ] || fail "${TAG} has no SHA256SUMS; wait for the Release Dashmate checksums job of its release.yml run"
SUMS_STATE="$(echo "${SUMS}" | cut -f1)"
SUMS_UPLOADER="$(echo "${SUMS}" | cut -f2)"
SUMS_DIGEST="$(echo "${SUMS}" | cut -f3)"
SUMS_ID="$(echo "${SUMS}" | cut -f4)"
[ "${SUMS_STATE}" = uploaded ] || fail "SHA256SUMS on ${TAG} is not fully uploaded (state ${SUMS_STATE})"
[ "${SUMS_UPLOADER}" = 'github-actions[bot]' ] || fail "SHA256SUMS on ${TAG} was uploaded by ${SUMS_UPLOADER}, not by the release workflow"

RUN="$(dashmate_done)" || exit 1
RUN_ID="$(echo "${RUN}" | cut -f1)"
JOB_ID="$(echo "${RUN}" | cut -f4)"
check_commit "${RUN}"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/dashmate-sign.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT
DIR="${WORK_DIR}/release"
mkdir "${DIR}"

# The checksums job writes into its own log the id and sha256 of the SHA256SUMS it attached, and
# nothing else writes to that log. Only that asset is signed.
LOG="$(job_log "${JOB_ID}")" \
  || fail "could not read the log of the Release Dashmate checksums job (job ${JOB_ID} of run ${RUN_ID}). GitHub keeps job logs only as long as the repository's retention setting says, and re-runs a job only within 30 days of its run; past either, this release cannot be signed with this script"
RECORD="$(echo "${LOG}" | sed -nE 's/^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z SHA256SUMS attached: asset ([0-9]+) sha256 ([0-9a-f]{64})$/\1 \2/p')"
if [ -z "${RECORD}" ] || [ "$(echo "${RECORD}" | wc -l | tr -d ' ')" != 1 ]; then
  fail "the log of the Release Dashmate checksums job (job ${JOB_ID} of run ${RUN_ID}) does not record exactly one SHA256SUMS"
fi
RECORD_ID="${RECORD%% *}"
RECORD_SUM="${RECORD#* }"
if [ "${SUMS_ID}" != "${RECORD_ID}" ] || [ "${SUMS_DIGEST}" != "sha256:${RECORD_SUM}" ]; then
  fail "SHA256SUMS on ${TAG} (asset ${SUMS_ID}, ${SUMS_DIGEST:-no digest}) is not the file the Release Dashmate checksums job ${JOB_ID} of run ${RUN_ID} attached (asset ${RECORD_ID}, sha256:${RECORD_SUM})"
fi

echo "Downloading the SHA256SUMS of ${TAG} into ${DIR}"
gh release download "${TAG}" --repo "${REPO}" --pattern SHA256SUMS --dir "${DIR}" \
  || fail "could not download the SHA256SUMS of ${TAG}"

SIGNED_DIGEST="sha256:$(hash_of "${DIR}/SHA256SUMS")"
[ "${SIGNED_DIGEST}" = "${SUMS_DIGEST}" ] || fail "the downloaded SHA256SUMS is not the file the release lists (${SIGNED_DIGEST}, release ${SUMS_DIGEST:-none})"

# The file must be exactly what the release workflow writes for the dashmate assets the release
# serves, by the digests GitHub reports: one sha256 line per package, sorted by name. Only then
# are those packages downloaded, each by its name.
check_published_packages "${ASSETS}" "${DIR}/SHA256SUMS" \
  || fail "the dashmate packages ${TAG} serves are not the ones its SHA256SUMS lists (< served, > listed)"
node "${SCRIPT_DIR}/verify_dashmate_assets.mjs" attached "${DIR}" "${GPGV}" >/dev/null
patterns=()
while IFS= read -r name; do
  patterns+=(--pattern "${name}")
done < <(cut -d' ' -f3 "${DIR}/SHA256SUMS")
# Also keeps the expansion below from an empty array, which bash 3.2 rejects under set -u.
[ "${#patterns[@]}" -gt 0 ] || fail "SHA256SUMS of ${TAG} lists no packages"
echo "Downloading the $(( ${#patterns[@]} / 2 )) dashmate packages of ${TAG} into ${DIR}"
gh release download "${TAG}" --repo "${REPO}" "${patterns[@]}" --dir "${DIR}" \
  || fail "could not download the packages of ${TAG}"

# Every line, strictly, against the bytes downloaded: a missing package or other bytes fail.
( cd "${DIR}" && "${sha256[@]}" --check --strict SHA256SUMS ) || fail "the packages of ${TAG} do not match its SHA256SUMS"

# Derive the installation permission from the approved local commit before either signing prompt.
node "${SCRIPT_DIR}/release_metadata.mjs" "$COMMIT" "${TAG#v}" "${DIR}/dashmate-release.json" \
  || fail "cannot verify release metadata against $COMMIT. Run git fetch and check the release files"

# Checked again before signing, since the downloads can take a while.
check_same_run fail "the release.yml run or its Release Dashmate checksums job changed while SHA256SUMS was being signed; run this again"

# The checksums job reports hashes only after matching native-runner KAT records.
for arch in amd64 arm64; do
  digest="$(awk -v arch="_${arch}.deb" 'substr($2, length($2)-length(arch)+1) == arch {print $1}' "${DIR}/SHA256SUMS")"
  [[ "${digest}" =~ ^[0-9a-f]{64}$ ]] || fail "Expected one ${arch} package"
  echo "${LOG}" | awk -v hash="${digest}" -v arch="${arch}" '$1 ~ /^[0-9]+-/ && NF == 8 && $2=="dashmate" && $3=="slh-dsa" && $4=="known-answer:" && $5==hash && $6==arch && $7 ~ /^v[0-9]+\.[0-9]+\.[0-9]+$/ && $8=="pass" {ok++} END {exit !(ok==1)}' \
    || fail "Missing bound SLH-DSA known-answer record for ${arch} ${digest}"
done

# Validate attached approvals before reading either private key. Reuse a valid
# partial approval on retry, since both signature schemes can produce new bytes.
verify_remote() {
  local dest="$1" assets file id state size
  mkdir "${dest}"
  cp "${DIR}/SHA256SUMS" "${dest}/SHA256SUMS"
  assets="$(release_assets)"
  while IFS=$'\t' read -r file id state size; do
    [ -n "${file}" ] || continue
    [[ "${file}" =~ ^SHA256SUMS\.([a-z0-9-]+\.(asc|slhdsa)|asc)$ ]] || fail "Unexpected signature asset"
    [[ "${state}" == uploaded && "${size}" =~ ^[1-9][0-9]{0,4}$ && "${size}" -le 16384 ]] || fail "Invalid signature asset state or size: ${file}"
    gh api -H 'Accept: application/octet-stream' "repos/${REPO}/releases/assets/${id}" > "${dest}/${file}"
  done < <(echo "${assets}" | awk -F'\t' '$1 == "SHA256SUMS.asc" && $2 == "starter" && $6 == "0" {next} $1 ~ /^SHA256SUMS\./ {print $1 "\t" $5 "\t" $2 "\t" $6}')
  node "${SCRIPT_DIR}/verify_dashmate_assets.mjs" attached "${dest}" "${GPGV}" >/dev/null
}
SIGNED="${WORK_DIR}/signed"
verify_remote "${SIGNED}"
bash "${SCRIPT_DIR}/sign_image_assets.sh" sign "${DIR}" "${TAG}" "${REPO}" "${SIGNER}" "${IMAGE_MODE}"
stem="SHA256SUMS.${SIGNER}"
if [ ! -e "${SIGNED}/${stem}.asc" ]; then
  gpg --armor --detach-sign --digest-algo SHA512 --local-user "${KEY}" --output "${SIGNED}/${stem}.asc" "${SIGNED}/SHA256SUMS"
fi
if [ ! -e "${SIGNED}/${stem}.slhdsa" ]; then
  if [ -t 0 ]; then
    IFS= read -rs -p 'SLH-DSA key passphrase: ' passphrase
  else
    IFS= read -r passphrase
  fi
  echo >&2
  printf %s "${passphrase}" | node "${SCRIPT_DIR}/sign_dashmate_slhdsa.mjs" "${SIGNED}/SHA256SUMS" "${SIGNER}" "${SLH_KEY}" "${SIGNED}/${stem}.slhdsa"
  unset passphrase
fi
node "${SCRIPT_DIR}/verify_dashmate_assets.mjs" attached "${SIGNED}" "${GPGV}"
[ "${UPLOAD}" = true ] || exit 0
check_same_run fail "the approved build changed before upload"
ASSETS="$(release_assets)"
[ "$(sums_asset "${ASSETS}")" = "${SUMS}" ] || fail "Manifest asset changed"
check_published_packages "${ASSETS}" "${DIR}/SHA256SUMS" || fail "Package set changed"
verify_remote "${WORK_DIR}/before-upload"
bash "${SCRIPT_DIR}/sign_image_assets.sh" upload "${DIR}" "${TAG}" "${REPO}" "${SIGNER}"
for ext in asc slhdsa; do
  file="${stem}.${ext}"
  if [ -e "${WORK_DIR}/before-upload/${file}" ]; then
    cmp "${WORK_DIR}/before-upload/${file}" "${SIGNED}/${file}" || fail "Conflicting existing approval"
  else
    gh release upload "${TAG}" "${SIGNED}/${file}" --repo "${REPO}"
  fi
done
verify_remote "${WORK_DIR}/read-back"
for ext in asc slhdsa; do
  cmp "${SIGNED}/${stem}.${ext}" "${WORK_DIR}/read-back/${stem}.${ext}"
done
ASSETS="$(release_assets)"
[ "$(sums_asset "${ASSETS}")" = "${SUMS}" ] || fail "Manifest changed during upload"
check_published_packages "${ASSETS}" "${DIR}/SHA256SUMS" || fail "Package set changed during upload"
check_same_run fail "the approved build changed during upload"
gh workflow run release-finalize.yml --ref "${TAG}" --repo "${REPO}" \
  -f release_id="${RELEASE_ID}" -f tag="${TAG}" -f commit="${COMMIT}" \
  -f asset_id="${SUMS_ID}" -f sha256="${RECORD_SUM}" -f build_run="${RUN_ID}"
