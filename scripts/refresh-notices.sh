#!/usr/bin/env bash
# Run at the repository root after updating a lockfile. Never commits or pushes.
set -euo pipefail
cd "$(dirname "$0")/.."
pnpm --dir web install --frozen-lockfile --prefer-offline
cargo fetch --locked --target x86_64-unknown-linux-gnu
node scripts/third-party-notices.mjs
node scripts/third-party-notices.mjs --check
git diff --stat -- THIRD_PARTY_NOTICES.txt
