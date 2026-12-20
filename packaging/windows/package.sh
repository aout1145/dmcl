#!/usr/bin/env bash
# 把 GTK4 版 dacite.exe 和运行时依赖整理成可分发目录（bin / lib / share 三件套），
# 并压缩成 zip。exe 和它要加载的 DLL 都放 bin/：Windows 只在 exe 所在目录里找依赖，
# 而 GLib 推断安装前缀时会跳过末尾的 bin/，正好落在包根目录。
#
# 依赖（MSYS2 CLANG64 / CLANGARM64）：gtk4 / libadwaita 运行时、glib2 的
# glib-compile-schemas 与 gio-querymodules、gdk-pixbuf 的 gdk-pixbuf-query-loaders，
# 以及压缩用的 zip。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/dist/Dacite"
base_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)"
version="${DMCL_PACKAGE_VERSION:-$base_version}"

# MSYS2 的 x86_64 环境是 CLANG64，aarch64 是 CLANGARM64，运行时分别装在这两个前缀下。
case "$(uname -m)" in
  x86_64|amd64) win_arch=x86_64; msys_root=/clang64 ;;
  aarch64|arm64) win_arch=aarch64; msys_root=/clangarm64 ;;
  *)
    echo "只支持 x86_64 与 aarch64，当前为：$(uname -m)" >&2
    exit 1
    ;;
esac
zipfile="$root/dist/Dacite-$version-windows-$win_arch.zip"

for tool in ldd glib-compile-schemas gdk-pixbuf-query-loaders gio-querymodules zip; do
  if ! command -v "$tool" >/dev/null; then
    echo "缺少 $tool，请检查 MSYS2 环境" >&2
    exit 1
  fi
done

rm -rf "$out" "$zipfile"
mkdir -p "$out/bin" "$out/share" "$out/lib" "$root/dist"

install -m 755 "$root/target/release/dacite.exe" "$out/bin/dacite.exe"
cp "$root/LICENSE" "$out/LICENSE"

# 递归收集 MSYS2 前缀下的运行库（UCRT 属于系统 DLL，不复制）。
declare -A copied=()
collect_dlls() {
  local queue=("$1")
  while ((${#queue[@]} > 0)); do
    local file="${queue[0]}"
    queue=("${queue[@]:1}")
    while IFS= read -r dll; do
      [ -n "$dll" ] || continue
      local name
      name="$(basename "$dll")"
      if [ -z "${copied[$name]:-}" ]; then
        copied[$name]=1
        cp "$dll" "$out/bin/$name"
        queue+=("$dll")
      fi
    done < <(ldd "$file" 2>/dev/null | awk -v p="$msys_root/bin/" '$2 == "=>" && index($3, p) == 1 { print $3 }')
  done
}

collect_dlls "$out/bin/dacite.exe"

if [ "${#copied[@]}" -eq 0 ]; then
  echo "没有收集到任何运行时 DLL，ldd 可能不可用" >&2
  exit 1
fi

# GTK / GLib 运行时数据。
cp -a "$msys_root/share/glib-2.0" "$out/share/"
mkdir -p "$out/share/icons"
# 只带 Adwaita 与 hicolor：窗口图标按应用 ID 从 hicolor 取，AdwaitaLegacy 是
# GTK4 已不用的旧式全彩图标，整套有 7 MiB。
cp -a "$msys_root/share/icons/Adwaita" "$out/share/icons/"
if [ -d "$msys_root/share/icons/hicolor" ]; then
  cp -a "$msys_root/share/icons/hicolor" "$out/share/icons/"
fi
# 光标用 Windows 系统默认（GDK 找不到主题光标时回退到 IDC_*）：Adwaita 的
# wait/progress 是动画光标，整套有 4 MiB 左右。
rm -rf "$out/share/icons/Adwaita/cursors"
mkdir -p "$out/share/icons/hicolor/scalable/apps"
cp "$root/assets/icon.svg" "$out/share/icons/hicolor/scalable/apps/io.github.aout1145.DMCL.svg"
for dir in gtk-4.0 libadwaita-1 themes; do
  if [ -d "$msys_root/share/$dir" ]; then
    cp -a "$msys_root/share/$dir" "$out/share/"
  fi
done
# emoji 数据只给 GTK 的 emoji 选择器与输入补全用，启动器没有入口。
rm -rf "$out/share/gtk-4.0/emoji"

# GTK / libadwaita / GLib 的对话框文案来自 gettext，三者都按运行时安装前缀找
# share/locale，所以跟其它 share 数据放在一起就行。整套语言包有 32 MiB，这里只带
# 中文，并且只带运行时会用到的领域。
mkdir -p "$out/share/locale/zh_CN/LC_MESSAGES"
for domain in gtk40 libadwaita glib20 gdk-pixbuf gsettings-desktop-schemas; do
  src="$msys_root/share/locale/zh_CN/LC_MESSAGES/$domain.mo"
  if [ -f "$src" ]; then
    cp "$src" "$out/share/locale/zh_CN/LC_MESSAGES/"
  fi
done
if [ ! -f "$out/share/locale/zh_CN/LC_MESSAGES/gtk40.mo" ]; then
  echo "没有找到 gtk40.mo，GTK 的界面文案会是英文" >&2
fi

for dir in gdk-pixbuf-2.0 gio gtk-4.0; do
  if [ -d "$msys_root/lib/$dir" ]; then
    mkdir -p "$out/lib/$dir"
    cp -a "$msys_root/lib/$dir/." "$out/lib/$dir/"
  fi
done

# 只需要 PNG/JPEG（模组图标与界面位图）和 SVG（Adwaita 符号图标）三种 loader，
# 其余格式连同开发用的 .dll.a 一起去掉；后面的 query-loaders 会重建缓存。
pixbuf_loaders="$out/lib/gdk-pixbuf-2.0/2.10.0/loaders"
if [ -d "$pixbuf_loaders" ]; then
  rm -f "$pixbuf_loaders"/*.dll.a
  find "$pixbuf_loaders" -maxdepth 1 -type f -name 'libpixbufloader-*.dll' \
    ! -name 'libpixbufloader-png.dll' \
    ! -name 'libpixbufloader-jpeg.dll' -delete
  # MSYS2 的 librsvg loader 叫 pixbufloader_svg.dll，不匹配上面的 find，不会被删。
  if [ ! -f "$pixbuf_loaders/pixbufloader_svg.dll" ]; then
    echo "缺少 gdk-pixbuf 的 SVG loader（pixbufloader_svg.dll）" >&2
    exit 1
  fi
fi

# loaders / GIO modules / GTK 模块是动态加载的，单独收集它们依赖的 DLL。
while IFS= read -r dll; do
  collect_dlls "$dll"
done < <(find "$out/lib/gdk-pixbuf-2.0" "$out/lib/gio" "$out/lib/gtk-4.0" \
  -type f -name '*.dll' 2>/dev/null || true)

# 重新生成 schema / loader / GIO 模块缓存，避免写死构建机路径。
glib-compile-schemas "$out/share/glib-2.0/schemas"

if [ -d "$out/lib/gdk-pixbuf-2.0/2.10.0/loaders" ]; then
  cache="$out/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
  # 以包根目录为当前目录生成，缓存里就是相对包根的路径；MSYS2 的 gdk-pixbuf 编译时
  # 开了 relocatable，运行时会按安装前缀解析这些路径（DLL 在 bin/ 里，前缀就是包根）。
  ( cd "$out" && GDK_PIXBUF_MODULEDIR="lib/gdk-pixbuf-2.0/2.10.0/loaders" gdk-pixbuf-query-loaders ) > "$cache"
fi

if [ -d "$out/lib/gio/modules" ]; then
  ( cd "$out/lib/gio/modules" && gio-querymodules . )
fi

# 压缩包的顶层目录就是 Dacite，解压后直接是 Dacite/bin/dacite.exe。
( cd "$root/dist" && zip -qr "$zipfile" Dacite )

echo "已生成 $zipfile"
