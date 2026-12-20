#!/usr/bin/env bash
# 把 GTK4 版 Dacite 打成 Dacite.app 并压缩成 zip（需 macOS + Homebrew）。
#
# 依赖：brew install pkgconf gtk4 libadwaita adwaita-icon-theme \
#         gsettings-desktop-schemas dylibbundler librsvg
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
dist="$root/dist"
app="$dist/Dacite.app"
contents="$app/Contents"
res="$contents/Resources"
frameworks="$contents/Frameworks"
base_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)"
version="${DMCL_PACKAGE_VERSION:-$base_version}"
# 与其它平台的包统一用 Rust 的架构名，别混进 macOS 自己的 arm64。
case "$(uname -m)" in
  x86_64) mac_arch=x86_64 ;;
  arm64|aarch64) mac_arch=aarch64 ;;
  *)
    echo "不支持的架构：$(uname -m)" >&2
    exit 1
    ;;
esac
zipfile="$dist/Dacite-$version-macos-$mac_arch.zip"

for tool in rsvg-convert iconutil dylibbundler codesign ditto; do
  if ! command -v "$tool" >/dev/null; then
    echo "缺少 $tool，请先安装打包依赖" >&2
    exit 1
  fi
done

rm -rf "$app" "$zipfile"
mkdir -p "$contents/MacOS" "$frameworks" "$res/share" "$res/lib" "$dist"

# 真正的二进制放在 dacite-bin，dacite 是设置好 GTK 运行时路径的启动器。
cp "$root/target/release/dacite" "$contents/MacOS/dacite-bin"
cp "$here/launcher.sh" "$contents/MacOS/dacite"
chmod +x "$contents/MacOS/dacite"
cp "$root/LICENSE" "$res/LICENSE"

sed "s/@VERSION@/$base_version/g" "$here/Info.plist" > "$contents/Info.plist"

# 应用图标：从 assets/icon.svg 生成 AppIcon.icns（项目里只保留这一份 logo）。
# icon.svg 按 Linux / Windows 的观感做成近乎满版，而 macOS 要求主体缩在画布的
# 824/1024 安全区内，所以渲染 .icns 时把内容缩回 0.84，避免在 Dock 里比别的应用大。
iconset="$root/target/AppIcon.iconset"
icon_svg="$root/target/AppIcon.svg"
rm -rf "$iconset"
mkdir -p "$iconset"
{
  printf '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">\n'
  printf '<g transform="translate(512 512) scale(0.84) translate(-512 -512)">\n'
  sed '1,/<svg[^>]*>/d; /<\/svg>/d' "$root/assets/icon.svg"
  printf '</g>\n</svg>\n'
} > "$icon_svg"
for size in 16 32 128 256 512; do
  rsvg-convert -w "$size" -h "$size" "$icon_svg" \
    -o "$iconset/icon_${size}x${size}.png"
  rsvg-convert -w "$((size * 2))" -h "$((size * 2))" "$icon_svg" \
    -o "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$res/AppIcon.icns"

gtk_prefix="$(brew --prefix gtk4)"
adw_prefix="$(brew --prefix libadwaita)"
glib_prefix="$(brew --prefix glib)"
pixbuf_prefix="$(brew --prefix gdk-pixbuf)"
icons_prefix="$(brew --prefix adwaita-icon-theme)"
gsettings_prefix="$(brew --prefix gsettings-desktop-schemas)"

# Homebrew 的模块目录不一定在 opt/<formula> 下，优先问 pkg-config。
pkg_var() {
  pkg-config --variable="$1" "$2" 2>/dev/null || true
}

pixbuf_moduledir="$(pkg_var gdk_pixbuf_moduledir gdk-pixbuf-2.0)"
if [ -z "$pixbuf_moduledir" ] || [ ! -d "$pixbuf_moduledir" ]; then
  pixbuf_moduledir="$pixbuf_prefix/lib/gdk-pixbuf-2.0/2.10.0/loaders"
fi
gio_moduledir="$(pkg_var giomoduledir gio-2.0)"
if [ -z "$gio_moduledir" ] || [ ! -d "$gio_moduledir" ]; then
  gio_moduledir="$glib_prefix/lib/gio/modules"
fi

# 合并 GLib schemas（GTK / libadwaita / glib / gsettings-desktop-schemas 各有一部分）。
mkdir -p "$res/share/glib-2.0/schemas"
for prefix in "$gtk_prefix" "$adw_prefix" "$glib_prefix" "$gsettings_prefix"; do
  if [ -d "$prefix/share/glib-2.0/schemas" ]; then
    cp -R "$prefix/share/glib-2.0/schemas/." "$res/share/glib-2.0/schemas/"
  fi
done
"$glib_prefix/bin/glib-compile-schemas" "$res/share/glib-2.0/schemas"

# 图标主题 / GTK 数据。
mkdir -p "$res/share/icons"
if [ -d "$icons_prefix/share/icons" ]; then
  cp -R "$icons_prefix/share/icons/." "$res/share/icons/"
fi
mkdir -p "$res/share/icons/hicolor/scalable/apps"
cp "$root/assets/icon.svg" "$res/share/icons/hicolor/scalable/apps/io.github.aout1145.DMCL.svg"
for prefix in "$gtk_prefix" "$adw_prefix"; do
  for dir in gtk-4.0 libadwaita-1 icons; do
    if [ -d "$prefix/share/$dir" ]; then
      mkdir -p "$res/share/$dir"
      cp -R "$prefix/share/$dir/." "$res/share/$dir/"
    fi
  done
done

# 光标用 macOS 系统默认：Adwaita 光标主题有 12 MiB，其中 wait/progress 是动画光标。
rm -rf "$res/share/icons/Adwaita/cursors"
# emoji 数据只给 GTK 的 emoji 选择器与输入补全用，启动器没有入口。
rm -rf "$res/share/gtk-4.0/emoji"

# GTK / libadwaita / GLib 的对话框文案来自 gettext；GTK 在 macOS 上按 bundle 的
# Resources/share/locale 找（gtkquartz.c），所以跟其它 share 数据放在一起。只带中文、
# 只带运行时会用到的领域，不搬整份语言包。
mkdir -p "$res/share/locale/zh_CN/LC_MESSAGES"
for prefix in "$gtk_prefix" "$adw_prefix" "$glib_prefix" "$pixbuf_prefix" "$gsettings_prefix"; do
  for domain in gtk40 libadwaita glib20 gdk-pixbuf gsettings-desktop-schemas; do
    src="$prefix/share/locale/zh_CN/LC_MESSAGES/$domain.mo"
    if [ -f "$src" ]; then
      cp "$src" "$res/share/locale/zh_CN/LC_MESSAGES/"
    fi
  done
done
if [ ! -f "$res/share/locale/zh_CN/LC_MESSAGES/gtk40.mo" ]; then
  echo "没有找到 gtk40.mo，GTK 的界面文案会是英文" >&2
fi

# gdk-pixbuf loaders / GIO modules（Homebrew 不一定都带，缺了就跳过）。
pixbuf_loaders="$res/lib/gdk-pixbuf-2.0/2.10.0/loaders"
if [ -d "$pixbuf_moduledir" ]; then
  mkdir -p "$pixbuf_loaders"
  cp -R "$pixbuf_moduledir/." "$pixbuf_loaders/"
fi
if [ -d "$gio_moduledir" ]; then
  mkdir -p "$res/lib/gio/modules"
  cp -R "$gio_moduledir/." "$res/lib/gio/modules/"
fi

# 主程序和模块依赖的 Homebrew dylib 全部收进 Contents/Frameworks。
dylibbundler -od -b \
  -x "$contents/MacOS/dacite-bin" \
  -d "$frameworks" \
  -p "@executable_path/../Frameworks/"

pixbuf_query="$pixbuf_prefix/bin/gdk-pixbuf-query-loaders"
if [ ! -x "$pixbuf_query" ]; then
  pixbuf_query="$(command -v gdk-pixbuf-query-loaders || true)"
fi

if [ -d "$pixbuf_loaders" ]; then
  if [ -z "$pixbuf_query" ]; then
    echo "找不到 gdk-pixbuf-query-loaders，无法生成 loaders.cache" >&2
    exit 1
  fi
  for so in "$pixbuf_loaders"/*.so; do
    [ -e "$so" ] || continue
    dylibbundler -od -b -x "$so" -d "$frameworks" -p "@loader_path/../../../../../Frameworks/"
  done
  (
    cd "$res"
    GDK_PIXBUF_MODULEDIR="lib/gdk-pixbuf-2.0/2.10.0/loaders" \
      "$pixbuf_query" \
      > "$res/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
  )
  sed -i '' -E 's|"[^"]*/(lib/gdk-pixbuf-2.0/[^"]*)"|"\1"|g' \
    "$res/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
fi

if [ -d "$res/lib/gio/modules" ]; then
  for so in "$res/lib/gio/modules"/*.so; do
    [ -e "$so" ] || continue
    dylibbundler -od -b -x "$so" -d "$frameworks" -p "@loader_path/../../../../Frameworks/"
  done
  gio_query="$glib_prefix/bin/gio-querymodules"
  if [ ! -x "$gio_query" ]; then
    gio_query="$(command -v gio-querymodules || true)"
  fi
  if [ -n "$gio_query" ]; then
    (
      cd "$res/lib/gio/modules"
      "$gio_query" .
    )
  fi
fi

# Ad-hoc 签名。启动器是脚本、bundle 里又嵌了 Frameworks 与模块，所以仍用 --deep：
# 逐个签会漏掉 dylibbundler 之后才复制的文件，而且没有开发者证书时收益有限。
codesign --force --deep --sign - "$app"

ditto -c -k --keepParent "$app" "$zipfile"
echo "已生成 $zipfile"
