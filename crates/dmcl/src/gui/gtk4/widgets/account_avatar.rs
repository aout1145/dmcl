//! 账户头像：以方形显示离线账户的原版默认皮肤或微软账户的真实皮肤头像。
//!
//! 微软账户按 UUID 从 Mojang 获取皮肤，在后台裁出头部正面并叠加帽子层；取到的头像在
//! 进程内按 LRU 缓存。加载前与加载失败时都显示按 UUID 选的离线默认皮肤。

use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex};

use dmcl_account::{DefaultSkin, fetch_skin, offline_uuid};
use lru::LruCache;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, gdk_pixbuf, gio, glib};

use crate::config::AccountConfig;

const ALEX: &[u8] = include_bytes!("../assets/avatars/alex.png");
const ARI: &[u8] = include_bytes!("../assets/avatars/ari.png");
const EFE: &[u8] = include_bytes!("../assets/avatars/efe.png");
const KAI: &[u8] = include_bytes!("../assets/avatars/kai.png");
const MAKENA: &[u8] = include_bytes!("../assets/avatars/makena.png");
const NOOR: &[u8] = include_bytes!("../assets/avatars/noor.png");
const STEVE: &[u8] = include_bytes!("../assets/avatars/steve.png");
const SUNNY: &[u8] = include_bytes!("../assets/avatars/sunny.png");
const ZURI: &[u8] = include_bytes!("../assets/avatars/zuri.png");

/// 皮肤图里头部正面的基础层与帽子层区域。
const FACE_X: i32 = 8;
const FACE_Y: i32 = 8;
const HAT_X: i32 = 40;
const HAT_Y: i32 = 8;
const FACE_SIZE: i32 = 8;
/// 头像放大后的边长；按最近邻放大保持像素边缘清楚。
const AVATAR_PIXELS: i32 = 128;

/// 头像缓存保留的纹理数量上限。
const AVATAR_CACHE_CAPACITY: usize = 64;

static AVATAR_CACHE: LazyLock<Mutex<LruCache<String, gdk::Texture>>> = LazyLock::new(|| {
    Mutex::new(LruCache::new(
        NonZeroUsize::new(AVATAR_CACHE_CAPACITY).expect("头像缓存容量至少为 1"),
    ))
});

/// 账户头像控件：直接作为行前缀显示方形皮肤头像。
pub(crate) struct AccountAvatar {
    image: gtk::Image,
}

impl AccountAvatar {
    pub(crate) fn new(size: i32) -> Self {
        let image = gtk::Image::builder()
            .pixel_size(size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        Self { image }
    }

    pub(crate) fn widget(&self) -> &gtk::Image {
        &self.image
    }

    /// 加载结束：有纹理就替换成真实头像，失败时保持已经显示的离线占位。
    pub(crate) fn show_loaded(&self, texture: Option<gdk::Texture>) {
        if let Some(texture) = texture {
            self.show_texture(&texture);
        }
    }

    fn show_texture(&self, texture: &gdk::Texture) {
        self.image.set_paintable(Some(texture));
    }
}

/// 初始化一个账户的头像：离线账户立即显示原版默认皮肤；微软账户命中缓存立即显示，
/// 否则先显示该 UUID 对应的离线默认皮肤，再在后台拉取真实皮肤并通过 `message` 发回。
pub(crate) fn start_account_avatar<M: Send + 'static>(
    account: &AccountConfig,
    avatar: &AccountAvatar,
    input: relm4::Sender<M>,
    message: impl FnOnce(Option<gdk::Texture>) -> M + 'static,
) {
    match account {
        AccountConfig::Offline { username } => {
            let texture = default_skin_texture(&offline_uuid(username));
            avatar.show_texture(&texture);
        }
        AccountConfig::Microsoft { uuid, .. } => {
            if let Some(texture) = cached_avatar(uuid) {
                avatar.show_texture(&texture);
            } else {
                // 加载前先显示离线默认占位，真实皮肤到了再替换。
                let placeholder = default_skin_texture(uuid);
                avatar.show_texture(&placeholder);
                spawn_microsoft_avatar(uuid.clone(), input, message);
            }
        }
    }
}

fn default_skin_bytes(skin: DefaultSkin) -> &'static [u8] {
    match skin {
        DefaultSkin::Alex => ALEX,
        DefaultSkin::Ari => ARI,
        DefaultSkin::Efe => EFE,
        DefaultSkin::Kai => KAI,
        DefaultSkin::Makena => MAKENA,
        DefaultSkin::Noor => NOOR,
        DefaultSkin::Steve => STEVE,
        DefaultSkin::Sunny => SUNNY,
        DefaultSkin::Zuri => ZURI,
    }
}

/// 按 UUID 选原版默认皮肤并解码成纹理；UUID 无效时回退 Alex。只能在 GTK 主线程调用。
fn default_skin_texture(uuid: &str) -> gdk::Texture {
    let skin = DefaultSkin::for_uuid(uuid).unwrap_or(DefaultSkin::Alex);
    gdk::Texture::from_bytes(&glib::Bytes::from_static(default_skin_bytes(skin)))
        .expect("内置默认皮肤头像必须能解码")
}

fn cache_key(uuid: &str) -> String {
    uuid.chars()
        .filter(|ch| *ch != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn cached_avatar(uuid: &str) -> Option<gdk::Texture> {
    AVATAR_CACHE
        .lock()
        .expect("头像缓存锁中毒")
        .get(&cache_key(uuid))
        .cloned()
}

fn insert_cached_avatar(uuid: &str, texture: &gdk::Texture) {
    AVATAR_CACHE
        .lock()
        .expect("头像缓存锁中毒")
        .put(cache_key(uuid), texture.clone());
}

fn spawn_microsoft_avatar<M: Send + 'static>(
    uuid: String,
    input: relm4::Sender<M>,
    message: impl FnOnce(Option<gdk::Texture>) -> M + 'static,
) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    relm4::spawn({
        let uuid = uuid.clone();
        async move {
            let pixels = match fetch_skin(&uuid).await {
                Ok(skin) => relm4::spawn_blocking(move || crop_face_pixels(skin))
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            let _ = tx.send(pixels);
        }
    });
    relm4::spawn_local(async move {
        let texture = rx.await.ok().flatten().and_then(FacePixels::into_texture);
        if let Some(texture) = &texture {
            insert_cached_avatar(&uuid, texture);
        }
        let _ = input.send(message(texture));
    });
}

/// 裁好的头部像素，交给主线程构造纹理。
struct FacePixels {
    bytes: Vec<u8>,
    width: i32,
    height: i32,
    stride: usize,
}

impl FacePixels {
    fn into_texture(self) -> Option<gdk::Texture> {
        let bytes = glib::Bytes::from_owned(self.bytes);
        let texture = gdk::MemoryTexture::new(
            self.width,
            self.height,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            self.stride,
        );
        Some(texture.upcast())
    }
}

/// 从皮肤 PNG 里裁出头部正面并叠加帽子层；在后台线程里执行。
fn crop_face_pixels(skin: Vec<u8>) -> Option<FacePixels> {
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(skin));
    let pixbuf = gdk_pixbuf::Pixbuf::from_stream(&stream, None::<&gio::Cancellable>).ok()?;
    crop_face_pixbuf(&pixbuf)
}

fn crop_face_pixbuf(pixbuf: &gdk_pixbuf::Pixbuf) -> Option<FacePixels> {
    if pixbuf.width() < HAT_X + FACE_SIZE || pixbuf.height() < HAT_Y + FACE_SIZE {
        return None;
    }

    let mut face = pixbuf
        .new_subpixbuf(FACE_X, FACE_Y, FACE_SIZE, FACE_SIZE)
        .copy()?;
    if !face.has_alpha() {
        face = face.add_alpha(false, 0, 0, 0).ok()?;
    }
    let mut hat = pixbuf.new_subpixbuf(HAT_X, HAT_Y, FACE_SIZE, FACE_SIZE);
    if !hat.has_alpha() {
        hat = hat.add_alpha(false, 0, 0, 0).ok()?;
    }
    hat.composite(
        &face,
        0,
        0,
        FACE_SIZE,
        FACE_SIZE,
        0.0,
        0.0,
        1.0,
        1.0,
        gdk_pixbuf::InterpType::Nearest,
        255,
    );

    let avatar = face.scale_simple(
        AVATAR_PIXELS,
        AVATAR_PIXELS,
        gdk_pixbuf::InterpType::Nearest,
    )?;
    if avatar.n_channels() != 4 {
        return None;
    }
    let stride = usize::try_from(avatar.rowstride()).ok()?;
    let pixels = avatar.pixel_bytes()?;
    Some(FacePixels {
        bytes: pixels.to_vec(),
        width: AVATAR_PIXELS,
        height: AVATAR_PIXELS,
        stride,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use relm4::gtk::gdk_pixbuf::Colorspace;

    fn skin_pixbuf(width: i32, height: i32, front: [u8; 4], hat: [u8; 4]) -> gdk_pixbuf::Pixbuf {
        let mut bytes = vec![0u8; (width * height * 4) as usize];
        let mut put = |x: i32, y: i32, pixel: [u8; 4]| {
            let offset = ((y * width + x) * 4) as usize;
            bytes[offset..offset + 4].copy_from_slice(&pixel);
        };
        for y in 0..FACE_SIZE {
            for x in 0..FACE_SIZE {
                put(FACE_X + x, FACE_Y + y, front);
                put(HAT_X + x, HAT_Y + y, hat);
            }
        }
        gdk_pixbuf::Pixbuf::from_bytes(
            &glib::Bytes::from_owned(bytes),
            Colorspace::Rgb,
            true,
            8,
            width,
            height,
            width * 4,
        )
    }

    fn pixel(cropped: &FacePixels, x: usize, y: usize) -> [u8; 4] {
        let offset = y * cropped.stride + x * 4;
        let slice = &cropped.bytes[offset..offset + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }

    #[test]
    fn crop_takes_the_face_and_composites_the_hat_layer() {
        let skin = skin_pixbuf(64, 64, [10, 20, 30, 255], [0, 0, 0, 0]);
        let cropped = crop_face_pixbuf(&skin).unwrap();
        assert_eq!((cropped.width, cropped.height), (128, 128));
        assert_eq!(pixel(&cropped, 64, 64), [10, 20, 30, 255]);
        assert_eq!(pixel(&cropped, 0, 0), [10, 20, 30, 255]);
    }

    #[test]
    fn hat_layer_overrides_face_pixels() {
        let skin = skin_pixbuf(64, 64, [10, 20, 30, 255], [200, 100, 50, 255]);
        let cropped = crop_face_pixbuf(&skin).unwrap();
        assert_eq!(pixel(&cropped, 64, 64), [200, 100, 50, 255]);
    }

    #[test]
    fn tiny_or_invalid_images_are_rejected() {
        let small = gdk_pixbuf::Pixbuf::new(Colorspace::Rgb, true, 8, 8, 8).unwrap();
        assert!(crop_face_pixbuf(&small).is_none());
        assert!(crop_face_pixels(vec![0; 8]).is_none());
    }
}
