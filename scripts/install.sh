#!/usr/bin/env bash
set -euo pipefail

package_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
destination="$HOME/.local/bin/miclink-linux"
applications="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor"

for resource in miclink-linux miclink.desktop miclink.svg; do
    if [[ ! -f "$package_dir/$resource" || ! -r "$package_dir/$resource" ]]; then
        printf 'Falta el recurso %s\n' "$resource" >&2
        exit 1
    fi
done
if [[ "$destination" != /* || "$destination" == *=* ]]; then
    printf 'La ruta del ejecutable no es válida para Desktop Entry: %s\n' "$destination" >&2
    exit 1
fi

# Apply Desktop Entry string escaping and Exec quoting, in that order on read.
exec_path=''
for (( i=0; i<${#destination}; i++ )); do
    char="${destination:i:1}"
    case "$char" in
        \\) exec_path+='\\\\' ;;
        '"'|'$'|'`') exec_path+='\\'; exec_path+="$char" ;;
        '%') exec_path+='%%' ;;
        $'\n') exec_path+='\n' ;;
        $'\t') exec_path+='\t' ;;
        $'\r') exec_path+='\r' ;;
        *) exec_path+="$char" ;;
    esac
done

desktop="$(mktemp)"
trap 'rm -f -- "$desktop"' EXIT
while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == Exec=* ]]; then
        printf 'Exec="%s" tray\n' "$exec_path"
    else
        printf '%s\n' "$line"
    fi
done < "$package_dir/miclink.desktop" > "$desktop"

install -Dm755 -- "$package_dir/miclink-linux" "$destination"
install -Dm644 -- "$package_dir/miclink.svg" "$icons/scalable/apps/miclink.svg"
install -Dm644 -- "$desktop" "$applications/miclink.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$applications" || printf 'Advertencia: no se pudo actualizar la caché de aplicaciones\n' >&2
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -f "$icons/index.theme" ]]; then
    gtk-update-icon-cache -f -t "$icons" || printf 'Advertencia: no se pudo actualizar la caché de iconos\n' >&2
fi
printf 'MicLink instalado en %s\n' "$destination"
