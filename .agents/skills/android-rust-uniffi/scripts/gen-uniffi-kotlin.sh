#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 || "$1" == -* || "$2" == -* ]]; then
  echo "Uso: ${0##*/} BIBLIOTECA.so DIRECTORIO_SALIDA" >&2
  exit 2
fi

library=$1
out_dir=$2
bindgen=${UNIFFI_BINDGEN:-uniffi-bindgen}
if [[ ! -f "$library" || ! -r "$library" || "$library" != *.so ]]; then
  printf 'Biblioteca .so ilegible: %s\n' "$library" >&2
  exit 1
fi
if ! command -v "$bindgen" >/dev/null; then
  printf 'Generador UniFFI no encontrado: %s\n' "$bindgen" >&2
  exit 1
fi

mkdir -p -- "$out_dir"
# Las versiones anteriores de UniFFI necesitan --library para los proc macros.
help_text=$("$bindgen" generate --help)
library_mode=()
if [[ "$help_text" == *--library* ]]; then
  library_mode=(--library)
fi
exec "$bindgen" generate "${library_mode[@]}" --language kotlin --out-dir "$out_dir" "$library"
