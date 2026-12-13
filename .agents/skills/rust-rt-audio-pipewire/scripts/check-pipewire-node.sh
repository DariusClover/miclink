#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || -z "$1" ]]; then
  echo "Uso: ${0##*/} NODE_NAME" >&2
  exit 2
fi

node_name=$1
for dependency in pw-dump pw-cli jq; do
  if ! command -v "$dependency" >/dev/null; then
    printf 'Falta el comando: %s\n' "$dependency" >&2
    exit 1
  fi
done

dump=$(pw-dump)
ids=$(jq -r --arg node "$node_name" '
  .[] | select(.type == "PipeWire:Interface:Node")
  | select(.info.props["node.name"] == $node and .info.props["media.class"] == "Audio/Source")
  | .id
' <<< "$dump")
if [[ ! "$ids" =~ ^[0-9]+$ ]]; then
  printf 'Se esperaba un único nodo Audio/Source con node.name=%s.\n' "$node_name" >&2
  exit 1
fi

info=$(pw-cli info "$ids")
if [[ "$info" != *'PipeWire:Interface:Node'* ]]; then
  printf 'El ID %s ya no identifica un nodo PipeWire.\n' "$ids" >&2
  exit 1
fi
printf '%s\n' "$info"
