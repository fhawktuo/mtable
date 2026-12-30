#!/usr/bin/env bash
# Linux 单文件发行版，先执行 pnpm --dir web build。所有路径映射只对本次调用有效。
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd -P)
target=${CARGO_TARGET_DIR:-"$root/target"}
cargo_home=${CARGO_HOME:-"$HOME/.cargo"}
sysroot=$(rustc --print sysroot)

# 用 Cargo 的分隔符传递参数，兼容带空格的路径和已有编译选项。
flags=${RUSTFLAGS:-}
flags=${CARGO_ENCODED_RUSTFLAGS-${flags// /$'\x1f'}}
prefixes=()
remap() {
  local path=$1
  [[ -n "$path" && "$path" != / ]] || return 0
  prefixes+=("$path")
  if [[ -n "$flags" ]]; then flags+=$'\x1f'; fi
  flags+="--remap-path-prefix=$path=$2"
}
# rustc 使用最后一个匹配项，先列出主目录，再列更具体的目录。
remap "$HOME" /build/home
remap "$cargo_home" /build/cargo
remap "$sysroot" /build/rust
remap "$root" /build/mtable
if [[ "$target" = /* ]]; then remap "$target" /build/target; fi

CARGO_ENCODED_RUSTFLAGS="$flags" SQLX_OFFLINE=true \
  cargo build --locked --release --target-dir "$target" -p mt-server --features embed-web
binary="$target/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release/mt-server"
test -x "$binary"
for prefix in "${prefixes[@]}"; do
  if LC_ALL=C grep -aFq -- "$prefix/" "$binary"; then
    echo '产物中仍有本机构建路径，请勿分发。' >&2
    exit 1
  elif [[ $? != 1 ]]; then
    exit 1
  fi
done
echo "已检查构建路径 $binary"
