//! 构建时取回 lwjgl2-ime-fix 的 manifest、类补丁 jar 与 Windows 辅助 DLL，交给 lib 嵌入。
//!
//! 资源不放进仓库：按钉死的 release tag 从 GitHub 下载 `manifest.json`，再按它列出的
//! 组件取回对应文件，校验 `sha1` / `size` 后写进 `OUT_DIR`。离线环境用
//! `DMCL_LWJGL2_IME_FIX_DIR` 指向含 `manifest.json` 与同名文件的目录（例如
//! lwjgl2-ime-fix 的 `out/`）。

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha1::{Digest, Sha1};

/// 补丁 release 的 tag：本 crate 的版本号与它一一对应。
const RELEASE_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const RELEASE_BASE: &str = "https://github.com/aout1145/lwjgl2-ime-fix/releases/download";
/// 本地覆盖目录的环境变量。
const LOCAL_DIR: &str = "DMCL_LWJGL2_IME_FIX_DIR";

/// 构建脚本只关心「取哪些文件、怎么校验」；完整结构在 `src/manifest.rs`。
#[derive(Deserialize)]
struct Manifest {
    downloads: Downloads,
}

#[derive(Deserialize)]
struct Downloads {
    class_patches: BTreeMap<String, Asset>,
    windows_helpers: BTreeMap<String, Asset>,
}

#[derive(Deserialize)]
struct Asset {
    artifact: String,
    size: u64,
    sha1: String,
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed={LOCAL_DIR}");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo 一定设置 OUT_DIR"));
    let local_dir = env::var_os(LOCAL_DIR).map(PathBuf::from);

    // manifest 跟着 tag 走：缓存里的 tag 不是当前的，就重新取。
    let manifest_path = out_dir.join("manifest.json");
    let tag_path = out_dir.join("release-tag");
    let cached_tag = fs::read_to_string(&tag_path).ok();
    let manifest_bytes = match &local_dir {
        Some(dir) => read(&dir.join("manifest.json")),
        None if cached_tag.as_deref() != Some(RELEASE_TAG) => download("manifest.json"),
        None => fs::read(&manifest_path).unwrap_or_else(|_| download("manifest.json")),
    };
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .unwrap_or_else(|err| panic!("manifest.json 无法解析：{err}"));

    fs::write(&manifest_path, &manifest_bytes)
        .unwrap_or_else(|err| panic!("无法写入 {}：{err}", manifest_path.display()));
    fs::write(&tag_path, RELEASE_TAG)
        .unwrap_or_else(|err| panic!("无法写入 {}：{err}", tag_path.display()));

    let assets = manifest
        .downloads
        .class_patches
        .values()
        .chain(manifest.downloads.windows_helpers.values());
    for asset in assets {
        let target = out_dir.join(&asset.artifact);
        if sha1_of(&target).is_some_and(|sha1| sha1 == asset.sha1) {
            continue;
        }
        let bytes = match &local_dir {
            Some(dir) => read(&dir.join(&asset.artifact)),
            None => download(&asset.artifact),
        };
        let actual = sha1_hex(&bytes);
        assert!(
            actual == asset.sha1 && bytes.len() as u64 == asset.size,
            "{} 与 manifest.json 不一致（sha1 {actual}，{} 字节）：release 的内容变了，\
             需要同步 manifest、release tag 与 lib.rs 的校验值",
            asset.artifact,
            bytes.len()
        );
        fs::write(&target, bytes)
            .unwrap_or_else(|err| panic!("无法写入 {}：{err}", target.display()));
    }
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path)
        .unwrap_or_else(|err| panic!("无法读取 {}：{err}（检查 {LOCAL_DIR}）", path.display()))
}

fn download(name: &str) -> Vec<u8> {
    let url = format!("{RELEASE_BASE}/{RELEASE_TAG}/{name}");
    println!("cargo:warning=下载 {url}");
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("dmcl-lwjgl2-ime-fix/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("无法创建 HTTP 客户端");
    let response = client.get(&url).send().unwrap_or_else(|err| {
        panic!(
            "无法下载 {url}：{err}\n\
             离线或补丁尚未发布时，把 {LOCAL_DIR} 指向含有该文件的本地目录"
        )
    });
    let status = response.status();
    assert!(
        status.is_success(),
        "下载 {url} 失败：HTTP {status}\n\
         离线或补丁尚未发布时，把 {LOCAL_DIR} 指向含有该文件的本地目录"
    );
    response
        .bytes()
        .unwrap_or_else(|err| panic!("无法读取 {url} 的响应：{err}"))
        .to_vec()
}

fn sha1_of(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|bytes| sha1_hex(&bytes))
}

fn sha1_hex(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}
