#!/usr/bin/env bash
# 端到端冒烟：真后端 + 真前端 + 真浏览器点一遍最小业务流程。
#
# 前置：
#   - DATABASE_URL 指向一个空库（脚本会跑迁移建表）；CI 里是临时 postgres 容器
#   - 安装 pnpm，或已在 web/dist 构建前端并设置 SKIP_WEB_BUILD=1
#   - 浏览器由 CHROME 指定，默认 google-chrome
#
# 用法（本地）：
#   DATABASE_URL=postgres://mtable:mtable@127.0.0.1:55432/mtable_ci_test bash scripts/ci-e2e.sh
#
# MT_E2E_EXTENDED=1 另跑全部扩展用例。提供第二个空库 MT_E2E_EXTENDED_DATABASE_URL 时并行，
# 否则保留本地单库串行模式。并行时需要 E2E_PORT（默认 8199）及其后一个端口。
# MT_E2E_DAILY_PDF=1 要求服务器的运行用户能启用浏览器沙箱并成功生成日报 PDF。
# 串行日志在 /tmp/mtable-e2e-server.log；并行失败时保留启动时打印的分组目录。
#
# 流程里包含 T3 入站 Webhook 段（真后端收件：无 Origin / 无 Cookie 的签名或 Bearer 投递 → 去重入队 → worker 写表），
# 单独跑这一段：MT_E2E_T3_ONLY=1 node web/scripts/e2e.mjs http://127.0.0.1:8199（服务要先起好）。
# F3 邮箱 / 网址 / 电话段同理：MT_E2E_F3_ONLY=1（设成环境变量后本脚本也只跑这一段）。
# Q1 未来 / 过去 N 天段同理：MT_E2E_Q1_ONLY=1。
# X2 公开表单品牌图 / 跳转段同理：MT_E2E_X2_ONLY=1。
# X1 日历导出 .ics 段同理：MT_E2E_X1_ONLY=1。
# V2 甘特依赖段同理：MT_E2E_V2_ONLY=1。
# V3 视图复制段同理：MT_E2E_V3_ONLY=1。
# V4 视图锁定段同理：MT_E2E_V4_ONLY=1。
# A3 视图可见角色段同理：MT_E2E_A3_ONLY=1。
# 第 7–11 批扩展流程：MT_E2E_EXTENSIONS_ONLY=1。
# V1 Gallery 画册段同理：MT_E2E_V1_ONLY=1。
# P4 中位数 / 标准差 / 极差段同理：MT_E2E_P4_ONLY=1。
# C1 撤销段同理：MT_E2E_C1_ONLY=1。
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$(pwd)
: "${DATABASE_URL:?要设 DATABASE_URL}"
PORT="${E2E_PORT:-8199}"
# 编译期 sqlx 校验走仓库里的 .sqlx/ 缓存（CI/镜像里没有库可连）
export SQLX_OFFLINE="${SQLX_OFFLINE:-true}"
SERVER_BIN="${MT_E2E_SERVER_BIN:-$ROOT/target/debug/mt-server}"

echo "=== 1/4 构建前端"
if [ "${SKIP_WEB_BUILD:-0}" != "1" ]; then
  if ! command -v pnpm >/dev/null 2>&1; then
    echo '需要 pnpm 10.31.0。请先安装，或在已有 web/dist 时设置 SKIP_WEB_BUILD=1。' >&2
    exit 1
  fi
  ( cd web && pnpm install --frozen-lockfile && pnpm build )
fi
test -f web/dist/index.html || { echo "web/dist/index.html 不存在"; exit 1; }

echo "=== 2/4 构建后端"
# 同一源码只调整浏览器用例时，可复用已经验证过的本地二进制。
if [ "${SKIP_SERVER_BUILD:-0}" != "1" ]; then
  cargo build -p mt-server
fi
test -x "$SERVER_BIN" || { echo "未找到 $SERVER_BIN"; exit 1; }

# T3 入站端点的签名模式要把密钥加密入库（enc1，与模型密钥共用实例密钥 MT_MODEL_SECRET_KEY：
# Base64 编码的 32 字节）。CI 的环境里没有这个变量，服务端会以 CONFIG_INVALID 拒绝「重新生成并启用」，
# 剧本只能干等到超时。这里给一个只供 e2e 用的固定测试值（服务端 dotenvy 不覆盖已有的环境变量，
# 所以本机 .env 里即使有同名项也以这里为准）；环境里已经导出了就不动它。
E2E_MODEL_KEY="KioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKio="
export MT_MODEL_SECRET_KEY="${MT_MODEL_SECRET_KEY:-$E2E_MODEL_KEY}"
echo "实例密钥 MT_MODEL_SECRET_KEY：已设置（$([ "$MT_MODEL_SECRET_KEY" = "$E2E_MODEL_KEY" ] && echo 脚本默认的 e2e 测试值 || echo 继承自环境)）"

# 两个后台任务各自管理服务、浏览器和退出状态。单库模式只起一次服务。
cleanup() {
  local status=$?
  if [ -n "${BROWSER_PID:-}" ]; then
    kill "$BROWSER_PID" 2>/dev/null || true
    wait "$BROWSER_PID" 2>/dev/null || true
  fi
  kill "$SERVER_PID" 2>/dev/null || true
  # 曾因服务关停卡死挂了 3 小时。保留 20 秒上限，超时必须报错。
  for _ in $(seq 1 20); do
    kill -0 "$SERVER_PID" 2>/dev/null || break
    sleep 1
  done
  if kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "服务收到 SIGTERM 后 20 秒还没退出"
    kill -9 "$SERVER_PID" 2>/dev/null || true
    status=1
  fi
  wait "$SERVER_PID" 2>/dev/null || true
  if [ "$status" -ne 0 ]; then
    echo "--- 服务端日志 $LOG"
    tail -60 "$LOG" || true
  fi
  exit "$status"
}

browser() {
  local result=0
  env "$@" node web/scripts/e2e.mjs "$URL" &
  BROWSER_PID=$!
  wait "$BROWSER_PID" || result=$?
  BROWSER_PID=
  return "$result"
}

run_lane() {
  local mode=$1 suite
  export DATABASE_URL=$2
  URL="http://127.0.0.1:$3"
  LOG=/tmp/mtable-e2e-server.log
  if [ -n "${4:-}" ]; then
    mkdir -p "$4"
    LOG="$4/server.log"
    export MT_STORAGE_DIR="$4/storage" MT_E2E_DOWNLOAD_DIR="$4/downloads" MT_E2E_FAIL_SCREENSHOT="$4/fail.png"
    exec > >(sed -u "s/^/[$mode] /") 2>&1
  fi

  echo "=== 3/4 起服务（$URL）"
  MT_BIND="127.0.0.1:$3" MT_WEB_DIR="$ROOT/web/dist" RUST_LOG="${RUST_LOG:-warn}" \
    "$SERVER_BIN" >"$LOG" 2>&1 &
  SERVER_PID=$!
  trap cleanup EXIT
  trap 'exit 143' TERM INT
  for _ in $(seq 1 60); do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then echo "服务启动就退出了"; exit 1; fi
    if curl -fsS "$URL/readyz" >/dev/null 2>&1; then break; fi
    sleep 1
  done
  curl -fsS "$URL/readyz" >/dev/null || { echo "服务没就绪"; exit 1; }
  kill -0 "$SERVER_PID" || exit 1

  echo "=== 4/4 浏览器跑流程"
  if [ "$mode" != extended ]; then browser; fi
  if [ "$mode" != default ]; then
    # 这三组共享入口。其余分支完成时会直接退出，每个分支都需要单独调用。
    echo "=== EXTENSIONS / A3 / V1"
    browser MT_E2E_EXTENSIONS_ONLY=1 MT_E2E_A3_ONLY=1 MT_E2E_V1_ONLY=1
    for suite in C1 FORMULA FORMAT V3 V4 X1 X2 WINDOW REVIEW; do
      echo "=== $suite"
      browser "MT_E2E_${suite}_ONLY=1"
    done
  fi
  echo "=== $mode 通过（${SECONDS}s）"
}

if [ "${MT_E2E_EXTENDED:-0}" != 1 ]; then
  run_lane default "$DATABASE_URL" "$PORT"
elif [ -z "${MT_E2E_EXTENDED_DATABASE_URL:-}" ]; then
  run_lane all "$DATABASE_URL" "$PORT"
else
  if [ "$DATABASE_URL" = "$MT_E2E_EXTENDED_DATABASE_URL" ]; then
    echo "并行 E2E 需要两个不同的空数据库"; exit 1
  fi
  work=$(mktemp -d /tmp/mtable-e2e.XXXXXXXX)
  echo "=== 并行 E2E，日志与失败截图保存在 $work"
  run_lane default "$DATABASE_URL" "$PORT" "$work/default" &
  main_pid=$!
  run_lane extended "$MT_E2E_EXTENDED_DATABASE_URL" "$((PORT + 1))" "$work/extended" &
  extra_pid=$!
  trap 'kill "$main_pid" "$extra_pid" 2>/dev/null || true; wait; exit 143' INT TERM
  # 两路都要等到清理完成，不能让最后一路的成功覆盖另一路的失败。
  status=0
  wait "$main_pid" || status=1
  wait "$extra_pid" || status=1
  trap - INT TERM
  if [ "$status" -ne 0 ]; then exit "$status"; fi
  rm -rf "$work"
fi
echo "=== 全部通过"
