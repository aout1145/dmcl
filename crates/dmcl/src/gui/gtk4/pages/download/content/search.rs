//! 内容下载页的检索侧：筛选控件、在线搜索结果、详情入口与列表展示。

use std::sync::Arc;

use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{
    ContentType, LoaderTag, ProjectSummary, ProviderId, ProviderOptions, SearchPage, SearchQuery,
};
use dmcl_mcmeta::source::McMetaSource;

use super::detail::{DetailDialog, DetailInit};
use super::download::DownloadMsg;
use super::{ContentCmd, ContentDownloadPage, ContentMsg};
use crate::gui::gtk4::widgets::content_list::{ContentListEntry, ContentListItem, ContentListMsg};

/// 搜索每页条数。
const SEARCH_LIMIT: u32 = 40;

#[derive(Debug)]
pub(super) enum SearchState {
    Loading,
    Ready,
    Empty,
    Failed(String),
}

impl SearchState {
    pub(super) fn stack_page(&self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "list",
            Self::Empty => "empty",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Debug)]
pub(crate) enum SearchMsg {
    Search,
    LoadMore,
    RowOpen(usize),
    ProviderSelected(u32),
    GameVersionSelected(u32),
    CategorySelected(u32),
    SortSelected(u32),
    LoaderSelected(u32),
    NameChanged(String),
    /// 在线结果列表不显示本地内容的功能按钮；保留分支满足输出类型。
    ListActionIgnored,
}

/// 检索侧后台命令结果。
#[derive(Debug)]
pub(crate) enum SearchCmd {
    SearchPage {
        generation: u64,
        result: Result<SearchPage, String>,
        append: bool,
    },
    GameVersions(Result<Vec<String>, String>),
    ProviderOptions {
        generation: u64,
        provider: ProviderId,
        result: Result<ProviderOptions, String>,
    },
}

impl ContentDownloadPage {
    pub(super) fn handle_search(&mut self, message: SearchMsg, sender: ComponentSender<Self>) {
        match message {
            SearchMsg::Search => self.start_search(&sender),
            SearchMsg::LoadMore => self.load_more(&sender),
            SearchMsg::RowOpen(index) => self.open_detail(index, &sender),
            SearchMsg::ProviderSelected(index) => self.select_provider(index, &sender),
            SearchMsg::GameVersionSelected(index) => {
                self.game_version = self
                    .game_version_options
                    .get(index as usize)
                    .cloned()
                    .flatten();
                self.start_search(&sender);
            }
            SearchMsg::CategorySelected(index) => {
                self.category = self
                    .categories
                    .get(index as usize)
                    .and_then(|item| item.as_ref())
                    .map(|category| category.id.clone());
                self.start_search(&sender);
            }
            SearchMsg::SortSelected(index) => {
                let Some(sort) = self.sort_options.get(index as usize).cloned() else {
                    return;
                };
                self.sort = sort.id;
                self.start_search(&sender);
            }
            SearchMsg::LoaderSelected(index) => {
                self.loader = self
                    .loader_options
                    .get(index as usize)
                    .and_then(|option| option.as_ref())
                    .map(|tag| tag.id.clone());
                self.start_search(&sender);
            }
            SearchMsg::NameChanged(text) => self.text = text,
            SearchMsg::ListActionIgnored => {}
        }
    }

    fn open_detail(&mut self, index: usize, sender: &ComponentSender<Self>) {
        if self.detail_dialog.is_some() {
            return;
        }
        let Some(summary) = self.results.get(index).cloned() else {
            return;
        };
        let loader = if self.kind == ContentType::Mod {
            self.loader.clone()
        } else {
            None
        };
        let controller = DetailDialog::builder()
            .launch(DetailInit {
                window: self.window.clone(),
                summary,
                providers: Arc::clone(&self.providers),
                source: self.source.clone(),
                icons: Arc::clone(&self.icons),
                game_version: self.game_version.clone(),
                loader,
                instance_game_version: self.instance_game_version.clone(),
                instance_loader: self.instance_loader.clone(),
                kind: self.kind,
                concurrency: self.config.read().download.max_connections.max(1),
            })
            .forward(sender.input_sender(), |out| {
                ContentMsg::Download(DownloadMsg::DetailOut(out))
            });
        self.detail_dialog = Some(controller);
    }

    fn select_provider(&mut self, index: u32, sender: &ComponentSender<Self>) {
        let Some(provider) = self.provider_ids.get(index as usize).copied() else {
            return;
        };
        if provider == self.provider {
            return;
        }
        self.provider = provider;
        self.category = None;
        self.categories = vec![None];
        self.sort_options = Vec::new();
        self.sort = String::new();
        if self.kind == ContentType::Mod {
            let current = self.loader.as_ref().map(|id| {
                self.loader_options
                    .iter()
                    .flatten()
                    .find(|tag| &tag.id == id)
                    .cloned()
                    .unwrap_or_else(|| LoaderTag::new(id.clone(), id.clone()))
            });
            self.loader_options = std::iter::once(None).chain(current.map(Some)).collect();
        }
        self.reset_search();
        self.load_provider_options(sender);
    }

    pub(super) fn handle_search_cmd(&mut self, message: SearchCmd, sender: ComponentSender<Self>) {
        match message {
            SearchCmd::SearchPage {
                generation,
                result,
                append,
            } => self.handle_search_loaded(generation, result, append),
            SearchCmd::GameVersions(Ok(versions)) => self.apply_game_versions(versions),
            SearchCmd::GameVersions(Err(err)) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("获取游戏版本失败：{err}"));
            }
            SearchCmd::ProviderOptions {
                generation,
                provider,
                result,
            } => {
                if generation != self.options_gen || provider != self.provider {
                    return;
                }
                match result {
                    Ok(options) => self.apply_provider_options(options),
                    Err(err) => {
                        self.shell
                            .page_toast(&self.page_toast, &format!("获取检索选项失败：{err}"));
                    }
                }
                self.start_search(&sender);
            }
        }
    }

    fn apply_game_versions(&mut self, versions: Vec<String>) {
        let current = self.game_version.clone();
        let mut options = vec![None];
        for version in versions {
            if !options.contains(&Some(version.clone())) {
                options.push(Some(version));
            }
        }
        if let Some(current) = &current
            && !options
                .iter()
                .any(|value| value.as_deref() == Some(current.as_str()))
        {
            options.push(Some(current.clone()));
        }
        self.game_version_options = options;
    }

    fn apply_provider_options(&mut self, options: ProviderOptions) {
        self.categories = std::iter::once(None)
            .chain(options.categories.into_iter().map(Some))
            .collect();
        if let Some(selected) = &self.category
            && !self
                .categories
                .iter()
                .any(|item| item.as_ref().is_some_and(|c| &c.id == selected))
        {
            self.category = None;
        }
        if self.kind == ContentType::Mod {
            let mut loaders: Vec<Option<LoaderTag>> = vec![None];
            for loader in options.loaders {
                if !loaders
                    .iter()
                    .flatten()
                    .any(|existing| existing.id == loader.id)
                {
                    loaders.push(Some(loader));
                }
            }
            if let Some(current) = &self.loader
                && !loaders
                    .iter()
                    .flatten()
                    .any(|existing| existing.id == *current)
            {
                loaders.push(Some(LoaderTag::new(current.clone(), current.clone())));
            }
            self.loader_options = loaders;
        }
        self.sort_options = options.sorts;
        if !self
            .sort_options
            .iter()
            .any(|option| option.id == self.sort)
        {
            self.sort = self
                .sort_options
                .first()
                .map(|option| option.id.clone())
                .unwrap_or_default();
        }
    }

    fn handle_search_loaded(
        &mut self,
        generation: u64,
        result: Result<SearchPage, String>,
        append: bool,
    ) {
        if generation != self.search_gen {
            return;
        }
        if append {
            self.loading_more = false;
            match result {
                Ok(page) => {
                    let new_items = page.items;
                    let received = new_items.len();
                    if let Some(total) = page.total {
                        self.total = Some(total);
                    }
                    let entries = new_items
                        .iter()
                        .map(|summary| content_list_entry(summary, self.kind))
                        .collect();
                    self.results.extend(new_items);
                    self.has_more = page_has_more(self.total, self.results.len(), received);
                    let _ = self
                        .list
                        .sender()
                        .send(ContentListMsg::AppendItems(entries));
                }
                Err(err) => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("加载更多失败：{err}"));
                }
            }
            return;
        }
        match result {
            Ok(page) if page.items.is_empty() => {
                self.search_state = SearchState::Empty;
                self.results.clear();
                self.total = page.total;
                self.has_more = false;
                let _ = self
                    .list
                    .sender()
                    .send(ContentListMsg::SetItems(Vec::new()));
            }
            Ok(page) => {
                let received = page.items.len();
                self.search_state = SearchState::Ready;
                self.results = page.items;
                self.total = page.total;
                self.has_more = page_has_more(self.total, self.results.len(), received);
                let entries = self
                    .results
                    .iter()
                    .map(|summary| content_list_entry(summary, self.kind))
                    .collect();
                let _ = self.list.sender().send(ContentListMsg::SetItems(entries));
            }
            Err(err) => {
                self.search_state = SearchState::Failed(err);
                self.results.clear();
                self.total = None;
                self.has_more = false;
                let _ = self
                    .list
                    .sender()
                    .send(ContentListMsg::SetItems(Vec::new()));
            }
        }
    }

    pub(super) fn error_text(&self) -> &str {
        match &self.search_state {
            SearchState::Failed(err) => err,
            _ => "",
        }
    }

    pub(super) fn results_title(&self) -> String {
        if self.results.is_empty() {
            return String::new();
        }
        match self.total {
            Some(total) => format!("搜索结果（{total}）"),
            None => "搜索结果".to_string(),
        }
    }

    pub(super) fn provider_labels(&self) -> Vec<String> {
        self.provider_ids
            .iter()
            .map(|id| id.display_name().to_string())
            .collect()
    }

    pub(super) fn provider_selected(&self) -> u32 {
        if self.provider_ids.is_empty() {
            return u32::MAX;
        }
        self.provider_ids
            .iter()
            .position(|id| *id == self.provider)
            .unwrap_or(0) as u32
    }

    pub(super) fn game_version_labels(&self) -> Vec<String> {
        self.game_version_options
            .iter()
            .map(|value| game_version_label(value.as_deref()))
            .collect()
    }

    pub(super) fn game_version_selected(&self) -> u32 {
        if self.game_version_options.is_empty() {
            return u32::MAX;
        }
        self.game_version_options
            .iter()
            .position(|value| *value == self.game_version)
            .unwrap_or(0) as u32
    }

    pub(super) fn category_labels(&self) -> Vec<String> {
        self.categories
            .iter()
            .map(|category| {
                category
                    .as_ref()
                    .map(|category| category.name.clone())
                    .unwrap_or_else(|| "全部".to_string())
            })
            .collect()
    }

    pub(super) fn category_selected(&self) -> u32 {
        if self.categories.is_empty() {
            return u32::MAX;
        }
        self.categories
            .iter()
            .position(|category| {
                category
                    .as_ref()
                    .is_some_and(|category| Some(&category.id) == self.category.as_ref())
            })
            .unwrap_or(0) as u32
    }

    pub(super) fn loader_labels(&self) -> Vec<String> {
        self.loader_options
            .iter()
            .map(|loader| loader_label(loader.as_ref()))
            .collect()
    }

    pub(super) fn loader_selected(&self) -> u32 {
        if self.loader_options.is_empty() {
            return u32::MAX;
        }
        self.loader_options
            .iter()
            .position(|loader| {
                loader
                    .as_ref()
                    .is_some_and(|tag| Some(&tag.id) == self.loader.as_ref())
            })
            .unwrap_or(0) as u32
    }

    pub(super) fn sort_labels(&self) -> Vec<String> {
        self.sort_options
            .iter()
            .map(|option| option.name.clone())
            .collect()
    }

    pub(super) fn sort_selected(&self) -> u32 {
        if self.sort_options.is_empty() {
            return u32::MAX;
        }
        self.sort_options
            .iter()
            .position(|option| option.id == self.sort)
            .unwrap_or(0) as u32
    }

    pub(super) fn load_provider_options(&mut self, sender: &ComponentSender<Self>) {
        self.options_gen += 1;
        let generation = self.options_gen;
        let provider_id = self.provider;
        let kind = self.kind;
        let providers = Arc::clone(&self.providers);
        sender.oneshot_command(async move {
            let result = providers
                .options(provider_id, kind)
                .await
                .map_err(|err| format!("{err:#}"));
            ContentCmd::Search(SearchCmd::ProviderOptions {
                generation,
                provider: provider_id,
                result,
            })
        });
    }

    pub(super) fn load_game_versions(&self, sender: &ComponentSender<Self>) {
        let source = self.source.clone();
        sender.oneshot_command(async move {
            let result = source
                .fetch_version_manifest()
                .await
                .map(|manifest| {
                    manifest
                        .versions
                        .into_iter()
                        .map(|entry| entry.id)
                        .collect()
                })
                .map_err(|err| format!("{err:#}"));
            ContentCmd::Search(SearchCmd::GameVersions(result))
        });
    }

    fn search_query(&self, offset: u32) -> SearchQuery {
        SearchQuery {
            text: self.text.trim().to_string(),
            kind: self.kind,
            game_version: self.game_version.clone(),
            loader: if self.kind == ContentType::Mod {
                self.loader.clone()
            } else {
                None
            },
            category: self.category.clone(),
            sort: self.sort.clone(),
            offset,
            limit: SEARCH_LIMIT,
        }
    }

    /// 清空当前搜索结果并作废在途请求；选项加载期间旧平台的结果不能再被点击。
    fn reset_search(&mut self) {
        self.search_gen += 1;
        self.search_state = SearchState::Loading;
        self.results.clear();
        self.total = None;
        self.has_more = false;
        self.loading_more = false;
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetItems(Vec::new()));
    }

    fn start_search(&mut self, sender: &ComponentSender<Self>) {
        self.reset_search();
        let generation = self.search_gen;
        let provider_id = self.provider;
        let query = self.search_query(0);
        let providers = Arc::clone(&self.providers);
        sender.oneshot_command(async move {
            let result = providers
                .search(provider_id, &query)
                .await
                .map_err(|err| format!("{err:#}"));
            ContentCmd::Search(SearchCmd::SearchPage {
                generation,
                result,
                append: false,
            })
        });
    }

    fn load_more(&mut self, sender: &ComponentSender<Self>) {
        if !matches!(self.search_state, SearchState::Ready) || self.loading_more || !self.has_more {
            return;
        }
        self.loading_more = true;
        let generation = self.search_gen;
        let provider_id = self.provider;
        let query = self.search_query(self.results.len() as u32);
        let providers = Arc::clone(&self.providers);
        sender.oneshot_command(async move {
            let result = providers
                .search(provider_id, &query)
                .await
                .map_err(|err| format!("{err:#}"));
            ContentCmd::Search(SearchCmd::SearchPage {
                generation,
                result,
                append: true,
            })
        });
    }
}

/// `DropDown` 当前显示的标签；用于 `#[track]` 比较是否需要重建 `StringList`。
pub(super) fn dropdown_labels(dropdown: &gtk::DropDown) -> Vec<String> {
    let Some(model) = dropdown.model() else {
        return Vec::new();
    };
    let Ok(list) = model.downcast::<gtk::StringList>() else {
        return Vec::new();
    };
    (0..list.n_items())
        .map(|index| {
            list.string(index)
                .map(|value| value.to_string())
                .unwrap_or_default()
        })
        .collect()
}

pub(super) fn string_list(labels: &[String]) -> gtk::StringList {
    let values: Vec<&str> = labels.iter().map(String::as_str).collect();
    gtk::StringList::new(&values)
}

pub(super) fn enable_dropdown_search(dropdown: &gtk::DropDown) {
    let expression = gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        None::<gtk::Expression>,
        "string",
    );
    dropdown.set_expression(Some(expression));
    dropdown.set_enable_search(true);
}

fn page_has_more(total: Option<u64>, loaded: usize, received: usize) -> bool {
    if received == 0 {
        return false;
    }
    match total {
        Some(total) => (loaded as u64) < total,
        None => received >= SEARCH_LIMIT as usize,
    }
}

pub(super) fn game_version_label(version: Option<&str>) -> String {
    version.unwrap_or("全部").to_string()
}

pub(super) fn loader_label(loader: Option<&LoaderTag>) -> String {
    loader
        .map(|loader| loader.name.clone())
        .unwrap_or_else(|| "全部".to_string())
}

fn ordered_loaders(summary: &ProjectSummary, kind: ContentType) -> Vec<&LoaderTag> {
    let mainstream: &[&str] = match kind {
        ContentType::Mod => &["fabric", "forge", "neoforge"],
        ContentType::ShaderPack => &["iris", "optifine"],
        ContentType::ResourcePack => &[],
    };
    let mut ordered: Vec<&LoaderTag> = mainstream
        .iter()
        .filter_map(|id| summary.loaders.iter().find(|loader| loader.id == *id))
        .collect();
    let mut others: Vec<&LoaderTag> = summary
        .loaders
        .iter()
        .filter(|loader| !ordered.iter().any(|picked| picked.id == loader.id))
        .collect();
    others.sort_by(|left, right| left.id.cmp(&right.id));
    others.dedup_by(|left, right| left.id == right.id);
    ordered.extend(others);
    ordered
}

fn content_list_entry(summary: &ProjectSummary, kind: ContentType) -> ContentListEntry {
    let loaders = ordered_loaders(summary, kind);
    let title_suffix = (!summary.categories.is_empty()).then(|| {
        summary
            .categories
            .iter()
            .map(|category| category.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    });
    let item = ContentListItem {
        title: summary.name.clone(),
        title_suffix,
        description: summary.description.clone(),
        badges: loaders.iter().map(|loader| loader.name.clone()).collect(),
        disabled: false,
        tooltip: None,
        icon_name: super::content_icon_name(kind),
        icon_url: summary.icon_url.clone(),
    };
    ContentListEntry {
        item,
        icon: None,
        icon_digest: 0,
    }
}

#[cfg(test)]
mod tests {
    use dmcl_content::{Category, LoaderTag, ProjectRef};

    use super::*;

    #[test]
    fn summary_maps_to_shared_list_item() {
        let summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            slug: "sodium".to_string(),
            page_url: String::new(),
            name: "Sodium".to_string(),
            description: "Faster rendering".to_string(),
            categories: vec![
                Category::new("optimization", "优化"),
                Category::new("library", "前置库"),
            ],
            loaders: vec![
                LoaderTag::new("quilt", "Quilt"),
                LoaderTag::new("paper", "Paper"),
                LoaderTag::new("neoforge", "NeoForge"),
                LoaderTag::new("fabric", "Fabric"),
            ],
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        };

        let entry = content_list_entry(&summary, ContentType::Mod);
        assert_eq!(entry.item.title, "Sodium");
        assert_eq!(entry.item.title_suffix.as_deref(), Some("优化 / 前置库"));
        assert_eq!(entry.item.description, "Faster rendering");
        assert_eq!(entry.item.badges, ["Fabric", "NeoForge", "Paper", "Quilt"]);
        assert!(!entry.item.disabled);
    }
}
