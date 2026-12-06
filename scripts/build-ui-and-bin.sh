#!/usr/bin/env bash
# 先构建 packages/ui-kit 静态产物，再编译 cogmem 单二进制（rust-embed 会将其焊进 server）。
set -euo pipefail
cd "$(dirname "$0")/.."

if [ -d packages/ui-kit ]; then
  (cd packages/ui-kit && npm ci && npm run build)
else
  echo "packages/ui-kit 尚未创建，跳过 UI 构建（Phase 4 前允许）"
fi

cargo build --release -p cogmem-server
echo "产物: target/release/cogmem.exe"