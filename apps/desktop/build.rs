fn main() {
    // P10 修复：tauri 构建脚本校验 bundle.externalBin 资源存在；干净 checkout
    // （cargo test / CI）没有暂存侧车会直接构建失败。生成 0 字节占位保证工作区
    // 可构建；发布打包前必须 scripts/stage-sidecar.sh 覆盖为真二进制
    // （release.yml 每腿都先 stage）。main.rs 探测会跳过 0 字节候选。
    let target = std::env::var("TARGET").unwrap_or_default();
    let ext = if std::env::var("CARGO_CFG_TARGET_OS").map(|o| o == "windows").unwrap_or(false) {
        ".exe"
    } else {
        ""
    };
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("binaries")
        .join(format!("cogmem-{target}{ext}"));
    if !path.exists() && !target.is_empty() {
        std::fs::create_dir_all(path.parent().unwrap()).ok();
        std::fs::write(&path, []).ok();
        println!(
            "cargo:warning=sidecar placeholder {} created; run scripts/stage-sidecar.sh before tauri build",
            path.display()
        );
    }
    tauri_build::build()
}