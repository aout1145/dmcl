//! 内容列表：图标 + 标题（可带小字后缀）+ 单行描述 + 右侧徽章或功能开关。
//!
//! 本地已装内容与在线搜索结果共用这套列表样式。条目本身只描述静态信息和图标地址；
//! 在线图标在行进入视口附近后由列表通过后台命令下载并更新对应行。
//! 本地内容行可点击打开详情，右侧功能按钮只剩禁用 / 启用开关。

mod row;

use std::collections::HashSet;
use std::sync::Arc;

use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;
use tokio::sync::Semaphore;

use super::online_icon::{IconCache, decode_texture, load_icon};

use row::{ContentListRow, ContentRowInit, ContentRowMsg, ContentRowOut};

/// 右侧徽章样式（本地内容页与在线下载页共用）。
pub(crate) const CSS: &str = "\
.dmcl-content-badge { padding: 1px 8px; border-radius: 9999px; \
background-color: color-mix(in srgb, currentColor 12%, transparent); font-size: 0.85em; }";

/// 图标预取范围：视口上下各多半屏，更远的等滚到附近再取。
const ICON_PREFETCH_SCREENS: f32 = 0.5;

/// 本地内容行的功能按钮动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentAction {
    /// 在文件名 / 目录名上添加或去掉 `.disabled`。
    ToggleDisabled,
}

/// 一条内容的展示字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentListItem {
    pub title: String,
    /// 标题后的小字（本地内容显示版本号，在线结果显示类别）。
    pub title_suffix: Option<String>,
    pub description: String,
    /// 右侧徽章文案（如加载器名称），按传入顺序显示。
    pub badges: Vec<String>,
    /// 文件名带 `.disabled` 等停用状态，在徽章末尾额外显示「已禁用」。
    pub disabled: bool,
    pub tooltip: Option<String>,
    pub icon_name: &'static str,
    /// 在线图标地址；行进入视口附近后由列表后台下载并替换图标。
    pub icon_url: Option<String>,
}

/// 一条内容加上已经解码好的图标。
#[derive(Debug)]
pub(crate) struct ContentListEntry {
    pub item: ContentListItem,
    pub icon: Option<gdk::Texture>,
    /// 图标字节的摘要：纹理每次重建都会不同，用它判断内容是否变化。
    pub icon_digest: u64,
}

impl ContentListEntry {
    /// 从原始图标字节构造条目（解码应在后台线程完成）。
    pub(crate) fn from_icon_bytes(item: ContentListItem, bytes: Option<Vec<u8>>) -> Self {
        let (icon_digest, icon) = bytes.map(decode_texture).unwrap_or((0, None));
        Self {
            item,
            icon,
            icon_digest,
        }
    }
}

pub(crate) struct ContentListInit {
    /// 行是否可点击；本地已装内容列表与在线结果列表都为 true。
    pub(crate) activatable: bool,
    /// 是否显示本地内容的禁用 / 启用开关。
    pub(crate) show_toggle: bool,
    /// 在线图标下载使用的源与全局共享缓存。
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    /// 同时下载图标的并发上限。
    pub(crate) concurrency: usize,
}

#[derive(Debug)]
pub(crate) enum ContentListMsg {
    SetItems(Vec<ContentListEntry>),
    AppendItems(Vec<ContentListEntry>),
    ViewportChanged,
    /// 视口监听信号触发的合并调度请求。
    ViewportSignal,
    Activated(DynamicIndex),
    Action {
        index: DynamicIndex,
        action: ContentAction,
    },
    /// 把某行开关重置回服务端 / 磁盘状态。
    SetDisabled {
        index: usize,
        disabled: bool,
    },
    /// 同步所有行开关是否可用。
    SetToggleEnabled(bool),
}

/// 列表的后台图标下载结果。
#[derive(Debug)]
pub(crate) enum ContentListCmd {
    IconLoaded {
        generation: u64,
        index: usize,
        url: String,
        icon: Option<gdk::Texture>,
    },
}

#[derive(Debug)]
pub(crate) enum ContentListOut {
    Activated(usize),
    Action { index: usize, action: ContentAction },
    NearEnd,
}

pub(crate) struct ContentList {
    rows: FactoryVecDeque<ContentListRow>,
    activatable: bool,
    show_toggle: bool,
    toggle_enabled: bool,
    source: Source,
    icons: IconCache,
    icon_semaphore: Arc<Semaphore>,
    generation: u64,
    /// 还没下载在线图标的行下标 → URL；进入视口后移出队列。
    pending_urls: Vec<Option<String>>,
    /// 下载失败的行；离开视口后再进入时允许重试一次。
    retry_blocked: HashSet<usize>,
    viewport_hooked: bool,
    viewport_queued: bool,
}

#[relm4::component(pub(crate))]
impl Component for ContentList {
    type Init = ContentListInit;
    type Input = ContentListMsg;
    type Output = ContentListOut;
    type CommandOutput = ContentListCmd;

    view! {
        adw::PreferencesGroup {
            connect_map[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(ContentListMsg::ViewportSignal);
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let rows =
            FactoryVecDeque::builder()
                .launch(root.clone())
                .forward(sender.input_sender(), |out| match out {
                    ContentRowOut::Activated(index) => ContentListMsg::Activated(index),
                    ContentRowOut::Action { index, action } => {
                        ContentListMsg::Action { index, action }
                    }
                });
        let model = ContentList {
            rows,
            activatable: init.activatable,
            show_toggle: init.show_toggle,
            toggle_enabled: true,
            source: init.source,
            icons: init.icons,
            icon_semaphore: Arc::new(Semaphore::new(init.concurrency.max(1))),
            generation: 0,
            pending_urls: Vec::new(),
            retry_blocked: HashSet::new(),
            viewport_hooked: false,
            viewport_queued: false,
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ContentListMsg::SetItems(entries) => self.set_items(entries, &sender),
            ContentListMsg::AppendItems(entries) => self.append_items(entries, &sender),
            ContentListMsg::ViewportSignal => self.schedule_viewport(&sender),
            ContentListMsg::ViewportChanged => {
                self.viewport_queued = false;
                self.hook_viewport(&sender);
                self.refresh_visible(&sender);
                self.check_near_end(&sender);
            }
            ContentListMsg::Activated(index) => {
                let _ = sender.output(ContentListOut::Activated(index.current_index()));
            }
            ContentListMsg::Action { index, action } => {
                let _ = sender.output(ContentListOut::Action {
                    index: index.current_index(),
                    action,
                });
            }
            ContentListMsg::SetDisabled { index, disabled } => {
                if index < self.rows.len() {
                    self.rows.send(index, ContentRowMsg::SetDisabled(disabled));
                }
            }
            ContentListMsg::SetToggleEnabled(enabled) => {
                self.toggle_enabled = enabled;
                for index in 0..self.rows.len() {
                    self.rows
                        .send(index, ContentRowMsg::SetToggleEnabled(enabled));
                }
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
            ContentListCmd::IconLoaded {
                generation,
                index,
                url,
                icon,
            } => {
                if generation != self.generation || index >= self.rows.len() {
                    return;
                }
                if let Some(icon) = icon {
                    self.rows.send(index, ContentRowMsg::Icon { icon });
                } else {
                    self.pending_urls[index] = Some(url);
                    self.retry_blocked.insert(index);
                }
            }
        }
    }
}

impl ContentList {
    fn set_items(&mut self, entries: Vec<ContentListEntry>, sender: &ComponentSender<Self>) {
        let unchanged = self.rows.len() == entries.len()
            && self
                .rows
                .iter()
                .zip(entries.iter())
                .all(|(row, entry)| row.same_as(entry, self.activatable));
        if unchanged {
            return;
        }
        self.generation += 1;
        self.retry_blocked.clear();
        self.pending_urls = entries
            .iter()
            .map(|entry| entry.item.icon_url.clone())
            .collect();
        let entries: Vec<ContentRowInit> = entries
            .into_iter()
            .map(|entry| self.row_init(entry))
            .collect();
        {
            let mut guard = self.rows.guard();
            guard.clear();
            for entry in entries {
                guard.push_back(entry);
            }
        }
        self.refresh_visible(sender);
        self.schedule_viewport(sender);
    }

    fn append_items(&mut self, entries: Vec<ContentListEntry>, sender: &ComponentSender<Self>) {
        if entries.is_empty() {
            return;
        }
        self.pending_urls
            .extend(entries.iter().map(|entry| entry.item.icon_url.clone()));
        let entries: Vec<ContentRowInit> = entries
            .into_iter()
            .map(|entry| self.row_init(entry))
            .collect();
        {
            let mut guard = self.rows.guard();
            for entry in entries {
                guard.push_back(entry);
            }
        }
        self.refresh_visible(sender);
        self.schedule_viewport(sender);
    }

    fn row_init(&self, entry: ContentListEntry) -> ContentRowInit {
        ContentRowInit {
            entry,
            activatable: self.activatable,
            show_toggle: self.show_toggle,
            toggle_enabled: self.toggle_enabled,
        }
    }

    fn scrolled(&self) -> Option<gtk::ScrolledWindow> {
        self.rows
            .widget()
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
    }

    fn hook_viewport(&mut self, sender: &ComponentSender<Self>) {
        if self.viewport_hooked {
            return;
        }
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let adjustment = scrolled.vadjustment();
        let value_input = sender.input_sender().clone();
        adjustment.connect_value_changed(move |_| {
            let _ = value_input.send(ContentListMsg::ViewportSignal);
        });
        let changed_input = sender.input_sender().clone();
        adjustment.connect_changed(move |_| {
            let _ = changed_input.send(ContentListMsg::ViewportSignal);
        });
        self.viewport_hooked = true;
    }

    fn schedule_viewport(&mut self, sender: &ComponentSender<Self>) {
        if self.viewport_queued {
            return;
        }
        self.viewport_queued = true;
        let input = sender.input_sender().clone();
        glib::idle_add_local_once(move || {
            let _ = input.send(ContentListMsg::ViewportChanged);
        });
    }

    fn refresh_visible(&mut self, sender: &ComponentSender<Self>) {
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let page_size = scrolled.vadjustment().page_size() as f32;
        if page_size <= 0.0 {
            return;
        }
        let margin = page_size * ICON_PREFETCH_SCREENS;
        let Some(list_box) = find_list_box(self.rows.widget().upcast_ref::<gtk::Widget>()) else {
            return;
        };
        let count = self.rows.len();
        if count == 0 {
            return;
        }

        // 行按纵向排列；二分跳过视口上方的行，避免无限列表滚动时遍历全部行。
        let mut start = 0usize;
        let mut can_binary_search = true;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let bounds = list_box
                .row_at_index(mid as i32)
                .and_then(|row| row.compute_bounds(&scrolled));
            match bounds {
                Some(bounds) if bounds.y() + bounds.height() <= -margin => lo = mid + 1,
                Some(_) => hi = mid,
                None => {
                    can_binary_search = false;
                    break;
                }
            }
        }
        if can_binary_search {
            start = lo;
        }

        self.retry_blocked.retain(|&index| {
            list_box
                .row_at_index(index as i32)
                .and_then(|row| row.compute_bounds(&scrolled))
                .is_some_and(|bounds| {
                    bounds.y() < page_size + margin && bounds.y() + bounds.height() > -margin
                })
        });

        let mut index = start;
        while index < count {
            let Some(row) = list_box.row_at_index(index as i32) else {
                break;
            };
            let Some(bounds) = row.compute_bounds(&scrolled) else {
                index += 1;
                continue;
            };
            if bounds.y() >= page_size + margin {
                break;
            }
            if bounds.y() + bounds.height() > -margin
                && index < self.pending_urls.len()
                && !self.retry_blocked.contains(&index)
                && let Some(url) = self.pending_urls[index].take()
            {
                let generation = self.generation;
                let source = self.source.clone();
                let icons = Arc::clone(&self.icons);
                let semaphore = Arc::clone(&self.icon_semaphore);
                sender.oneshot_command(async move {
                    let Ok(_permit) = semaphore.acquire_owned().await else {
                        return ContentListCmd::IconLoaded {
                            generation,
                            index,
                            url,
                            icon: None,
                        };
                    };
                    let icon = load_icon(&source, &icons, &url).await;
                    ContentListCmd::IconLoaded {
                        generation,
                        index,
                        url,
                        icon,
                    }
                });
            }
            index += 1;
        }
    }

    fn check_near_end(&self, sender: &ComponentSender<Self>) {
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let adjustment = scrolled.vadjustment();
        let page_size = adjustment.page_size();
        if page_size > 0.0
            && !self.rows.is_empty()
            && adjustment.value() + page_size
                >= adjustment.upper() - page_size * f64::from(ICON_PREFETCH_SCREENS)
        {
            let _ = sender.output(ContentListOut::NearEnd);
        }
    }
}

fn find_list_box(widget: &gtk::Widget) -> Option<gtk::ListBox> {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        return Some(list.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_list_box(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}
