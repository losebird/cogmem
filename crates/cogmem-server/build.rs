fn main() {
    // rust-embed 不对内嵌目录发 rerun-if-changed；ui/ 产物（vite build 焊入的
    // 控制台 bundle）单独变化时 cargo 不会重编译本 crate，嵌入包静默过期。
    // 目录路径按 cargo 约定递归监听。
    println!("cargo:rerun-if-changed=ui");
}