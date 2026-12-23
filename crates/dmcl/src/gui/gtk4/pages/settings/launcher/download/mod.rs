//! 首选项里的「下载」分类：下载源、内容下载方式、并发、分块、重试、安装器 Java、
//! CurseForge API key 与进程内缓存开关。
//!
//! 改动先写进本页草稿，防抖后整段写回共享配置。下载任务在开始时读取配置，所以修改从下一次
//! 安装或启动起生效；缓存开关则立即生效并立即保存。

mod state;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use dmcl_java::JavaDetails;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::Config;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::common::{ChoiceRowOut, JavaChoices, JavaProbeCache};

use state::{
    CONTENT_DOWNLOAD_LABELS, DownloadDraft, MIRROR_LABELS, content_download_mode_index,
    mirror_index, to_u32,
};

/// 连续改动合并成一次写回的间隔。
const FLUSH_DELAY: Duration = Duration::from_millis(400);

/// 「下载」分类收到的消息。
#[derive(Debug)]
pub(super) enum DownloadMsg {
    /// 页面显示出来了：开始探测还没缓存的 Java。
    Shown,
    /// 页面隐藏了：停止发起新的探测。
    Hidden,
    /// 共享配置变了：没有待写改动时重新读取。
    ConfigChanged,
    MirrorSelected(u32),
    ContentDownloadModeSelected(u32),
    SkipMusicChanged(bool),
    HttpCacheChanged(bool),
    FileHashCacheChanged(bool),
    MaxConnectionsChanged(u32),
    MaxActiveFilesChanged(u32),
    MaxWorkersChanged(u32),
    ChunkThresholdChanged(u32),
    ChunkSizeChanged(u32),
    MaxRetriesChanged(u32),
    RetryBaseDelayChanged(u32),
    RetryMaxDelayChanged(u32),
    CurseForgeKeyChanged(String),
    JavaSelected(u32),
}

/// 「下载」分类的后台命令结果。
#[derive(Debug)]
pub(super) enum DownloadCmd {
    ProbeFinished {
        path: PathBuf,
        result: Result<JavaDetails, String>,
    },
    FlushDue {
        generation: u64,
    },
}

/// 「下载」分类的初始化参数。
pub(super) struct DownloadPageInit {
    pub shell: Rc<Shell>,
    /// 与 Java 管理页、游戏设置页共享的探测结果缓存。
    pub cache: Rc<JavaProbeCache>,
}

pub(super) struct DownloadPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 页面级提示：只有首选项可见时才显示。
    page_toast: PageToast,
    /// 页面正在编辑的下载配置草稿，含进程内缓存开关。
    draft: DownloadDraft,
    /// 安装器 Java 的展开列表。
    java_list: JavaChoices,
    /// 页面可见时才发起新的 Java 探测。
    visible: bool,
}

impl DownloadPage {
    /// 从共享配置重新读取下载设置和 Java 表；有未写回的改动时保留本地设置。
    fn reload(&mut self) {
        {
            let config = self.config.read();
            let download = config.download.clone();
            self.draft.reload(download);
            self.java_list.reload(&config, "");
        }
        self.sync_java_selection();
    }

    fn sync_java_selection(&self) {
        let index = self.java_list.index_for_choice(&self.draft.download().java);
        self.java_list.sync(index, true);
    }

    fn java_label(&self) -> String {
        self.java_list.label_of(&self.draft.download().java)
    }

    /// 探测还没缓存的安装器 Java；页面不可见时什么也不做。
    fn probe_missing(&mut self, sender: &ComponentSender<Self>) {
        if !self.visible {
            return;
        }
        for path in self.java_list.probe_missing() {
            let probe_path = path.clone();
            sender.oneshot_command(async move {
                let result = JavaDetails::probe(probe_path)
                    .await
                    .map_err(|err| err.to_string());
                DownloadCmd::ProbeFinished { path, result }
            });
        }
    }

    /// 记下改动后安排一次防抖写回；只有最新一次改动对应的 generation 会写回。
    fn schedule_flush(&self, generation: u64, sender: &ComponentSender<Self>) {
        sender.oneshot_command(async move {
            tokio::time::sleep(FLUSH_DELAY).await;
            DownloadCmd::FlushDue { generation }
        });
    }

    fn save_config(&self, f: impl FnOnce(&mut Config) + 'static) {
        let shell = Rc::clone(&self.shell);
        let page_toast = self.page_toast.clone();
        config_store::store().update(f, move |err| {
            shell.page_toast(&page_toast, &format!("保存配置失败：{err:#}"))
        });
    }
}

#[relm4::component(pub(super))]
impl Component for DownloadPage {
    type Init = DownloadPageInit;
    type Input = DownloadMsg;
    type Output = ();
    type CommandOutput = DownloadCmd;

    view! {
        adw::PreferencesPage {
            add = &adw::PreferencesGroup {
                set_title: "下载源",
                set_description: Some("选择下载 Minecraft 文件时使用的源。"),

                #[name(mirror_row)]
                add = &adw::ComboRow {
                    set_title: "镜像策略",
                    set_subtitle: "官方源与镜像源的使用顺序",
                    set_model: Some(&gtk::StringList::new(&MIRROR_LABELS)),
                    #[track = "mirror_index(model.draft.download().mirror) != mirror_row.selected()"]
                    #[block_signal(mirror_handler)]
                    set_selected: mirror_index(model.draft.download().mirror),
                    connect_selected_notify[sender] => move |row| {
                        sender.input(DownloadMsg::MirrorSelected(row.selected()));
                    } @mirror_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "内容下载",
                set_description: Some("选择内容下载页提交下载项的方式。"),

                #[name(content_download_mode_row)]
                add = &adw::ComboRow {
                    set_title: "内容下载方式",
                    set_subtitle: "无须确认会直接以下载任务解析依赖并下载；此设置对之后新打开的下载页生效",
                    set_model: Some(&gtk::StringList::new(&CONTENT_DOWNLOAD_LABELS)),
                    #[track = "content_download_mode_index(model.draft.download().content_download_mode) != content_download_mode_row.selected()"]
                    #[block_signal(content_mode_handler)]
                    set_selected: content_download_mode_index(
                        model.draft.download().content_download_mode,
                    ),
                    connect_selected_notify[sender] => move |row| {
                        sender.input(DownloadMsg::ContentDownloadModeSelected(row.selected()));
                    } @content_mode_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "下载内容",
                set_description: Some("选择下载时可跳过的内容。"),

                #[name(skip_music_row)]
                add = &adw::SwitchRow {
                    set_title: "跳过音乐与音效",
                    set_subtitle: "不下载资源文件里的 *.ogg，可节省流量",
                    #[track = "model.draft.download().skip_music != skip_music_row.is_active()"]
                    #[block_signal(skip_music_handler)]
                    set_active: model.draft.download().skip_music,
                    connect_active_notify[sender] => move |row| {
                        sender.input(DownloadMsg::SkipMusicChanged(row.is_active()));
                    } @skip_music_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "并发",
                set_description: Some("同时进行的下载越多，占用带宽和内存越多。"),

                #[name(max_connections_row)]
                add = &adw::SpinRow {
                    set_title: "最大连接数",
                    set_subtitle: "同时进行的 HTTP 请求数上限",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().max_connections as u64)),
                        1.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().max_connections as u64)) != max_connections_row.value()"]
                    #[block_signal(max_connections_handler)]
                    set_value: f64::from(to_u32(
                        model.draft.download().max_connections as u64,
                    )),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::MaxConnectionsChanged(row.value() as u32));
                    } @max_connections_handler,
                },

                #[name(max_active_files_row)]
                add = &adw::SpinRow {
                    set_title: "同时活跃文件数",
                    set_subtitle: "同时下载的文件数上限",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().max_active_files as u64)),
                        1.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().max_active_files as u64)) != max_active_files_row.value()"]
                    #[block_signal(max_active_files_handler)]
                    set_value: f64::from(to_u32(
                        model.draft.download().max_active_files as u64,
                    )),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::MaxActiveFilesChanged(row.value() as u32));
                    } @max_active_files_handler,
                },

                #[name(max_workers_row)]
                add = &adw::SpinRow {
                    set_title: "工作线程数",
                    set_subtitle: "预检与校验等任务的并发上限",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().max_workers as u64)),
                        1.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().max_workers as u64)) != max_workers_row.value()"]
                    #[block_signal(max_workers_handler)]
                    set_value: f64::from(to_u32(model.draft.download().max_workers as u64)),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::MaxWorkersChanged(row.value() as u32));
                    } @max_workers_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "分块",
                set_description: Some("大文件拆成多个分块并行下载。"),

                #[name(chunk_threshold_row)]
                add = &adw::SpinRow {
                    set_title: "分块阈值",
                    set_subtitle: "超过该大小的文件分块下载（MiB）",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().chunk_threshold_mib)),
                        1.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().chunk_threshold_mib)) != chunk_threshold_row.value()"]
                    #[block_signal(chunk_threshold_handler)]
                    set_value: f64::from(to_u32(model.draft.download().chunk_threshold_mib)),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::ChunkThresholdChanged(row.value() as u32));
                    } @chunk_threshold_handler,
                },

                #[name(chunk_size_row)]
                add = &adw::SpinRow {
                    set_title: "分块大小",
                    set_subtitle: "每个分块的大小（MiB）",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().chunk_size_mib)),
                        1.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().chunk_size_mib)) != chunk_size_row.value()"]
                    #[block_signal(chunk_size_handler)]
                    set_value: f64::from(to_u32(model.draft.download().chunk_size_mib)),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::ChunkSizeChanged(row.value() as u32));
                    } @chunk_size_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "重试",
                set_description: Some("服务器返回 Retry-After 时以响应头为准。"),

                #[name(max_retries_row)]
                add = &adw::SpinRow {
                    set_title: "最大重试次数",
                    set_subtitle: "单个文件失败后最多重试几次",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(model.draft.download().max_retries),
                        0.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(model.draft.download().max_retries) != max_retries_row.value()"]
                    #[block_signal(max_retries_handler)]
                    set_value: f64::from(model.draft.download().max_retries),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::MaxRetriesChanged(row.value() as u32));
                    } @max_retries_handler,
                },

                #[name(retry_base_delay_row)]
                add = &adw::SpinRow {
                    set_title: "首次重试延迟",
                    set_subtitle: "第一次重试前的等待时间（毫秒），之后每次翻倍",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().retry_base_delay_ms)),
                        0.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().retry_base_delay_ms)) != retry_base_delay_row.value()"]
                    #[block_signal(retry_base_delay_handler)]
                    set_value: f64::from(to_u32(model.draft.download().retry_base_delay_ms)),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::RetryBaseDelayChanged(row.value() as u32));
                    } @retry_base_delay_handler,
                },

                #[name(retry_max_delay_row)]
                add = &adw::SpinRow {
                    set_title: "最大重试延迟",
                    set_subtitle: "指数退避的等待上限（毫秒）",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(to_u32(model.draft.download().retry_max_delay_ms)),
                        0.0,
                        f64::from(u32::MAX),
                        1.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "f64::from(to_u32(model.draft.download().retry_max_delay_ms)) != retry_max_delay_row.value()"]
                    #[block_signal(retry_max_delay_handler)]
                    set_value: f64::from(to_u32(model.draft.download().retry_max_delay_ms)),
                    connect_value_notify[sender] => move |row| {
                        sender.input(DownloadMsg::RetryMaxDelayChanged(row.value() as u32));
                    } @retry_max_delay_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "CurseForge",
                set_description: Some("访问 CurseForge 在线内容所需的 API key，留空时使用内置 key。"),

                #[name(curseforge_api_key_row)]
                add = &adw::PasswordEntryRow {
                    set_title: "API key",
                    #[track = "model.draft.curseforge_text() != curseforge_api_key_row.text().as_str()"]
                    #[block_signal(api_key_handler)]
                    set_text: model.draft.curseforge_text(),
                    connect_changed[sender] => move |row| {
                        sender.input(DownloadMsg::CurseForgeKeyChanged(row.text().to_string()));
                    } @api_key_handler,
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "安装",
                set_description: Some("安装器 processor 使用的 Java，不影响启动游戏。"),

                #[local_ref]
                java_expander -> adw::ExpanderRow {
                    #[watch]
                    set_subtitle: &model.java_label(),
                },
            },

            add = &adw::PreferencesGroup {
                set_title: "缓存",
                set_description: Some("HTTP 响应缓存与文件摘要缓存各自独立启停；关闭后立即停用并清空对应缓存。"),

                #[name(http_cache_row)]
                add = &adw::SwitchRow {
                    set_title: "启用 HTTP 请求缓存",
                    set_subtitle: "复用 GET / HEAD 响应，遵循 Cache-Control 与 ETag；关闭后立即停用并清空",
                    #[track = "model.draft.download().enable_http_cache != http_cache_row.is_active()"]
                    #[block_signal(http_cache_handler)]
                    set_active: model.draft.download().enable_http_cache,
                    connect_active_notify[sender] => move |row| {
                        sender.input(DownloadMsg::HttpCacheChanged(row.is_active()));
                    } @http_cache_handler,
                },

                #[name(file_hash_cache_row)]
                add = &adw::SwitchRow {
                    set_title: "启用文件哈希缓存",
                    set_subtitle: "复用本地文件摘要；关闭后立即停用并清空",
                    #[track = "model.draft.download().enable_file_hash_cache != file_hash_cache_row.is_active()"]
                    #[block_signal(file_hash_cache_handler)]
                    set_active: model.draft.download().enable_file_hash_cache,
                    connect_active_notify[sender] => move |row| {
                        sender.input(DownloadMsg::FileHashCacheChanged(row.is_active()));
                    } @file_hash_cache_handler,
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let DownloadPageInit { shell, cache } = init;
        let config = config_store::store().config();

        let java_expander = adw::ExpanderRow::builder()
            .title("安装器 Java")
            .use_markup(false)
            .show_enable_switch(false)
            .build();
        let mut java_list =
            JavaChoices::new(
                &java_expander,
                cache,
                sender.input_sender(),
                |out| match out {
                    ChoiceRowOut::Selected(index) => DownloadMsg::JavaSelected(index),
                },
            );
        let draft = {
            let config = config.read();
            java_list.reload(&config, "");
            DownloadDraft::new(config.download.clone())
        };
        let initial_index = java_list.index_for_choice(&draft.download().java);
        java_list.sync(initial_index, true);

        let model = Self {
            config,
            shell,
            page_toast: PageToast::new(&root_widget),
            draft,
            java_list,
            visible: false,
        };
        let widgets = view_output!();

        // 页面常驻，但只有真正显示时才去执行 Java，避免启动时探测。
        let input = sender.input_sender().clone();
        root_widget.connect_map(move |_| {
            let _ = input.send(DownloadMsg::Shown);
        });
        let input = sender.input_sender().clone();
        root_widget.connect_unmap(move |_| {
            let _ = input.send(DownloadMsg::Hidden);
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            DownloadMsg::Shown => {
                self.visible = true;
                self.reload();
                self.java_list.set_visible(true);
                self.probe_missing(&sender);
            }
            DownloadMsg::Hidden => {
                self.visible = false;
                self.java_list.set_visible(false);
            }
            DownloadMsg::ConfigChanged => {
                // 正在编辑时不覆盖用户还没写回的值；写回后根组件会再发一次。
                if !self.draft.is_dirty() {
                    self.reload();
                    self.probe_missing(&sender);
                }
            }
            DownloadMsg::MirrorSelected(index) => {
                if let Some(generation) = self.draft.set_mirror(index) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::ContentDownloadModeSelected(index) => {
                if let Some(generation) = self.draft.set_content_download_mode(index) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::SkipMusicChanged(active) => {
                if let Some(generation) = self.draft.set_skip_music(active) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::HttpCacheChanged(active) => {
                if self.draft.set_http_cache(active) {
                    dmcl_mirror::set_http_cache_enabled(active);
                    self.save_config(move |config| {
                        config.download.enable_http_cache = active;
                    });
                }
            }
            DownloadMsg::FileHashCacheChanged(active) => {
                if self.draft.set_file_hash_cache(active) {
                    dmcl_cache::FILE_HASH_CACHE.set_enabled(active);
                    self.save_config(move |config| {
                        config.download.enable_file_hash_cache = active;
                    });
                }
            }
            DownloadMsg::MaxConnectionsChanged(value) => {
                if let Some(generation) = self.draft.set_max_connections(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::MaxActiveFilesChanged(value) => {
                if let Some(generation) = self.draft.set_max_active_files(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::MaxWorkersChanged(value) => {
                if let Some(generation) = self.draft.set_max_workers(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::ChunkThresholdChanged(value) => {
                if let Some(generation) = self.draft.set_chunk_threshold_mib(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::ChunkSizeChanged(value) => {
                if let Some(generation) = self.draft.set_chunk_size_mib(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::MaxRetriesChanged(value) => {
                if let Some(generation) = self.draft.set_max_retries(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::RetryBaseDelayChanged(value) => {
                if let Some(generation) = self.draft.set_retry_base_delay_ms(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::RetryMaxDelayChanged(value) => {
                if let Some(generation) = self.draft.set_retry_max_delay_ms(value) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::CurseForgeKeyChanged(text) => {
                if let Some(generation) = self.draft.set_curseforge_text(text) {
                    self.schedule_flush(generation, &sender);
                }
            }
            DownloadMsg::JavaSelected(index) => {
                if index as usize > self.java_list.javas().len() {
                    return;
                }
                let current = self.java_list.index_for_choice(&self.draft.download().java);
                if index != current {
                    let java = self.java_list.choice_for_index(index);
                    if let Some(generation) = self.draft.set_java(java) {
                        self.schedule_flush(generation, &sender);
                    }
                }
                self.sync_java_selection();
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            DownloadCmd::ProbeFinished { path, result } => {
                self.java_list.apply_probe(&path, result);
                self.sync_java_selection();
            }
            DownloadCmd::FlushDue { generation } => {
                if let Some(download) = self.draft.take_flush_due(generation) {
                    self.save_config(move |config| config.download = download);
                }
            }
        }
    }
}
