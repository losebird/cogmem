#!/usr/bin/env bash
# 构建 CogMem 桌面壳（cogmem-desktop）与侧车守护进程（cogmem）。
# 默认 debug；透传参数可加 --release（如 scripts/build-desktop.sh --release）。
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build "$@" -p cogmem-server -p cogmem-desktop
echo "产物: target/[debug|release]/cogmem.exe（侧车）, target/[debug|release]/cogmem-desktop.exe（壳）"