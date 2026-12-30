#!/usr/bin/env bash
# 在独立空目录启动发行版。只接受以 _test 结尾的测试数据库。
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
: "${DATABASE_URL:?set DATABASE_URL to a disposable test database}"
[[ "${DATABASE_URL%%\?*}" == */*_test ]] || { echo '必须使用独立测试库' >&2; exit 1; }
tmp=$(mktemp -d)
cleanup() {
  if [[ -n "${cid:-}" ]]; then docker rm -f "$cid" >/dev/null || true; fi
  if [[ -n "${pid:-}" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
cd "$tmp"
unset MT_WEB_DIR MT_REPORT_WEB_DIR
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
export MT_BIND="127.0.0.1:$port"
url="http://$MT_BIND"
export NO_PROXY=127.0.0.1 no_proxy=127.0.0.1
if [[ -n "${1:-}" ]]; then
  cid=$(docker run -d --network host -e DATABASE_URL -e MT_BIND "$1")
else
  cp "$root/target/release/mt-server" ./mtable
  ./mtable --version
  ./mtable >server.log 2>&1 &
  pid=$!
fi
if ! curl -fsS --retry 18 --retry-delay 1 --retry-connrefused --max-time 10 "$url/readyz" -o /dev/null; then
  if [[ -n "${cid:-}" ]]; then docker logs "$cid"; else cat server.log; fi
  exit 1
fi
fetch() { curl -fsS --max-time 15 "$url/$1" | cmp - "$2"; }
dist="$root/web/dist"
fetch '' "$dist/index.html"
fetch 'bases/example' "$dist/index.html"
for file in "$dist"/assets/* "$dist"/report/report.{js,css} "$dist"/licenses/*.txt; do
  fetch "${file#"$dist"/}" "$file"
done
for path in api/v1/unknown-route assets/missing.js; do
  test "$(curl -sS -o /dev/null -w '%{http_code}' "$url/$path")" = 404
done
if [[ -n "${cid:-}" ]]; then docker exec "$cid" mtable healthcheck; else ./mtable healthcheck; fi
echo '单文件服务、静态资源、SPA 路由、API 和健康检查通过'
