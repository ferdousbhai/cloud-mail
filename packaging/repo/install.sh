#!/bin/bash
# Install Cloudmail (the cloudmail CLI, its cmail alias, and the cloudmail-gtk
# app) from its signed package repository, and keep it updating with the system:
#
#   sudo bash install.sh
#
# The README gives the command that runs it: one root shell downloads a
# release's copy of this file to a file of its own, checks its SHA-256 against
# the one written there, and runs that same file.
#
# Every step is idempotent, so re-running is safe. It trusts the
# package-signing key from this release (checked against the fingerprint pinned
# below), installs cloudmail and npm from this release's signed repository, adds
# an Omarchy refresh hook, and then points the repository at signed latest
# releases so `omarchy update` brings future versions (pass `--pin-release` to
# stay on this release). Coding-agent skill registration is opt-in
# (`--with-skill`, or run `cloudmail skill install`).
set -euo pipefail

TMPFILES=()
cleanup() {
  local f
  for f in ${TMPFILES[@]+"${TMPFILES[@]}"}; do
    [[ -n $f && ( -e $f || -L $f ) ]] || continue
    rm -f "$f" 2>/dev/null || { (( EUID != 0 )) && sudo rm -f "$f" 2>/dev/null; } || true
  done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

REPO=cloudmail
RELEASE_TAG=v0.13.6
PINNED_RELEASES=https://github.com/ferdousbhai/cloud-mail/releases/download/$RELEASE_TAG
UPDATES_RELEASES=https://github.com/ferdousbhai/cloud-mail/releases/latest/download
RELEASES=${CLOUDMAIL_RELEASES_URL:-$PINNED_RELEASES}
SIGNING_KEY_FINGERPRINT=52130299581DAD685226900CA89CA1A6A1E74251
PACKAGES=(cloudmail npm)

# --- add_signed_repo (shared) ---
# Trust a project's package-signing key (checked against the pinned
# fingerprint), add its signed pacman repository, and keep the repository
# across `omarchy refresh pacman`, which rewrites /etc/pacman.conf from
# Omarchy's defaults and then runs the user's pre-refresh-pacman hooks.
# Works as root (`sudo bash`) or as a desktop user (sudo inside). Other
# installers carry copies, each pinned by its repository's test; a copy
# is only as safe as its last port, so carry a change to every one.
write_signed_repo_conf() {
  local name="$1" release="$2"
  local conf="/etc/pacman.d/$name.conf" sudo='' conf_tmp
  (( EUID == 0 )) || sudo=sudo
  conf_tmp="$($sudo mktemp "$conf.XXXXXX")"
  TMPFILES+=("$conf_tmp")
  printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$name" "$release" | $sudo tee "$conf_tmp" >/dev/null
  $sudo chmod 644 "$conf_tmp"
  $sudo mv -f "$conf_tmp" "$conf"
}

add_signed_repo() {
  local name="$1" release="$2" fingerprint="$3"
  local include="Include = /etc/pacman.d/$name.conf"
  local sudo='' key user home uid='' hook_dir
  local -a as_user=()
  (( EUID == 0 )) || sudo=sudo
  key="$(mktemp)"
  TMPFILES+=("$key")
  if ! curl -fsSL "$release/$name-signing-key.asc" -o "$key"; then
    rm -f "$key"
    echo "Could not download the package-signing key from $release." >&2
    return 1
  fi
  # Exactly one primary key, and it is the pinned one: a subkey with the
  # pinned fingerprint, or a second primary bundled alongside, is refused.
  if ! gpg --batch --with-colons --show-keys "$key" 2>/dev/null | awk -F: -v pin="$fingerprint" '
    $1 == "fpr" && after_pub { primary = $10 }
    { after_pub = 0 }
    $1 == "pub" { pubs++; after_pub = 1 }
    END { exit !(pubs == 1 && primary == pin) }
  '; then
    rm -f "$key"
    echo "The downloaded key does not match the pinned fingerprint $fingerprint; nothing was changed." >&2
    return 1
  fi
  $sudo pacman-key --add "$key"
  $sudo pacman-key --lsign-key "$fingerprint"
  rm -f "$key"
  write_signed_repo_conf "$name" "$release"
  # ARM updates replace [omarchy] and everything below its header up to
  # the next section. Keep our Include before repository sections so it
  # cannot be mistaken for part of [omarchy], even on an existing install.
  # Runs in a subshell so its EXIT trap is self-contained when serialized into
  # the hook and never replaces the installer's own trap.
  restore_repo_include() (
    local repo_include=$1 temporary='' new='' run_sudo=''
    (( EUID == 0 )) || run_sudo=sudo
    trap '[[ -z $temporary ]] || rm -f "$temporary" 2>/dev/null || true; [[ -z $new || ( ! -e $new && ! -L $new ) ]] || $run_sudo rm -f "$new" 2>/dev/null || true' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    temporary=$(mktemp)
    awk -v repo_include="$repo_include" '
      $0 == repo_include { next }
      !added && /^[[:space:]]*\[/ && !/^[[:space:]]*\[options\]/ {
        print repo_include
        added = 1
      }
      { print }
      END { if (!added) print repo_include }
    ' /etc/pacman.conf > "$temporary"
    if ! cmp -s "$temporary" /etc/pacman.conf; then
      # Whole or not at all: a new file beside it, preserving ownership and
      # permissions, renamed over it. A symlink (a managed dotfile) or a
      # bind-mounted pacman.conf is written in place instead.
      if [[ ! -L /etc/pacman.conf ]] && new="$($run_sudo mktemp /etc/pacman.conf.XXXXXX 2>/dev/null)"; then
        if $run_sudo tee "$new" < "$temporary" >/dev/null 2>&1 \
          && $run_sudo chown --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo chmod --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo mv -f "$new" /etc/pacman.conf 2>/dev/null; then
          exit 0
        fi
        $run_sudo rm -f "$new" 2>/dev/null || true
      fi
      $run_sudo tee /etc/pacman.conf < "$temporary" >/dev/null
    fi
  )
  restore_repo_include "$include"
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''   # no such account: no hook
  if [[ -n $home && -d $home/.config/omarchy ]]; then
    # The home is the user's: write there as them, so a symlink in it cannot
    # turn root's write onto a system file.
    if (( EUID == 0 )); then
      uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
      [[ -z $uid || $uid == 0 ]] || as_user=(runuser -u "$user" --)
    fi
    if (( EUID != 0 )) || [[ -n $uid ]]; then
      hook_dir="$home/.config/omarchy/hooks/pre-refresh-pacman.d"
      "${as_user[@]}" mkdir -p "$hook_dir"
      # The user's shell reads the pipe it inherits (root's pipe cannot be
      # reopened by path once runuser drops privileges), and mv replaces the
      # hook file, never writing through a link there.
      {
        printf '%s\n' '#!/bin/bash' 'set -euo pipefail' \
          "# Restore the [$name] repository before Omarchy's ARM source rewrite."
        declare -f restore_repo_include
        printf 'restore_repo_include %q\n' "$include"
      } | "${as_user[@]}" bash -c 'set -euo pipefail; umask 022; t=$(mktemp "$1.XXXXXX"); trap '\''rm -f "$t"'\'' EXIT; cat >"$t" && chmod 755 "$t" && mv -fT "$t" "$1"' _ "$hook_dir/$name"
    fi
  fi
  $sudo pacman -Sy
}
# --- end add_signed_repo ---

with_skill=0
pin_release=0
for arg in "$@"; do
  case $arg in
    --with-skill) with_skill=1 ;;
    --pin-release) pin_release=1 ;;
    *)
      echo "Unknown option '$arg'. Usage: install.sh [--with-skill] [--pin-release]" >&2
      exit 1
      ;;
  esac
done

if ! command -v pacman >/dev/null; then
  echo "pacman not found: this installer is for Omarchy and other Arch Linux systems." >&2
  exit 1
fi
case "$(uname -m)" in
  x86_64) ;;
  aarch64) REPO=cloudmail-aarch64 ;;
  *) echo "Unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

# Older/manual installs may have configured the x86_64 repository on ARM.
# Remove only this installer's exact include, config and refresh hook.
if [[ $REPO == cloudmail-aarch64 ]]; then
  sudo=''
  (( EUID == 0 )) || sudo=sudo
  $sudo sed -i '\|^Include = /etc/pacman.d/cloudmail.conf$|d' /etc/pacman.conf
  $sudo rm -f /etc/pacman.d/cloudmail.conf
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''
  [[ -z $home ]] || $sudo rm -f "$home/.config/omarchy/hooks/pre-refresh-pacman.d/cloudmail"
fi

echo "Adding the [$REPO] repository"
add_signed_repo "$REPO" "$RELEASES" "$SIGNING_KEY_FINGERPRINT"

echo "Installing ${PACKAGES[*]}"
sudo=''
(( EUID == 0 )) || sudo=sudo
if command -v omarchy-pkg-add >/dev/null; then
  # Omarchy refuses direct `pacman -Syu` (system upgrades go through `omarchy update`), so install
  # the way Omarchy installs its own apps; the next `omarchy update` brings everything current.
  omarchy-pkg-add "${PACKAGES[@]}"
  # omarchy-pkg-add only adds what is missing. A Cloudmail that was already installed is brought to
  # this repository's version (nothing is done where it is current).
  $sudo pacman -S --needed --noconfirm "${PACKAGES[@]}"
else
  # Upgrade and install in one transaction: add_signed_repo has just synced every database, and
  # installing from those without upgrading is a partial upgrade.
  $sudo pacman -Syu --needed --noconfirm "${PACKAGES[@]}"
fi

# Initial installation used this release's pinned repository; now point future
# `omarchy update` runs at signed latest releases unless `--pin-release` was asked.
if (( ! pin_release )) && [[ -z ${CLOUDMAIL_RELEASES_URL:-} && $RELEASES == "$PINNED_RELEASES" ]]; then
  write_signed_repo_conf "$REPO" "$UPDATES_RELEASES"
fi

# A build from a checkout (./install.sh) installs into ~/.local, which comes before /usr on PATH and
# in the app launcher, so it would hide this package. Say so; nothing in the home folder is removed.
warn_earlier_install() {
  local user="${SUDO_USER:-${USER:-$(id -un)}}" home path found=()
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''
  [[ -n $home ]] || return 0
  for path in .local/bin/cloudmail .local/bin/cloudmail-gtk .local/bin/cmail .local/lib/cloudmail \
    .local/share/applications/com.ferdousbhai.Cloudmail.desktop .local/share/applications/cloudmail.desktop; do
    [[ -e $home/$path || -L $home/$path ]] && found+=("$home/$path")
  done
  (( ${#found[@]} )) || return 0
  echo
  echo "An earlier Cloudmail in your home folder comes first and hides this package. Remove it with:"
  printf '  rm'; printf ' %q' "${found[@]}"; echo
}
warn_earlier_install

# The agent skill is opt-in (--with-skill), written for and as the desktop user in their home.
# A skill of that name that cloudmail did not write is left alone, and that is a note, not a failure.
install_skill() {
  local user="${SUDO_USER:-${USER:-$(id -un)}}" home uid='' as_user=()
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''
  if (( EUID == 0 )) && [[ -n $home ]]; then
    uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
    [[ -z $uid || $uid == 0 ]] || as_user=(runuser -u "$user" --)
  fi
  if [[ -n $home ]] && "${as_user[@]}" env HOME="$home" /usr/bin/cloudmail skill install >/dev/null 2>&1; then
    skill_note='Coding agents have the cloudmail skill (take it out with: cloudmail skill remove)'
  else
    skill_note='The agent skill was not installed. To see why: cloudmail skill install'
  fi
}
skill_note='Optional coding-agent skill: cloudmail skill install'
if (( with_skill )); then
  install_skill
fi

# Get started right away when someone is at a terminal: `cloudmail init` asks for an invite link
# or your own domains. It runs as you, not root, in your desktop
# session, so sign-ins open in your browser and tokens land in your keyring; it is the package's
# /usr/bin/cloudmail, not an earlier copy on PATH. Run by an agent (no
# terminal) it's skipped: the agent runs `cloudmail init --json` itself. CLOUDMAIL_NO_INIT=1 skips it.
run_init() {
  [[ -z ${CLOUDMAIL_NO_INIT:-} && -t 1 ]] || return 1
  # Answers come from the terminal itself, whatever this script's own input is.
  { : </dev/tty; } 2>/dev/null || return 1
  local user="${SUDO_USER:-${USER:-$(id -un)}}" uid runtime wayland
  if (( EUID != 0 )); then
    /usr/bin/cloudmail init </dev/tty
    return 0
  fi
  [[ $user != root ]] || return 1
  uid="$(id -u "$user")"
  runtime="/run/user/$uid"
  wayland="${WAYLAND_DISPLAY:-}"
  [[ -n $wayland ]] || wayland="$(cd "$runtime" 2>/dev/null && ls -d wayland-[0-9] 2>/dev/null | head -n1)"
  # A login shell, for the PATH where your npm and browser live.
  sudo -u "$user" -i env XDG_RUNTIME_DIR="$runtime" DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" \
    ${wayland:+WAYLAND_DISPLAY="$wayland"} ${DISPLAY:+DISPLAY="$DISPLAY"} /usr/bin/cloudmail init </dev/tty
  return 0
}

echo
if run_init; then
  echo
  echo "$skill_note"
  echo "Run \`cloudmail init\` again any time. Updates arrive with the rest of the system: omarchy update (or pacman -Syu elsewhere)"
else
  cat <<EOT
Done. Get started (asks for an invite link, or your own domains):
  cloudmail init
Or straight to one:
  cloudmail connect <invite link>             # someone invited you
  cloudmail setup you@yourdomain.com          # your own domains, on your Cloudflare account
AI agents: \`cloudmail init --json\` says what's set up and what to run next.
$skill_note
Updates arrive with the rest of the system: omarchy update (or pacman -Syu elsewhere)
EOT
fi
