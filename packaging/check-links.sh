#!/bin/bash
# check-links.sh <file>...
#
# Refuses a binary that would not load wherever the package is installed.
# Omarchy builds a package once, against the newest libraries, and installs
# that build on rings whose libraries are older: a library whose name changes
# between the two (OpenSSL 3 and 4 are libssl.so.3 and libssl.so.4), or a
# glibc version newer than the oldest ring's, loads where it was built and
# nowhere else. The PKGBUILD's package() runs this over every file it ships,
# and bin/check over the binaries it has built. Files that are not ELF pass.
set -euo pipefail

# A library may be linked only if it is named here, which is a decision: its
# name must be the same on every ring. glibc, libcurl (libcurl.so.4, stable
# SONAME whichever OpenSSL it was itself built with), GTK with what it is made
# of, and WebKitGTK with the two libraries that come with it (its package's
# JavaScriptCore and the libsoup it links itself; only an unoptimized build of
# the app names them). Never libssl or libcrypto directly.
allowed='libc.so.6 libm.so.6 libgcc_s.so.1 libcurl.so.4
libglib-2.0.so.0 libgobject-2.0.so.0 libgio-2.0.so.0
libgtk-4.so.1 libpango-1.0.so.0 libpangocairo-1.0.so.0
libcairo.so.2 libcairo-gobject.so.2 libgdk_pixbuf-2.0.so.0 libgraphene-1.0.so.0
libwebkitgtk-6.0.so.4 libjavascriptcoregtk-6.0.so.1 libsoup-3.0.so.0'

# The newest glibc a binary may need. Raising it is a decision, to be checked
# against Omarchy's stable ring. CHECK_LINKS_GLIBC is for test-check-links.sh.
ceiling=${CHECK_LINKS_GLIBC:-2.39}

(($# >= 1)) || { echo 'usage: check-links.sh <file>...' >&2; exit 2; }

failed=0
for file in "$@"; do
  [[ "$(head -c 4 -- "$file" | od -An -c | tr -d ' ')" == '177ELF' ]] || continue
  while IFS= read -r library; do
    case "$library" in ld-linux-*) continue ;; esac
    if ! grep -qwF -- "$library" <<< "$allowed"; then
      echo "$file links $library, which packaging/check-links.sh does not allow" >&2
      failed=1
    fi
  done < <(readelf -d -- "$file" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p')
  needs="$(readelf -V -- "$file" | grep -oE 'Name: GLIBC_[0-9.]+' | sed 's/.*GLIBC_//' | sort -Vu | tail -n 1)"
  if [[ -n "$needs" && "$(printf '%s\n%s\n' "$needs" "$ceiling" | sort -V | tail -n 1)" != "$ceiling" ]]; then
    echo "$file needs glibc $needs, above the $ceiling this package may need" >&2
    failed=1
  fi
done
exit "$failed"
