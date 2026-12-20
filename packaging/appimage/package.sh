#!/usr/bin/env bash
# 把 GTK4 版 Dacite 打成自包含的 AppImage。
#
# 只列打包这一步需要的依赖（Ubuntu）；构建 dmcl 本身的 GTK4 / libadwaita 开发包
# 属于构建依赖，不在这里：
#   libgtk-4-bin libglib2.0-bin libgdk-pixbuf-2.0-0 pkg-config
#   adwaita-icon-theme gsettings-desktop-schemas
#   patchelf squashfs-tools librsvg2-bin desktop-file-utils
#
# 目标架构默认跟随本机，也可用 ARCH=... 指定；只支持 x86_64 与 aarch64。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
appdir="$work/AppDir"
tools="$work/tools"
base_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)"
version="${DMCL_PACKAGE_VERSION:-$base_version}"

linuxdeploy_version=1-alpha-20251107-1
appimagetool_version=1.9.1
gtk_plugin_commit=7a3fbc31a9e5075073ff8790f26effbac5f84453

case "${ARCH:-$(uname -m)}" in
  x86_64|amd64) appimage_arch=x86_64 ;;
  aarch64|arm64) appimage_arch=aarch64 ;;
  *)
    echo "只支持 x86_64 与 aarch64，当前为：${ARCH:-$(uname -m)}" >&2
    exit 1
    ;;
esac
export ARCH="$appimage_arch"
output="$root/dist/Dacite-$version-linux-$appimage_arch.AppImage"

rm -rf "$output"
mkdir -p "$tools" "$root/dist"

install -Dm755 "$root/target/release/dacite" "$appdir/usr/bin/dacite"

# 图标由 assets/icon.svg 渲染成各尺寸位图，文件名必须与桌面项的 Icon= 一致，
# linuxdeploy 会按尺寸装进 hicolor 主题；SVG 另给一份供 GTK 缩放。
for size in 16 32 48 64 128 256; do
  mkdir -p "$work/icons/$size"
  rsvg-convert -w "$size" -h "$size" "$root/assets/icon.svg" \
    -o "$work/icons/$size/io.github.aout1145.DMCL.png"
done

# AppStream 元数据；缺了这个文件 appimagetool 会警告，桌面环境也靠它显示信息。
mkdir -p "$appdir/usr/share/metainfo"
cp "$here/io.github.aout1145.DMCL.appdata.xml" "$appdir/usr/share/metainfo/"

# 符号图标来自 Adwaita 图标主题，一起打进 AppDir。
if [ -d /usr/share/icons/Adwaita ]; then
  mkdir -p "$appdir/usr/share/icons"
  cp -R /usr/share/icons/Adwaita "$appdir/usr/share/icons/"
fi

curl -fsSL --retry 3 -o "$tools/linuxdeploy" \
  "https://github.com/linuxdeploy/linuxdeploy/releases/download/$linuxdeploy_version/linuxdeploy-$appimage_arch.AppImage"
curl -fsSL --retry 3 -o "$tools/linuxdeploy-plugin-gtk" \
  "https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/$gtk_plugin_commit/linuxdeploy-plugin-gtk.sh"
curl -fsSL --retry 3 -o "$tools/appimagetool" \
  "https://github.com/AppImage/appimagetool/releases/download/$appimagetool_version/appimagetool-$appimage_arch.AppImage"
chmod +x "$tools/linuxdeploy" "$tools/linuxdeploy-plugin-gtk" "$tools/appimagetool"

export APPIMAGE_EXTRACT_AND_RUN=1
export DEPLOY_GTK_VERSION=4
export PATH="$tools:$PATH"

icon_args=()
for size in 16 32 48 64 128 256; do
  icon_args+=(--icon-file "$work/icons/$size/io.github.aout1145.DMCL.png")
done
icon_args+=(--icon-file "$root/assets/icon.svg")

"$tools/linuxdeploy" --appdir "$appdir" \
  --plugin gtk \
  --desktop-file "$here/io.github.aout1145.DMCL.desktop" \
  "${icon_args[@]}"

# 光标保留：桌面环境的指针风格依赖 Xcursor 主题。只去掉文档和运行时用不到的
# GIR 类型库。
rm -rf "$appdir/usr/share/doc" \
       "$appdir/usr/lib/girepository-1.0"

# appimagetool 只按 Icon= 在 AppDir 顶层找 PNG/XPM 生成 .DirIcon；linuxdeploy 在
# 顶层建的是 SVG 链接，所以补一张真实 PNG。
cp "$work/icons/256/io.github.aout1145.DMCL.png" "$appdir/"

"$tools/appimagetool" "$appdir" "$output"

echo "已生成 $output"
