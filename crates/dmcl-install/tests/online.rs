//! 联网冒烟测试（默认 `#[ignore]`）：
//!
//! ```text
//! cargo test -p dmcl-install --test online -- --ignored --nocapture
//! ```
//!
//! 这里不会跑完整的安装（要下几百 MB 资源），而是覆盖最容易出错的那几段：
//! 版本元数据落盘、规划结果对真实版本 JSON 是否成立、规划出来的文件是否真能下载。

use std::path::PathBuf;
use std::sync::Arc;

use dmcl_game::{
    GameFilesOptions, VersionRef, download_planned, plan_libraries, plan_native_jars,
    resolve_version,
};
use dmcl_install::InstallOptions;
use dmcl_install::optifine::{ForgeMode, LaunchWrapper};
use dmcl_java::{JavaOption, JavaRuntimeOptions, JreAutoInstall, resolve_jre_component};
use dmcl_mcmeta::os::{Arch, Os};
use dmcl_mcmeta::source::{McMetaSource, official_source};
use dmcl_mcmeta::vanilla::current_jre_platform;
use dmcl_task::{ProgressHandle, TaskGraphBuilder, task_fn};

const VERSION: &str = "1.7.10";

fn work_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dmcl-install-test-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn options(root: PathBuf) -> Arc<InstallOptions> {
    options_with_java(root, PathBuf::from("/nonexistent/java"))
}

fn options_with_java(root: PathBuf, java: PathBuf) -> Arc<InstallOptions> {
    let game = GameFilesOptions::new(official_source())
        .with_download(dmcl_download::DownloadOptions::with_max_connections(8));
    let java = Arc::new(JavaOption {
        path: java,
        major: 17,
        arch: Arch::X86_64,
    });
    let jre = JreAutoInstall::new(root.join("runtime"));
    Arc::new(InstallOptions::new(root, game, java, jre))
}

fn runtime_options() -> JavaRuntimeOptions {
    JavaRuntimeOptions {
        source: official_source(),
        download: dmcl_download::DownloadOptions::with_max_connections(8),
    }
}

#[tokio::test]
#[ignore = "requires network access"]
async fn vanilla_metadata_lands_on_disk() {
    let root = work_dir("metadata");
    let options = options(root.clone());

    dmcl_install::download_vanilla(&options, VERSION, VERSION)
        .await
        .expect("download_vanilla");

    // launcher_profiles.json 必须写好
    assert!(root.join("launcher_profiles.json").is_file());

    let path = root.join(format!("versions/{VERSION}/{VERSION}.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["id"], VERSION);
    assert!(json["libraries"].is_array());

    // 落盘的文档必须指向具体地址
    let library_url = json["libraries"][0]["downloads"]["artifact"]["url"]
        .as_str()
        .unwrap_or_default();
    assert!(library_url.starts_with("https://"), "{library_url}");

    // 未建模的字段仍然保留
    for key in ["time", "releaseTime", "type", "minimumLauncherVersion"] {
        assert!(json.get(key).is_some(), "丢了 {key}");
    }
}

#[tokio::test]
#[ignore = "requires network access"]
async fn planning_holds_for_a_real_version_json() {
    let root = work_dir("planning");
    let options = options(root.clone());
    dmcl_install::download_vanilla(&options, VERSION, VERSION)
        .await
        .expect("download_vanilla");

    let json = resolve_version(&VersionRef::new(&options.root_path, VERSION))
        .await
        .unwrap()
        .json;
    let planned = plan_libraries(&options.version(VERSION), &json.libraries);
    assert!(!planned.is_empty());

    for file in &planned {
        let item = file.clone().into_item(&options.game);
        // 规划出来的地址必须是可用的具体链接
        assert!(
            item.urls.iter().all(|url| url.starts_with("https://")),
            "{} -> {:?}",
            file.name,
            item.urls
        );
        assert!(item.save_to.starts_with(root.join("libraries")));
        // 1.7.10 有 linux natives，必须规划到解压清单里
    }
    // 客户端 jar 也在计划里
    let client = dmcl_game::plan_client_jar(
        &options.version(VERSION),
        json.downloads.as_ref(),
        json.jar.as_deref(),
    )
    .unwrap();
    assert!(
        client
            .into_item(&options.game)
            .urls
            .iter()
            .all(|url| url.starts_with("https://"))
    );
}

#[tokio::test]
#[ignore = "requires network access"]
async fn a_few_planned_libraries_really_download() {
    let root = work_dir("download");
    let options = options(root.clone());
    dmcl_install::download_vanilla(&options, VERSION, VERSION)
        .await
        .expect("download_vanilla");

    let json = resolve_version(&VersionRef::new(&options.root_path, VERSION))
        .await
        .unwrap()
        .json;
    // 挑几个小文件，避免测试太重
    let small: Vec<_> = plan_libraries(&options.version(VERSION), &json.libraries)
        .into_iter()
        .take(3)
        .collect();

    let game = options.game.clone();
    let downloads = game.download_context(ProgressHandle::new());
    for _ in 0..2 {
        let mut builder = TaskGraphBuilder::new("下载");
        let step = builder.step("下载");
        let game = game.clone();
        let downloads = downloads.clone();
        let small = small.clone();
        let sink = builder.add(
            step,
            "下载库文件",
            (),
            task_fn(move |_: (), ctx| {
                let game = game.clone();
                let downloads = downloads.clone();
                let small = small.clone();
                async move { download_planned(&game, &downloads, "库文件", small, &ctx).await }
            }),
        );
        builder
            .build(sink)
            .unwrap()
            .run(|_| {})
            .await
            .expect("下载库文件");
    }
    for file in &small {
        assert!(
            file.save_to.is_file(),
            "{} 没有被下载",
            file.save_to.display()
        );
    }
}

#[tokio::test]
#[ignore = "requires network access"]
async fn the_fabric_loader_list_can_be_fetched_newest_first() {
    let source = official_source();
    let list = source.fetch_fabric_loaders("1.20.1").await.expect("fabric");
    let latest = list.first().expect("fabric 列表非空");
    assert!(!latest.loader.version.is_empty());
}

#[tokio::test]
#[ignore = "requires network access"]
async fn optifine_downloads_extracts_launchwrapper_and_rewrites_the_json() {
    let version_name = "optifine-test";
    let root = work_dir("optifine");
    let version_dir = root.join("versions").join(version_name);
    tokio::fs::create_dir_all(&version_dir).await.unwrap();
    tokio::fs::write(
        version_dir.join(format!("{version_name}.json")),
        r#"{
            "id": "optifine-test",
            "mainClass": "net.minecraft.client.main.Main",
            "minecraftArguments": "--username ${auth_player_name}"
        }"#,
    )
    .await
    .unwrap();

    let options = options(root.clone());
    let previous = resolve_version(&VersionRef::new(&root, version_name))
        .await
        .unwrap();
    let mut builder = TaskGraphBuilder::new("安装 OptiFine");
    let step = builder.step("安装");
    let downloads = options.game.download_context(builder.progress());
    let sink = builder.add(
        step,
        "安装 OptiFine",
        (),
        task_fn(move |_: (), ctx| {
            let options = options.clone();
            let downloads = downloads.clone();
            let version_name = version_name.to_string();
            let previous = previous.clone();
            async move {
                let files = dmcl_install::optifine::download_optifine(
                    &options,
                    &downloads,
                    "1.12.2",
                    "HD_U_G5",
                    ForgeMode::None,
                    &ctx,
                )
                .await?;
                let patch = dmcl_install::optifine::install_optifine(&files, &[], &[])?;
                let mut patches = previous
                    .history
                    .as_ref()
                    .map(|history| history.applied.clone())
                    .unwrap_or_default();
                patches.push(patch);
                let built = dmcl_mcpatch::build_version(previous.json.clone(), &patches);
                tokio::fs::write(
                    dmcl_mcmeta::layout::version_json_path(&previous.reference.root, &version_name),
                    serde_json::to_vec(&built.version)?,
                )
                .await?;
                let history_path =
                    dmcl_mcpatch::patch_history_path(&previous.reference.root, &version_name);
                tokio::fs::create_dir_all(history_path.parent().unwrap()).await?;
                tokio::fs::write(history_path, serde_json::to_vec(&built.history)?).await?;
                Ok(())
            }
        }),
    );
    builder
        .build(sink)
        .unwrap()
        .run(|_| {})
        .await
        .expect("安装 OptiFine");

    // 1.12.2 G5 自带 launchwrapper 2.2
    assert!(
        root.join("libraries/optifine/OptiFine/1.12.2_HD_U_G5/OptiFine-1.12.2_HD_U_G5.jar")
            .is_file()
    );
    assert!(
        root.join("libraries/net/minecraft/launchwrapper/of-2.2/launchwrapper-of-2.2.jar")
            .is_file()
    );

    let json: serde_json::Value = serde_json::from_str(
        &tokio::fs::read_to_string(version_dir.join(format!("{version_name}.json")))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(json["mainClass"], "net.minecraft.launchwrapper.Launch");
    assert!(
        json["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|library| library["name"] == "optifine:OptiFine:1.12.2_HD_U_G5")
    );
    assert!(
        json["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|library| library["name"] == "net.minecraft:launchwrapper:of-2.2")
    );
    assert!(
        json["minecraftArguments"]
            .as_str()
            .unwrap()
            .ends_with("--tweakClass optifine.OptiFineTweaker")
    );
}

#[tokio::test]
#[ignore = "requires network access"]
async fn optifine_for_1_16_5_is_a_classpath_library_without_a_tweaker() {
    let root = work_dir("optifine-classpath");
    let options = options(root.clone());
    let mut builder = TaskGraphBuilder::new("安装 OptiFine");
    let step = builder.step("安装");
    let downloads = options.game.download_context(builder.progress());
    let sink = builder.add(
        step,
        "安装 OptiFine",
        (),
        task_fn(move |_: (), ctx| {
            let options = options.clone();
            let downloads = downloads.clone();
            async move {
                let files = dmcl_install::optifine::download_optifine(
                    &options,
                    &downloads,
                    "1.16.5",
                    "HD_U_G8",
                    ForgeMode::ModlauncherClasspath,
                    &ctx,
                )
                .await?;
                dmcl_install::optifine::install_optifine(&files, &[], &[])
            }
        }),
    );
    let patch = builder.build(sink).unwrap().run(|_| {}).await.unwrap();

    assert!(
        root.join("libraries/optifine/OptiFine/1.16.5_HD_U_G8/OptiFine-1.16.5_HD_U_G8.jar")
            .is_file()
    );
    assert!(
        patch
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.16.5_HD_U_G8")
    );
    assert!(patch.tweakers.is_empty());
    assert!(patch.main_class.is_none());
}

#[tokio::test]
#[ignore = "requires network access"]
async fn optifine_reads_the_launchwrapper_version_from_its_installer() {
    for (mc, optifine, expected) in [("1.7.2", "HD_U_E7", "1.7"), ("1.12.2", "HD_U_E3", "1.12")] {
        let root = work_dir(&format!("optifine-launchwrapper-{mc}"));
        let options = options(root.clone());
        let mut builder = TaskGraphBuilder::new("安装 OptiFine");
        let step = builder.step("安装");
        let downloads = options.game.download_context(builder.progress());
        let sink = builder.add(
            step,
            "安装 OptiFine",
            (),
            task_fn({
                let options = options.clone();
                let downloads = downloads.clone();
                let mc = mc.to_string();
                let optifine = optifine.to_string();
                move |_: (), ctx| {
                    let options = options.clone();
                    let downloads = downloads.clone();
                    let mc = mc.clone();
                    let optifine = optifine.clone();
                    async move {
                        dmcl_install::optifine::download_optifine(
                            &options,
                            &downloads,
                            &mc,
                            &optifine,
                            ForgeMode::None,
                            &ctx,
                        )
                        .await
                    }
                }
            }),
        );
        let files = builder.build(sink).unwrap().run(|_| {}).await.unwrap();
        assert_eq!(
            files.launchwrapper.as_ref(),
            Some(&LaunchWrapper::Maven(expected.to_string()))
        );
        assert!(
            root.join(format!(
                "libraries/net/minecraft/launchwrapper/{expected}/launchwrapper-{expected}.jar"
            ))
            .is_file()
        );
    }
}

#[tokio::test]
#[ignore = "requires network access"]
async fn the_jre_runtime_manifest_can_be_resolved_for_this_platform() {
    let options = runtime_options();
    let platform = current_jre_platform().expect("当前平台应有 Mojang 提供的运行时");

    let manifest = dmcl_java::fetch_jre_runtime_manifest(&options, "java-runtime-gamma", platform)
        .await
        .expect("运行时清单");

    assert!(!manifest.files.is_empty());
    let java = if cfg!(target_os = "macos") {
        "jre.bundle/Contents/Home/bin/java"
    } else if cfg!(windows) {
        "bin/java.exe"
    } else {
        "bin/java"
    };
    assert!(manifest.files.contains_key(java), "缺少 {java}");
}

#[tokio::test]
#[ignore = "requires network access"]
async fn jre_components_can_be_resolved_from_the_real_index() {
    let source = official_source();
    let index = source.fetch_jre_manifest().await.expect("JRE 产品索引");
    let platform = current_jre_platform().expect("当前平台应有 Mojang 提供的运行时");

    let component = resolve_jre_component(&index, platform, None, 17).expect("Java 17 组件");
    assert!(component.name.starts_with("java-runtime-"));

    let legacy = resolve_jre_component(&index, platform, None, 8).expect("Java 8 组件");
    assert_eq!(legacy.name, "jre-legacy");

    // 显式组件必须实际提供要求的版本。
    assert!(resolve_jre_component(&index, platform, Some(&component.name), 8).is_err());
    // Mojang 目前没有 Java 99；不退回 jre-legacy。
    assert!(resolve_jre_component(&index, platform, None, 99).is_err());
}

#[tokio::test]
#[ignore = "requires network access"]
async fn inputfix_repacks_the_official_lwjgl_jars() {
    let version_id = "1.8.9";
    let root = work_dir("inputfix");
    let options = options_with_java(root.clone(), PathBuf::from("java"));
    dmcl_install::download_vanilla(&options, version_id, version_id)
        .await
        .expect("download_vanilla");
    let version = Arc::new(
        resolve_version(&VersionRef::new(&root, version_id))
            .await
            .expect("resolve_version"),
    );

    let mut builder = TaskGraphBuilder::new("生成中文输入补丁");
    let step = builder.step("生成");
    let downloads = options.game.download_context(builder.progress());
    let task_version = Arc::clone(&version);
    let sink = builder.add(
        step,
        "生成补丁文件",
        (),
        task_fn(move |_: (), ctx| {
            let options = options.clone();
            let downloads = downloads.clone();
            let version = task_version.clone();
            async move {
                dmcl_install::lwjgl2_ime_fix::install_lwjgl2_ime_fix(
                    &options, &downloads, &version, &ctx,
                )
                .await
            }
        }),
    );
    let patch = builder.build(sink).unwrap().run(|_| {}).await.unwrap();

    assert_eq!(patch.id, "lwjgl2-ime-fix");
    assert_eq!(patch.name, "LWJGL2 IME Fix");
    assert_eq!(patch.version, dmcl_install::lwjgl2_ime_fix::PATCH_VERSION);

    // 产物都没有下载地址，校验值必须与安装器生成的落盘字节一致。
    let mut generated = 0;
    for library in &patch.libraries {
        let downloads = library.downloads.as_ref().unwrap();
        let artifacts = downloads
            .artifact
            .iter()
            .chain(downloads.classifiers.iter().flat_map(|map| map.values()));
        for artifact in artifacts {
            let Some(path) = artifact.path.as_deref() else {
                continue;
            };
            assert!(
                artifact
                    .url
                    .as_deref()
                    .is_none_or(|url| url.trim().is_empty()),
                "{path} 不应有下载地址"
            );
            assert!(
                path.contains(&format!(
                    "-{}-ime-fix",
                    dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
                )),
                "{path}"
            );
            let bytes = std::fs::read(root.join("libraries").join(path)).unwrap();
            assert_eq!(artifact.size, Some(bytes.len() as u64), "{path}");
            assert_eq!(
                artifact.sha1.as_deref(),
                Some(
                    dmcl_download::hash_bytes(dmcl_download::HashAlgorithm::Sha1, &bytes).as_str()
                ),
                "{path}"
            );
            generated += 1;
        }
    }
    assert_eq!(generated, 4);
    let platform = patch
        .libraries
        .iter()
        .find(|library| library.name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:"))
        .and_then(|library| library.downloads.as_ref())
        .and_then(|downloads| downloads.artifact.as_ref())
        .expect("2.9.4 的补丁条目应带 lwjgl-platform 主 jar");
    assert!(
        platform
            .url
            .as_deref()
            .is_none_or(|url| url.trim().is_empty())
    );
    let platform_suffix = format!(
        "-ime-fix/lwjgl-platform-2.9.4-nightly-20150209-{}-ime-fix.jar",
        dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
    );
    assert!(
        platform
            .path
            .as_deref()
            .is_some_and(|path| path.ends_with(&platform_suffix))
    );

    // 应用 patch 后，规划层要能认出这些本地产物。
    let built = dmcl_mcpatch::build_version(version.json.clone(), std::slice::from_ref(&patch));
    let generated_library = plan_libraries(&version.reference, &built.version.libraries)
        .into_iter()
        .find(|file| file.url.is_none())
        .expect("patch 后应规划出中文输入补丁的类 jar");
    assert!(generated_library.url.is_none());
    assert!(
        generated_library
            .save_to
            .to_string_lossy()
            .contains(&format!(
                "-{}-ime-fix",
                dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
            ))
    );
    assert!(generated_library.save_to.is_file());

    for os in [Os::Linux, Os::Windows] {
        let generated_natives = plan_native_jars(
            &version.reference,
            &built.version.libraries,
            os,
            Arch::X86_64,
        );
        let natives = generated_natives
            .iter()
            .find(|file| file.url.is_none())
            .unwrap_or_else(|| panic!("patch 后应规划出中文输入补丁的 {os:?} natives jar"));
        assert!(natives.save_to.to_string_lossy().contains(&format!(
            "-{}-ime-fix",
            dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
        )));
        assert!(natives.save_to.is_file());
        let bytes = std::fs::read(&natives.save_to).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let helpers: &[&str] = match os {
            Os::Linux => &["liblwjgl2_ime_fix.so", "liblwjgl2_ime_fix64.so"],
            Os::Windows => &["lwjgl2_ime_fix.dll", "lwjgl2_ime_fix64.dll"],
            _ => unreachable!(),
        };
        for helper in helpers {
            assert!(
                archive.by_name(helper).is_ok(),
                "{os:?} natives jar 缺少 {helper}"
            );
        }
        if os == Os::Linux {
            for name in ["liblwjgl.so", "liblwjgl64.so"] {
                let mut data = Vec::new();
                std::io::Read::read_to_end(&mut archive.by_name(name).unwrap(), &mut data).unwrap();
                assert!(
                    !data.windows(9).any(|window| window == b"@im=none\0"),
                    "{name} 里仍残留 @im=none"
                );
            }
        }
    }
}
