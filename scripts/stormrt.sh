#!/usr/bin/env bash
# Print the directory of stormrt, the C library in Rust that what we ship is linked with (ADR-0017):
# the tag and commit in scripts/stormrt.version, built once into the target directory. Its source is
# beside it, in DIRECTORY.src.
set -euo pipefail
cd "$(dirname "$0")/.."
read -r tag commit <scripts/stormrt.version
mkdir -p "${CARGO_TARGET_DIR:-target}"
directory=$(realpath "${CARGO_TARGET_DIR:-target}")/stormrt-$tag
if [[ ! -f $directory/config.toml || $(<"$directory/COMMIT") != "$commit" ]]; then
  rm -rf "$directory" "$directory.src"
  git clone --quiet --depth 1 --branch "$tag" https://github.com/glennswest/stormrt "$directory.src" >&2
  found=$(git -C "$directory.src" rev-parse HEAD)
  [[ $found == "$commit" ]] || { echo "stormrt $tag is $found and not $commit" >&2; exit 1; }
  # Its own compilers, and nothing of this build's.
  (
    unset RUSTUP_TOOLCHAIN RUSTFLAGS CARGO
    CARGO_TARGET_DIR=$directory.src/target "$directory.src/deploy/build.sh" "$directory" >&2
  )
fi
echo "$directory"
