#!/bin/bash
# Dacite.app 的启动器：设置 GTK 运行时路径后启动真正的二进制。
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
