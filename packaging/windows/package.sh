#!/usr/bin/env bash
# 把 GTK4 版 dacite.exe 和运行时依赖整理成可分发目录，并压缩成 zip。
#
# 依赖（MSYS2 CLANG64）：gtk4 / libadwaita 运行时、glib2 的 glib-compile-schemas
# 与 gio-querymodules、gdk-pixbuf 的 gdk-pixbuf-query-loaders；压缩用 Windows
# 自带的 PowerShell。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/dist/dacite-gtk4-windows"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)"
zipfile="$root/dist/Dacite-$version-windows-x86_64.zip"

for tool in ldd glib-compile-schemas gdk-pixbuf-query-loaders gio-querymodules cygpath powershell.exe; do
  if ! command -v "$tool" >/dev/null; then
    echo "缺少 $tool，请检查 MSYS2 环境" >&2
    exit 1
  fi
done

rm -rf "$out" "$zipfile"
mkdir -p "$out/share" "$out/lib" "$root/dist"

install -m 755 "$root/target/release/dacite.exe" "$out/dacite.exe"
cp "$root/LICENSE" "$out/LICENSE"

# 递归收集所有 CLANG64 运行库（UCRT 属于系统 DLL，不复制）。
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
        cp "$dll" "$out/$name"
        queue+=("$dll")
      fi
    done < <(ldd "$file" 2>/dev/null | awk '$2 == "=>" && $3 ~ /clang64\/bin\// { print $3 }')
  done
}

collect_dlls "$out/dacite.exe"

if [ "${#copied[@]}" -eq 0 ]; then
  echo "没有收集到任何 CLANG64 DLL，ldd 可能不可用" >&2
  exit 1
fi

# GTK / GLib 运行时数据。
cp -a /clang64/share/glib-2.0 "$out/share/"
if [ -d /clang64/share/icons ]; then
  cp -a /clang64/share/icons "$out/share/"
fi
mkdir -p "$out/share/icons/hicolor/scalable/apps"
cp "$root/assets/icon.svg" "$out/share/icons/hicolor/scalable/apps/io.github.aout1145.DMCL.svg"
for dir in gtk-4.0 libadwaita-1 themes; do
  if [ -d "/clang64/share/$dir" ]; then
    cp -a "/clang64/share/$dir" "$out/share/"
  fi
done
for dir in gdk-pixbuf-2.0 gio gtk-4.0; do
  if [ -d "/clang64/lib/$dir" ]; then
    mkdir -p "$out/lib/$dir"
    cp -a "/clang64/lib/$dir/." "$out/lib/$dir/"
  fi
done

# loaders / GIO modules / GTK 模块是动态加载的，单独收集它们依赖的 DLL。
while IFS= read -r dll; do
  collect_dlls "$dll"
done < <(find "$out/lib/gdk-pixbuf-2.0" "$out/lib/gio" "$out/lib/gtk-4.0" \
  -type f -name '*.dll' 2>/dev/null || true)

# 重新生成 schema / loader / GIO 模块缓存，避免写死构建机路径。
glib-compile-schemas "$out/share/glib-2.0/schemas"

if [ -d "$out/lib/gdk-pixbuf-2.0/2.10.0/loaders" ]; then
  cache="$out/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
  # 用相对目录生成，缓存里就是相对 exe 目录的路径；MSYS2 的 gdk-pixbuf 可重定位，
  # 运行时会以 DLL 所在目录为前缀解析。
  ( cd "$out" && GDK_PIXBUF_MODULEDIR="lib/gdk-pixbuf-2.0/2.10.0/loaders" gdk-pixbuf-query-loaders ) > "$cache"
fi

if [ -d "$out/lib/gio/modules" ]; then
  ( cd "$out/lib/gio/modules" && gio-querymodules . )
fi

powershell.exe -NoProfile -Command \
  "Compress-Archive -LiteralPath '$(cygpath -w "$out")' -DestinationPath '$(cygpath -w "$zipfile")' -Force"

echo "已生成 $zipfile"
