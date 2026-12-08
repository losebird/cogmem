#!/usr/bin/env bash
# 为 Tauri 打包暂存侧车守护进程（PARITY-PLAN P10）。
# tauri-bundler 按 "cogmem-<target-triple>[.exe]" 在 apps/desktop/binaries/ 下找
# externalBin（见 tauri.conf.json bundle.externalBin）；本脚本把已构建的 cogmem
# 二进制复制成该名字。先 cargo build 侧车，再跑 tauri build。
# 用法：scripts/stage-sidecar.sh [debug|release] [target-triple]
#   target-triple 缺省取 rustc host；CI 交叉构建时显式传 matrix target。
set -euo pipefail
cd "$(dirname "$0")/.."

profile="${1:-release}"
triple="${2:-$(rustc -vV | sed -n 's/^host: //p')}"
[ -n "$triple" ] || { echo "无法解析 target triple"; exit 1; }

# 交叉编译时侧车在 target/<triple>/<profile>/ 下；本机则 target/<profile>/
src="target/$triple/$profile/cogmem"
[ -f "$src" ] || src="target/$triple/$profile/cogmem.exe"
[ -f "$src" ] || src="target/$profile/cogmem"
[ -f "$src" ] || src="target/$profile/cogmem.exe"
if [ ! -f "$src" ]; then
  echo "未找到 cogmem[.exe]（triple=$triple profile=$profile）；先 cargo build -p cogmem-server" >&2
  exit 1
fi

ext=""
case "$triple" in *windows*) ext=".exe" ;; esac
mkdir -p apps/desktop/binaries
cp "$src" "apps/desktop/binaries/cogmem-$triple$ext"
echo "已暂存: apps/desktop/binaries/cogmem-$triple$ext (源: $src)"