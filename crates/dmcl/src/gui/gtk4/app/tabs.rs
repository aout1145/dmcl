//! 标签页与常驻主页的打开、切换和清理。

use relm4::adw;
use relm4::prelude::*;

use super::header::HeaderMsg;
use super::page_host::TabTitle;
use super::{AppModel, TabMeta};
use crate::gui::gtk4::pages::home::HomeMsg;

impl AppModel {
    pub(super) fn alloc_tab(
        &mut self,
        persistent: bool,
        sender: &ComponentSender<Self>,
    ) -> (u64, TabTitle) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tab_meta.insert(
            id,
            TabMeta {
                persistent,
                ..TabMeta::default()
            },
        );
        (id, TabTitle::new(id, sender.input_sender().clone()))
    }

    pub(super) fn bind_tab(&mut self, id: u64, page: &adw::TabPage) {
        if let Some(meta) = self.tab_meta.get(&id) {
            if let Some(title) = &meta.title {
                page.set_title(title);
            }
            if let Some(icon_name) = &meta.icon_name {
                page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
            }
        }
        self.tab_pages.insert(id, page.clone());
    }

    pub(super) fn set_tab_title(&mut self, id: u64, title: &str) {
        if let Some(meta) = self.tab_meta.get_mut(&id) {
            meta.title = Some(title.to_string());
        }
        if let Some(page) = self.tab_pages.get(&id) {
            page.set_title(title);
        }
    }

    pub(super) fn set_tab_icon(&mut self, id: u64, icon_name: &str) {
        if let Some(meta) = self.tab_meta.get_mut(&id) {
            meta.icon_name = Some(icon_name.to_string());
        }
        if let Some(page) = self.tab_pages.get(&id) {
            page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
        }
    }

    pub(super) fn close_tab(&mut self, id: u64) {
        if let Some(page) = self.tab_pages.get(&id).cloned() {
            self.page_host.view.close_page(&page);
        }
    }

    pub(super) fn on_tab_closed(&mut self, page: &adw::TabPage) {
        // 一次性页面：关闭即销毁。
        self.page_host.close(page);
        self.instance_tabs.retain(|_, entry| &entry.tab != page);
        self.content_tabs.retain(|_, entry| &entry.tab != page);
        // 常驻页面：只清空标签句柄，组件继续存活。
        for home in &mut self.homes {
            home.page.close(page);
        }
        self.preferences.close(page);
        let tab_id = self
            .tab_pages
            .iter()
            .find_map(|(id, tab)| (tab == page).then_some(*id));
        if let Some(id) = tab_id {
            self.tab_pages.remove(&id);
            if !self.tab_meta.get(&id).is_some_and(|meta| meta.persistent) {
                self.tab_meta.remove(&id);
            }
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
