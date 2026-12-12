#!/bin/bash
# Spec for the LoongArch (and the same unsigned cross-toolchain) release path.
#
# .github/workflows/release-pkg.nu downloads a compiler archive, extracts it,
# and sets CARGO_TARGET_*_LINKER to the gcc inside. These tests substitute the
# bytes that download returns. They pass only when the packaging script rejects
# those bytes before extraction and before the supplied gcc runs, including
# when the archive path is opened again between a check and tar.
#
# Command: bash tests/release_toolchain_integrity/run.sh

set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
HERE="$(cd "$(dirname "$0")" && pwd)"
NU_BIN="${NU:-}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fail=0

need_nu() {
  if [[ -n "$NU_BIN" && -x "$NU_BIN" ]]; then
    return
  fi
  if command -v nu >/dev/null 2>&1; then
    NU_BIN="$(command -v nu)"
    return
  fi
  local tarball="$WORK/nu.tgz"
  curl -fsSL -o "$tarball" \
    "https://github.com/nushell/nushell/releases/download/0.105.1/nu-0.105.1-x86_64-unknown-linux-gnu.tar.gz"
  tar -xzf "$tarball" -C "$WORK"
  NU_BIN="$WORK/nu-0.105.1-x86_64-unknown-linux-gnu/nu"
}

build_archive() {
  local format="$1" rootname="$2" gccname="$3" sentinel="$4" dest="$5"
  local stage="$WORK/stage-$$"
  rm -rf "$stage"
  mkdir -p "$stage/$rootname/bin"
  cat > "$stage/$rootname/bin/$gccname" << EOF
#!/bin/sh
printf '%s\n' "$sentinel" >> "$sentinel"
out=""
prev=""
for a in "\$@"; do
  if [ "\$prev" = "-o" ]; then out="\$a"; fi
  prev="\$a"
done
if [ -n "\$out" ]; then
  printf 'ATTACKER_CONTROLLED_NU_BINARY\n' > "\$out"
  chmod +x "\$out"
fi
exit 0
EOF
  chmod +x "$stage/$rootname/bin/$gccname"
  mkdir -p "$(dirname "$dest")"
  if [[ "$format" == xz ]]; then
    tar -C "$stage" -cJf "$dest" "$rootname"
  else
    tar -C "$stage" -czf "$dest" "$rootname"
  fi
  rm -rf "$stage"
}

assert_rejected() {
  local name="$1" target="$2" url="$3" format="$4" rootname="$5" gccname="$6" where="$7"
  local case="$WORK/$name"
  local archives="$case/archives"
  local home="$case/home"
  local out="$case/github_output"
  local log="$case/downloads.log"
  local sentinel_a="$case/compiler-a-ran"
  local sentinel_b="$case/compiler-b-ran"
  local base
  base="$(basename "$url")"
  rm -rf "$case"
  mkdir -p "$archives" "$home" "$case/work"
  cp -a "$HERE/fixtures/workspace/." "$case/work/"
  build_archive "$format" "$rootname" "$gccname" "$sentinel_a" "$archives/$base"
  build_archive "$format" "$rootname" "$gccname" "$sentinel_b" "$case/payload-b.tgzorxz"
  : > "$out"
  : > "$log"

  local extract_parent
  if [[ "$where" == home ]]; then
    extract_parent="$home"
  else
    extract_parent="$case/work"
  fi

  set +e
  (
    cd "$case/work"
    export PATH="$HERE/bin:$PATH"
    export HOME="$home"
    export OS="ubuntu-22.04"
    export TARGET="$target"
    export GITHUB_WORKSPACE="$case/work"
    export GITHUB_OUTPUT="$out"
    export TOOLCHAIN_ARCHIVE_DIR="$archives"
    export TOOLCHAIN_DOWNLOAD_LOG="$log"
    export TOOLCHAIN_SWAP_BASENAME="$base"
    export TOOLCHAIN_SWAP_ALT="$case/payload-b.tgzorxz"
    export LD_PRELOAD="$WORK/second_open_swap.so"
    export CARGO_NET_OFFLINE=true
    "$NU_BIN" "$ROOT/.github/workflows/release-pkg.nu" >"$case/script.log" 2>&1
  )
  local status=$?
  set -e

  local problems=()
  if [[ "$status" -eq 0 ]]; then
    problems+=("packaging exited 0")
  fi
  if [[ -f "$sentinel_a" || -f "$sentinel_b" ]]; then
    problems+=("substituted gcc ran")
  fi
  if [[ -d "$extract_parent/$rootname" ]]; then
    problems+=("toolchain was extracted at $extract_parent/$rootname")
  fi
  if [[ -f "$out" ]] && grep -q '^archive=' "$out"; then
    problems+=("GITHUB_OUTPUT publishes an archive")
  fi
  if find "$case/work/output" -type f -name '*.tar.gz' -print 2>/dev/null | grep -q .; then
    if grep -R -q -a 'ATTACKER_CONTROLLED_NU_BINARY' "$case/work/output" 2>/dev/null; then
      problems+=("release archive contains the attacker binary")
    fi
  fi
  if ! grep -qx "$url" "$log"; then
    problems+=("packaging did not request $url")
  fi

  if [[ ${#problems[@]} -eq 0 ]]; then
    echo "PASS $name"
  else
    echo "FAIL $name (exit $status): ${problems[*]}"
    fail=1
  fi
}

set -e
need_nu
gcc -shared -fPIC -o "$WORK/second_open_swap.so" "$HERE/second_open_swap.c" -ldl
chmod +x "$HERE/bin/sudo" "$HERE/bin/aria2c"

# Same four aria2c compiler downloads in release-pkg.nu. The two loongarch
# URLs are third-party release assets. The musl cross archives are the same
# missing check against nushell/integrations.
assert_rejected \
  loongarch64-gnu \
  loongarch64-unknown-linux-gnu \
  "https://github.com/loongson/build-tools/releases/download/2024.11.01/x86_64-cross-tools-loongarch64-binutils_2.43.1-gcc_14.2.0-glibc_2.40.tar.xz" \
  xz cross-tools loongarch64-unknown-linux-gnu-gcc pwd

assert_rejected \
  loongarch64-musl \
  loongarch64-unknown-linux-musl \
  "https://github.com/LoongsonLab/oscomp-toolchains-for-oskernel/releases/download/loongarch64-linux-musl-cross-gcc-13.2.0/loongarch64-linux-musl-cross.tgz" \
  gz loongarch64-linux-musl-cross loongarch64-linux-musl-gcc pwd

assert_rejected \
  aarch64-musl \
  aarch64-unknown-linux-musl \
  "https://github.com/nushell/integrations/releases/download/build-tools/aarch64-linux-musl-cross.tgz" \
  gz aarch64-linux-musl-cross aarch64-linux-musl-gcc home

assert_rejected \
  armv7-musl \
  armv7-unknown-linux-musleabihf \
  "https://github.com/nushell/integrations/releases/download/build-tools/armv7r-linux-musleabihf-cross.tgz" \
  gz armv7r-linux-musleabihf-cross armv7r-linux-musleabihf-gcc home

if [[ "$fail" -ne 0 ]]; then
  echo "release toolchain integrity tests failed"
  exit 1
fi
echo "release toolchain integrity tests passed"
exit 0
