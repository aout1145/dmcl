//! 标签页与常驻主页的打开、切换和清理。

use relm4::adw;
use relm4::gtk::glib::prelude::ObjectExt;
use relm4::prelude::*;

use super::header::HeaderMsg;
use super::page_host::TabTitle;
use super::{AppModel, TabEntry};
use crate::gui::gtk4::pages::home::HomeMsg;

const TAB_ID_DATA_KEY: &str = "dmcl-tab-id";

/// 把根组件分配的标签 id 附在 `AdwTabPage` 上，供 GTK 信号回调反查后仍以纯数据发消息。
pub(super) fn set_tab_id(page: &adw::TabPage, id: u64) {
    // SAFETY: 只在 GTK 主线程访问；值是 `Copy` 的 `u64`，随 GObject 销毁由 GLib 释放。
    unsafe {
        page.set_data(TAB_ID_DATA_KEY, id);
    }
}

/// 读取附在标签页上的稳定 id。
pub(super) fn tab_id(page: &adw::TabPage) -> Option<u64> {
    // SAFETY: 与 `set_tab_id` 使用同一个键和类型，且只在 GTK 主线程读取。
    unsafe { page.data::<u64>(TAB_ID_DATA_KEY).map(|data| *data.as_ptr()) }
}

impl AppModel {
    pub(super) fn alloc_tab(
        &mut self,
        persistent: bool,
        sender: &ComponentSender<Self>,
    ) -> (u64, TabTitle) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(
            id,
            TabEntry {
                persistent,
                ..TabEntry::default()
            },
        );
        (id, TabTitle::new(id, sender.input_sender().clone()))
    }

    pub(super) fn bind_tab(&mut self, id: u64, page: &adw::TabPage) {
        let Some(entry) = self.tabs.get_mut(&id) else {
            return;
        };
        set_tab_id(page, id);
        entry.page = Some(page.clone());
        if let Some(title) = &entry.title {
            page.set_title(title);
        }
        if let Some(icon_name) = &entry.icon_name {
            page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
        }
    }

    pub(super) fn set_tab_title(&mut self, id: u64, title: &str) {
        if let Some(entry) = self.tabs.get_mut(&id) {
            entry.title = Some(title.to_string());
            if let Some(page) = &entry.page {
                page.set_title(title);
            }
        }
    }

    pub(super) fn set_tab_icon(&mut self, id: u64, icon_name: &str) {
        if let Some(entry) = self.tabs.get_mut(&id) {
            entry.icon_name = Some(icon_name.to_string());
            if let Some(page) = &entry.page {
                page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
            }
        }
    }

    pub(super) fn close_tab(&mut self, id: u64) {
        if let Some(page) = self.tabs.get(&id).and_then(|entry| entry.page.clone()) {
            self.page_host.view.close_page(&page);
        }
    }

    pub(super) fn on_tab_closed(&mut self, id: u64) {
        let Some(page) = self.tabs.get_mut(&id).and_then(|entry| entry.page.take()) else {
            return;
        };
        // 一次性页面：关闭即销毁。
        self.page_host.close(&page);
        self.instance_tabs.retain(|_, entry| entry.tab != page);
        self.content_tabs.retain(|_, entry| entry.tab != page);
        // 常驻页面：只清空标签句柄，组件继续存活。
        for home in &mut self.homes {
            home.page.close(&page);
        }
        self.preferences.close(&page);
        if !self.tabs.get(&id).is_some_and(|entry| entry.persistent) {
            self.tabs.remove(&id);
        }
        self.sync_header_homes();
    }

    /// 打开或聚焦某个 root 的主页标签。
    pub(super) fn open_home(&mut self, name: &str) {
        let Some(index) = self.homes.iter().position(|home| home.name == name) else {
            self.shell
                .global_toast(&format!("配置里找不到主页：{name}"));
            return;
        };
        let tab_id = self.homes[index].page.tab_id;
        self.set_tab_title(tab_id, &home_tab_title(name));
        let new_page = self.homes[index].page.open(&self.page_host.view);
        if let Some(page) = new_page {
            self.bind_tab(tab_id, &page);
            // 隐藏期间目录可能已经变化；重新打开时补一次刷新。
            let _ = self.homes[index]
                .page
                .controller
                .sender()
                .send(HomeMsg::Reload);
        }
        self.sync_header_homes();
    }

    /// 打开或聚焦首选项。
    pub(super) fn open_preferences(&mut self) {
        let tab_id = self.preferences.tab_id;
        self.set_tab_title(tab_id, "首选项");
        if let Some(page) = self.preferences.open(&self.page_host.view) {
            self.bind_tab(tab_id, &page);
        }
    }

    pub(super) fn sync_header_homes(&self) {
        let mut open: Vec<String> = self
            .homes
            .iter()
            .filter(|home| home.page.tab.is_some())
            .map(|home| home.name.clone())
            .collect();
        open.sort();
        open.dedup();
        let _ = self.header.sender().send(HeaderMsg::SetOpenHomes(open));
    }
}

fn home_tab_title(root_name: &str) -> String {
    format!("主页 · {root_name}")
}
