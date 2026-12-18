//! 在线图标：全局 URL 缓存、加载解码与共用显示控件。

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;

/// 全局缓存保留的已解码纹理数量上限；超出时淘汰最久未使用的条目。
const ICON_CACHE_CAPACITY: usize = 256;

#[derive(Default)]
struct IconCacheState {
    textures: HashMap<String, gdk::Texture>,
    order: VecDeque<String>,
}

/// 在线图标缓存：URL → 已解码纹理；只缓存成功结果，访问时更新最近使用顺序。
pub(crate) struct IconCacheData {
    state: Mutex<IconCacheState>,
}

/// 全局共享的图标缓存句柄。
pub(crate) type IconCache = Arc<IconCacheData>;

impl IconCacheData {
    fn new() -> Self {
        Self {
            state: Mutex::new(IconCacheState::default()),
        }
    }

    fn get(&self, url: &str) -> Option<gdk::Texture> {
        let mut state = self.state.lock().expect("图标缓存锁中毒");
        let texture = state.textures.get(url).cloned()?;
        if let Some(position) = state.order.iter().position(|key| key == url) {
            state.order.remove(position);
        }
        state.order.push_back(url.to_string());
        Some(texture)
    }

    fn insert(&self, url: &str, texture: gdk::Texture) {
        let mut state = self.state.lock().expect("图标缓存锁中毒");
        if !state.textures.contains_key(url) {
            while state.textures.len() >= ICON_CACHE_CAPACITY {
                let Some(oldest) = state.order.pop_front() else {
                    break;
                };
                state.textures.remove(&oldest);
            }
            state.order.push_back(url.to_string());
        } else if let Some(position) = state.order.iter().position(|key| key == url) {
            state.order.remove(position);
            state.order.push_back(url.to_string());
        }
        state.textures.insert(url.to_string(), texture);
    }
}

/// 全进程共用的在线图标缓存，各页面和详情对话框共享，避免重复下载同一图标。
static ICON_CACHE: OnceLock<IconCache> = OnceLock::new();

pub(crate) fn icon_cache() -> IconCache {
    Arc::clone(ICON_CACHE.get_or_init(|| Arc::new(IconCacheData::new())))
}

fn hash_icon(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// 解码本地图标字节；摘要即使解码失败也返回，用来判断图标有没有变化。
pub(crate) fn decode_texture(bytes: Vec<u8>) -> (u64, Option<gdk::Texture>) {
    let digest = hash_icon(&bytes);
    let texture = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok();
    (digest, texture)
}

async fn download_icon(source: &Source, url: &str) -> Option<Vec<u8>> {
    let response = source.client().get(url).send().await.ok()?;
    let response = response.error_for_status().ok()?;
    let bytes = response.bytes().await.ok()?;
    Some(bytes.to_vec())
}

async fn decode_online_icon(bytes: Vec<u8>) -> Option<gdk::Texture> {
    relm4::spawn_blocking(move || gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok())
        .await
        .ok()
        .flatten()
}

/// 按 URL 取在线图标，命中缓存时直接返回已解码纹理；失败不写入缓存。
pub(crate) async fn load_icon(
    source: &Source,
    cache: &IconCache,
    url: &str,
) -> Option<gdk::Texture> {
    if let Some(texture) = cache.get(url) {
        return Some(texture);
    }
    let bytes = download_icon(source, url).await?;
    let texture = decode_online_icon(bytes).await?;
    cache.insert(url, texture.clone());
    Some(texture)
}

/// 后台加载在线图标并把结果回调给界面。
pub(crate) fn spawn_icon_load(
    source: Source,
    icons: IconCache,
    url: String,
    on_loaded: impl FnOnce(Option<gdk::Texture>) + Send + 'static,
) {
    relm4::spawn(async move {
        let icon = load_icon(&source, &icons, &url).await;
        on_loaded(icon);
    });
}

/// 在线图标显示控件：有图标时居中显示图片，否则显示占位图标。
pub(crate) struct OnlineIcon {
    root: gtk::Box,
    clamp: adw::Clamp,
    picture: gtk::Picture,
    fallback: gtk::Image,
}

impl OnlineIcon {
    pub(crate) fn new(
        container_size: i32,
        icon_size: i32,
        fallback_icon: &'static str,
        fallback_pixel_size: i32,
    ) -> Self {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(icon_size)
            .tightening_threshold(icon_size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .visible(false)
            .child(&picture)
            .build();
        let fallback = gtk::Image::builder()
            .icon_name(fallback_icon)
            .pixel_size(fallback_pixel_size)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .build();
        fallback.set_size_request(container_size, container_size);
        fallback.add_css_class("dim-label");

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_size_request(container_size, container_size);
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::Center);
        root.append(&clamp);
        root.append(&fallback);

        Self {
            root,
            clamp,
            picture,
            fallback,
        }
    }

    pub(crate) fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub(crate) fn set_icon(&self, icon: Option<&gdk::Texture>) {
        let has_icon = icon.is_some();
        self.picture.set_paintable(icon);
        self.clamp.set_visible(has_icon);
        self.fallback.set_visible(!has_icon);
    }
}
