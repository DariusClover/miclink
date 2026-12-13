#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 || ! "$1" =~ ^(up|down|status)$ || -z "$2" || "$2" == *[[:space:]]* || "$2" == -* ]]; then
  echo "Uso: ${0##*/} {up|down|status} SERIAL" >&2
  exit 2
fi

action=$1
serial=$2
endpoint=tcp:5550
if ! command -v adb >/dev/null; then
  echo 'ADB no está en PATH.' >&2
  exit 1
fi

# forward --list muestra todos los seriales del servidor ADB.
mappings=$(adb forward --list)
mapping=$(awk -v local_endpoint="$endpoint" '$2 == local_endpoint { print $1, $2, $3 }' <<< "$mappings")
expected="$serial $endpoint $endpoint"

if [[ -n "$mapping" && "$mapping" != "$expected" ]]; then
  printf 'Conflicto en %s: %s\n' "$endpoint" "$mapping" >&2
  exit 1
fi

case "$action" in
  up)
    if [[ -z "$mapping" ]]; then
      adb -s "$serial" forward --no-rebind "$endpoint" "$endpoint"
    fi
    printf 'Activo: %s\n' "$expected"
    ;;
  down)
    if [[ -n "$mapping" ]]; then
      adb -s "$serial" forward --remove "$endpoint"
    fi
    printf 'Sin mapeo: %s\n' "$expected"
    ;;
  status)
    if [[ -z "$mapping" ]]; then
      printf 'Sin mapeo: %s\n' "$expected"
      exit 1
    fi
    printf 'Activo: %s\n' "$expected"
    ;;
esac
