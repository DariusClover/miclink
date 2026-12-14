#!/usr/bin/env bash
set -euo pipefail

package_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
destination="$HOME/.local/bin/miclink-linux"
install -Dm755 -- "$package_dir/miclink-linux" "$destination"
printf 'MicLink instalado en %s\n' "$destination"
