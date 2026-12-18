//! 联网冒烟测试（默认 `#[ignore]`）：
//!
//! ```text
//! cargo test -p dmcl --test online -- --ignored --nocapture
//! ```
//!
//! 这里走的是"配置 → 各 crate 选项 → 安装 / 启动"这条完整链路，
//! 也就是 CLI 每个命令实际走的那条路。

use std::path::PathBuf;
use std::sync::Arc;

use dmcl::config::{AccountConfig, Config};
use dmcl_game::{VersionRef, check_integrity, resolve_version};
use dmcl_java::JavaOption;
use dmcl_launch::generate_arguments;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_task::{TaskGraphBuilder, task_fn};

const VERSION: &str = "1.7.10";

fn work_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("dmcl-app-online-test");
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn config_for(root: PathBuf) -> Config {
    let mut config = Config::default();
    config.minecraft_roots.insert("test".to_string(), root);
    config.minecraft_root = "test".to_string();
    config.download.max_connections = 8;
    config.download.chunk_threshold_mib = 1;
    config.accounts.insert(
        "player".to_string(),
        AccountConfig::Offline {
            username: "player".to_string(),
        },
    );
    config.launch.account = Some("player".to_string());
    config
}

#[tokio::test]
#[ignore = "requires network access"]
async fn the_whole_chain_runs_from_a_config_document() {
    let root = work_dir();
    let config = config_for(root.clone());

    // 配置 → 下载源 / 安装选项
    let source = config.download_source();
    let install = config
        .install_options(source, &root)
        .expect("install_options");
    assert_eq!(install.root_path, root);
    assert_eq!(install.game.download.max_connections, 8);

    // 原版元数据落盘（CLI 的 install 第一步）
    dmcl_install::download_vanilla(&install, VERSION, VERSION)
        .await
        .expect("download_vanilla");
    assert!(
        root.join(format!("versions/{VERSION}/{VERSION}.json"))
            .is_file()
    );

    // 配置 → 启动选项；测试用固定的 Java，避免依赖本机安装。
    let java = JavaOption {
        path: std::env::temp_dir().join("dmcl-online-java"),
        major: 17,
        arch: dmcl_mcmeta::os::Arch::X86_64,
    };
    let (chain, game, game_dir, _process) = config
        .launch_options(
            &config.launch,
            VersionRef::new(&root, VERSION),
            Arc::new(java.clone()),
            None,
        )
        .expect("launch_options");
    assert_eq!(chain.account_source.name(), "player");
    let account = chain.account_source.login().await.expect("login");
    let memory = dmcl_launch::resolve_memory(&chain.memory, Some(java.arch));

    // 只装了元数据，完整性检查必须报告缺件，并且给出可用来修复的下载地址
    let version = resolve_version(&VersionRef::new(&root, VERSION))
        .await
        .expect("resolve_version");
    let status = check_integrity(&version, &install.game)
        .await
        .expect("check_integrity");
    assert!(!status.is_complete());
    assert!(status.missing_count() > 0);
    assert!(status.summary().contains("需要修复"));
    assert!(
        status.missing.iter().any(|entry| entry
            .url
            .as_deref()
            .unwrap_or("")
            .starts_with("https://")),
        "缺失项应当带着下载地址，方便交给 dmcl-install 修复"
    );

    // 命令行能生成；所有参数占位符都必须被替换掉。
    let resolved = Arc::new(version);
    let account = Arc::new(account);
    let mut builder = TaskGraphBuilder::new("生成命令行");
    let step = builder.step("生成命令行");
    let sink = builder.add(
        step,
        "生成命令行",
        (),
        task_fn(move |_: (), ctx| {
            let resolved = resolved.clone();
            let account = account.clone();
            let java = java.clone();
            let game_dir = game_dir.clone();
            let game = game.clone();
            async move {
                generate_arguments(&resolved, &account, &java, &game_dir, memory, &game, &ctx).await
            }
        }),
    );
    let args = builder
        .build(sink)
        .unwrap()
        .run(|_| {})
        .await
        .expect("generate_arguments");
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--username" && pair[1] == "player"),
        "{args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg.contains("${")),
        "还有未替换的模板: {args:?}"
    );
}

#[tokio::test]
#[ignore = "requires network access"]
async fn mirror_policy_reaches_the_source_mirrors() {
    use dmcl_mirror::MirrorPolicy;

    let root = work_dir();
    let mut config = config_for(root);

    // 策略 → 候选地址顺序
    config.download.mirror = MirrorPolicy::OfficialOnly;
    assert_eq!(
        config
            .download_source()
            .candidates("https://libraries.minecraft.net/a.jar"),
        vec!["https://libraries.minecraft.net/a.jar".to_string()]
    );

    config.download.mirror = MirrorPolicy::MirrorFirst;
    assert_eq!(
        config
            .download_source()
            .candidates("https://libraries.minecraft.net/a.jar"),
        vec![
            "https://bmclapi2.bangbang93.com/maven/a.jar".to_string(),
            "https://libraries.minecraft.net/a.jar".to_string(),
        ]
    );

    // 配置里的策略也确实能取到版本列表。
    // 注意：bmclapi 在部分网络环境下不可达（其跳转目标被代理拦截），
    // 因此这里用仅官方验证"配置 → 取数"这条链路。
    config.download.mirror = MirrorPolicy::OfficialOnly;
    let manifest = config
        .download_source()
        .fetch_version_manifest()
        .await
        .expect("manifest");
    assert!(manifest.latest_release().is_some());
}
