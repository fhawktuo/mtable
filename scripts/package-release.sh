#!/usr/bin/env bash
# 打包已验证的本机 Linux 发行版，镜像和 tar 包共用 staging/ 的内容。
set -euo pipefail
cd "$(dirname "$0")/.."
case "$(uname -m)" in
  x86_64) arch=amd64 ;;
  aarch64) arch=arm64 ;;
  *) echo '仅支持 Linux x86_64 和 aarch64' >&2; exit 1 ;;
esac
test "$(uname -s)" = Linux
mkdir -p target/staging target/packages
install -m 755 target/release/mt-server target/staging/mtable
install -m 644 LICENSE NOTICE THIRD_PARTY_NOTICES.txt target/staging/
tar -C target/staging -czf "target/packages/mtable-linux-$arch.tar.gz" mtable LICENSE NOTICE THIRD_PARTY_NOTICES.txt
