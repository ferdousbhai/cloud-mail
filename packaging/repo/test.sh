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
# installer only after checking it, as root and on bytes no one else can touch:
# root downloads a release's install.sh by its version into a file of its own,
# checks the SHA-256 it must have, and runs that same file. Nothing there pipes
# a download into a shell, or checks a file in the user's folder that root then
# runs. The pinned file is this tree's install.sh (bin/release refuses a pin
# that is not what its version published), so a change to install.sh needs the
# pin moved to the version that will carry it.
pinned=0
for page in ../../README.md ../../CONTRIBUTING.md ../../docs/*.md ../../skills/cloudmail/SKILL.md; do
  ! grep -nE '\|[[:space:]]*(sudo[[:space:]]+)?(ba|z)?sh([[:space:]]|$)' "$page" \
    || { echo "$page pipes into a shell: download install.sh, check its SHA-256, then run it" >&2; exit 1; }
  ! grep -nE 'curl.*install\.sh' "$page" | grep -vE '^[0-9]+:  curl -fsSLo "\$f" https://github\.com/ferdousbhai/cloud-mail/releases/download/v[0-9.]+/install\.sh &&$' \
    || { echo "$page downloads install.sh some other way than root's own checked file" >&2; exit 1; }
  # Each download is the middle of one root command: its own file before it, the check of this tree's file and
  # that same file run after it.
  before="sudo bash -c 'f=\$(mktemp) && trap \"rm -f \$f\" EXIT &&" check="  echo \"$(sha256sum install.sh | cut -d' ' -f1)  \$f\" | sha256sum -c && bash \"\$f\"" \
    awk '
      wanted { if (index($0, ENVIRON["check"]) != 1 || $0 !~ /\x27$/) bad = 1; wanted = 0 }
      /^  curl -fsSLo "\$f" https:\/\/github\.com\/ferdousbhai\/cloud-mail\/releases\/download\/v[0-9.]+\/install\.sh &&$/ { wanted = 1; if (last != ENVIRON["before"]) bad = 1 }
      { last = $0 }
      END { exit bad || wanted }' "$page" \
    || { echo "$page downloads install.sh without root checking this tree's SHA-256 and running that same file" >&2; exit 1; }
  pinned=$((pinned + $(sed -n 's|^  curl -fsSLo "\$f" https://github.com/ferdousbhai/cloud-mail/releases/download/v\([0-9.]*\)/install.sh &&$|\1|p' "$page" | grep -c . || true)))
done
(( pinned >= 2 )) || { echo "The README and the agent skill each need a checked install command" >&2; exit 1; }

grep -q '^SIGNING_KEY_FINGERPRINT=[0-9A-F]\{40\}$' install.sh \
  || { echo "install.sh has no signing key fingerprint pinned" >&2; exit 1; }
grep -q '^RELEASE_TAG=v[0-9.]\+$' install.sh \
  || { echo "install.sh has no release tag pinned" >&2; exit 1; }

echo "ok - installer syntax, shared add_signed_repo hash, pinned key and checked install commands"
