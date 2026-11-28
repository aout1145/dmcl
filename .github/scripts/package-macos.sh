#!/usr/bin/env bash
# 把 GTK4 版 Dacite 打成自包含的 Dacite.app（在 macOS + Homebrew 环境里运行）。
#
# 依赖：brew install pkgconf gtk4 libadwaita adwaita-icon-theme gsettings-desktop-schemas dylibbundler
set -euo pipefail

root="$(pwd)"
app="$root/dist/Dacite.app"
res="$app/Contents/Resources"
frameworks="$app/Contents/Frameworks"
zipfile="$root/dist/dacite-gtk4-macos.zip"
version="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"

rm -rf "$app" "$zipfile"
mkdir -p "$app/Contents/MacOS" "$frameworks" "$res/share" "$res/lib" "$root/dist"

cp target/release/dacite "$app/Contents/MacOS/dacite-bin"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Dacite</string>
  <key>CFBundleDisplayName</key><string>Dacite</string>
  <key>CFBundleIdentifier</key><string>dev.dmcl.launcher</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>dacite</string>
  <key>CFBundleIconFile</key><string>AppIcon.icns</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
</dict>
</plist>
EOF

# 应用图标：从 assets/icon.svg 生成 AppIcon.icns（项目里只保留这一份 logo）。
iconset="$root/target/AppIcon.iconset"
rm -rf "$iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  rsvg-convert -w "$size" -h "$size" assets/icon.svg -o "$iconset/icon_${size}x${size}.png"
  rsvg-convert -w "$((size * 2))" -h "$((size * 2))" assets/icon.svg \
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
cp assets/icon.svg "$res/share/icons/hicolor/scalable/apps/io.github.aout1145.DMCL.svg"
for prefix in "$gtk_prefix" "$adw_prefix"; do
  for dir in gtk-4.0 libadwaita-1 icons; do
    if [ -d "$prefix/share/$dir" ]; then
      mkdir -p "$res/share/$dir"
      cp -R "$prefix/share/$dir/." "$res/share/$dir/"
    fi
  done
done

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
  -x "$app/Contents/MacOS/dacite-bin" \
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

# 启动脚本：设置 GTK 的运行时路径并默认启动 GUI。
cat > "$app/Contents/MacOS/dacite" <<'EOF'
#!/bin/bash
set -e
dir="$(cd "$(dirname "$0")" && pwd)"
res="$dir/../Resources"
export GTK_DATA_PREFIX="$res"
export GTK_EXE_PREFIX="$res"
export XDG_DATA_DIRS="$res/share:/usr/local/share:/usr/share"
export GSETTINGS_SCHEMA_DIR="$res/share/glib-2.0/schemas"
if [ -f "$res/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache" ]; then
  export GDK_PIXBUF_MODULE_FILE="$res/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
fi
if [ -d "$res/lib/gio/modules" ]; then
  export GIO_MODULE_DIR="$res/lib/gio/modules"
fi
export DYLD_FALLBACK_LIBRARY_PATH="$dir/../Frameworks:${DYLD_FALLBACK_LIBRARY_PATH:-}"
cd "$res"
exec "$dir/dacite-bin" gui "$@"
EOF
chmod +x "$app/Contents/MacOS/dacite"

# Ad-hoc 签名；没有开发者证书时至少让 Gatekeeper 少拦一层。
codesign --force --deep --sign - "$app"

ditto -c -k --keepParent "$app" "$zipfile"
echo "已生成 $zipfile"
