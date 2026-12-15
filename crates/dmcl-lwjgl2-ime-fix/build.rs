//! 构建时取回 lwjgl2-ime-fix 的统一 installer jar。
//!
//! 上游 release 只发布 `lwjgl2-ime-fix-installer-<版本>.jar`：按钉死的 release tag
//! 从 GitHub 下载后原样放进 `OUT_DIR`，由 lib 整体嵌入。离线环境用
//! `DMCL_LWJGL2_IME_FIX_DIR` 指向含该 jar 的目录（例如上游的 `out/`）。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// 补丁 release 的 tag：本 crate 的版本号与它一一对应。
const RELEASE_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const RELEASE_BASE: &str = "https://github.com/aout1145/lwjgl2-ime-fix/releases/download";
/// 本地覆盖目录的环境变量。
const LOCAL_DIR: &str = "DMCL_LWJGL2_IME_FIX_DIR";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed={LOCAL_DIR}");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo 一定设置 OUT_DIR"));
    let local_dir = env::var_os(LOCAL_DIR).map(PathBuf::from);
    let installer_name = format!("lwjgl2-ime-fix-installer-{}.jar", env!("CARGO_PKG_VERSION"));
    let target = out_dir.join(&installer_name);
    let tag_path = out_dir.join("release-tag");

    if let Some(dir) = &local_dir {
        let bytes = read(&dir.join(&installer_name));
        fs::write(&target, bytes)
            .unwrap_or_else(|err| panic!("无法写入 {}：{err}", target.display()));
        return;
    }

    let cached_tag = fs::read_to_string(&tag_path).ok();
    if cached_tag.as_deref() == Some(RELEASE_TAG) && target.is_file() {
        return;
    }

    let url = format!("{RELEASE_BASE}/{RELEASE_TAG}/{installer_name}");
    println!("cargo:warning=下载 {url}");
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("dmcl-lwjgl2-ime-fix/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("无法创建 HTTP 客户端");
    let response = client.get(&url).send().unwrap_or_else(|err| {
        panic!(
            "无法下载 {url}：{err}\n\
             离线或补丁尚未发布时，把 {LOCAL_DIR} 指向含有 {installer_name} 的本地目录"
        )
    });
    let status = response.status();
    assert!(
        status.is_success(),
        "下载 {url} 失败：HTTP {status}\n\
         离线或补丁尚未发布时，把 {LOCAL_DIR} 指向含有 {installer_name} 的本地目录"
    );
    let bytes = response
        .bytes()
        .unwrap_or_else(|err| panic!("无法读取 {url} 的响应：{err}"));
    fs::write(&target, &bytes).unwrap_or_else(|err| panic!("无法写入 {}：{err}", target.display()));
    fs::write(&tag_path, RELEASE_TAG)
        .unwrap_or_else(|err| panic!("无法写入 {}：{err}", tag_path.display()));
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path)
        .unwrap_or_else(|err| panic!("无法读取 {}：{err}（检查 {LOCAL_DIR}）", path.display()))
}
