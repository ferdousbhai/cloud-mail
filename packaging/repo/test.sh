#!/bin/bash
# Checks for the signed-repository installer. add_signed_repo is shared
# verbatim with the Ghost and iCloud for Omarchy installers, and each
# repository pins its hash: change it in all three together.
set -euo pipefail
cd "$(dirname "$0")"

bash -n install.sh

hash_of() { sed -n '/^# --- add_signed_repo (shared) ---$/,/^# --- end add_signed_repo ---$/p' "$1" | sed '1d;$d' | sha256sum | cut -d' ' -f1; }
[[ "$(hash_of install.sh)" == "$(cat add_signed_repo.sha256)" ]] \
  || { echo "add_signed_repo in install.sh differs from the pinned shared copy" >&2; exit 1; }

# The install commands in the README, the docs and the agent skill run the
# installer only after checking it: a release's install.sh by its version, with
# the SHA-256 it must have. Nothing there pipes a download into a shell. The
# pinned file is this tree's install.sh (bin/release refuses a pin that is not
# what its version published), so a change to install.sh needs the pin moved
# to the version that will carry it.
pinned=0
for page in ../../README.md ../../CONTRIBUTING.md ../../docs/*.md ../../skills/cloudmail/SKILL.md; do
  ! grep -nE '\|[[:space:]]*(sudo[[:space:]]+)?(ba|z)?sh([[:space:]]|$)' "$page" \
    || { echo "$page pipes into a shell: download install.sh, check its SHA-256, then run it" >&2; exit 1; }
  while read -r version; do
    grep -qF "echo \"$(sha256sum install.sh | cut -d' ' -f1)  install.sh\" | sha256sum -c && sudo bash install.sh" "$page" \
      || { echo "$page downloads v$version's install.sh without checking it against this tree's SHA-256" >&2; exit 1; }
    pinned=$((pinned + 1))
  done < <(sed -n 's|^curl -fsSLO https://github.com/ferdousbhai/cloud-mail/releases/download/v\([0-9.]*\)/install.sh$|\1|p' "$page")
done
(( pinned >= 2 )) || { echo "The README and the agent skill each need a checked install command" >&2; exit 1; }

grep -q '^SIGNING_KEY_FINGERPRINT=[0-9A-F]\{40\}$' install.sh \
  || { echo "install.sh has no signing key fingerprint pinned" >&2; exit 1; }

echo "ok - installer syntax, shared add_signed_repo hash, pinned key and checked install commands"
