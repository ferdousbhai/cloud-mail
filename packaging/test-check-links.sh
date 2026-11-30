#!/bin/bash
# check-links.sh refuses, by name, a binary that links a library it does not
# list and one that needs a newer glibc than its ceiling; a binary within both
# passes, and so does a file that is not a binary.
set -euo pipefail
cd "$(dirname "$0")"

work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
echo 'int main(void) { return 0; }' > "$work/main.c"
cc -o "$work/plain" "$work/main.c"
cc -o "$work/zlib" "$work/main.c" -Wl,--no-as-needed -lz

bash check-links.sh "$work/plain" "$work/main.c"

if bash check-links.sh "$work/plain" "$work/zlib" 2> "$work/refusal"; then
  echo 'check-links.sh accepted a binary linking libz' >&2
  exit 1
fi
grep -Fqx "$work/zlib links libz.so.1, which packaging/check-links.sh does not allow" "$work/refusal" \
  || { echo 'check-links.sh did not name the library it refused:' >&2; cat "$work/refusal" >&2; exit 1; }

if CHECK_LINKS_GLIBC=2.1 bash check-links.sh "$work/plain" 2> "$work/refusal"; then
  echo 'check-links.sh accepted a binary above its glibc' >&2
  exit 1
fi
grep -Eqx "$work/plain needs glibc [0-9.]+, above the 2\.1 this package may need" "$work/refusal" \
  || { echo 'check-links.sh did not name the glibc it refused:' >&2; cat "$work/refusal" >&2; exit 1; }

echo "ok - check-links.sh refuses an unlisted library and a glibc above its ceiling"
