#!/usr/bin/env bash
# 把 GTK4 版 Dacite 打成自包含的 AppImage。
#
# 依赖（Ubuntu）：libgtk-4-dev libadwaita-1-dev libgtk-4-bin libglib2.0-bin
#                 libgdk-pixbuf-2.0-0 adwaita-icon-theme gsettings-desktop-schemas
#                 pkg-config patchelf squashfs-tools desktop-file-utils librsvg2-bin
set -euo pipefail

root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
appdir="$work/AppDir"
tools="$work/tools"
output="$root/dist/dacite-gtk4-linux.AppImage"

rm -rf "$output"
mkdir -p "$appdir/usr/bin" "$tools" "$root/dist"

cp target/release/dacite "$appdir/usr/bin/dacite"

# 桌面文件与图标名都用应用 ID，Wayland 下窗口图标靠它和桌面文件对应。
cat > "$appdir/io.github.aout1145.DMCL.desktop" <<'EOF'
[Desktop Entry]
Name=Dacite
Comment=Minecraft Launcher
Exec=dacite
Icon=io.github.aout1145.DMCL
Type=Application
Categories=Game;
Terminal=false
EOF

# 图标直接用项目 logo（assets/icon.svg 是唯一源文件）。
# appimagetool 要按桌面文件里的 Icon= 在 AppDir 顶层找 PNG 来生成 .DirIcon，
# 所以额外渲染一张 256×256 的 PNG，SVG 仍装进图标主题供 GTK 缩放使用。
cp assets/icon.svg "$appdir/io.github.aout1145.DMCL.svg"
rsvg-convert -w 256 -h 256 assets/icon.svg -o "$appdir/io.github.aout1145.DMCL.png"

# 符号图标来自 Adwaita 图标主题，一起打进 AppDir。
if [ -d /usr/share/icons/Adwaita ]; then
  mkdir -p "$appdir/usr/share/icons"
  cp -R /usr/share/icons/Adwaita "$appdir/usr/share/icons/"
fi

curl -fsSL -o "$tools/linuxdeploy" \
  https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
curl -fsSL -o "$tools/linuxdeploy-plugin-gtk" \
  https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh
curl -fsSL -o "$tools/appimagetool" \
  https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x "$tools/linuxdeploy" "$tools/linuxdeploy-plugin-gtk" "$tools/appimagetool"

export APPIMAGE_EXTRACT_AND_RUN=1
export DEPLOY_GTK_VERSION=4
export PATH="$tools:$PATH"
export ARCH=x86_64

"$tools/linuxdeploy" --appdir "$appdir" \
  --plugin gtk \
  --desktop-file "$appdir/io.github.aout1145.DMCL.desktop" \
  --icon-file "$appdir/io.github.aout1145.DMCL.svg"

"$tools/appimagetool" "$appdir" "$output"

echo "已生成 $output"
