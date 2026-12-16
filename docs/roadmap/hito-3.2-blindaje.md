# Hito 3.2: Blindaje de repositorio, CI y resiliencia en CachyOS

> Nota para Codex: revisa primero el estado actual del repositorio en modo Plan antes de editar código y adapta rutas o versiones que hayan cambiado.

Usa $rust-rt-audio-pipewire, $miclink-binary-protocol, $linux-transport-adb-bluez, $android-rust-uniffi y $low-ram-rust-ci para implementar el Hito 3.2: blindar el repositorio, los workflows de GitHub Actions y la resiliencia de MicLink en sistemas Linux rolling release como CachyOS/Arch. No añadas nuevas funciones de audio ni cambies el protocolo de forma incompatible con v0.1.0.

1. Congelamiento de toolchain y dependencias:
   - Crea `rust-toolchain.toml` en la raíz fijando `channel` a la versión exacta que devuelva `rustc --version` en este entorno, con `components = ["clippy", "rustfmt"]` y perfil `minimal`.
   - En los tres workflows (`.github/workflows/android-apk.yml`, `linux-release.yml` y `release.yml`), reemplaza `ubuntu-latest` por `ubuntu-24.04`, fija una versión explícita al instalar `cargo-ndk` (usando `--version` y `--locked`) y verifica que Gradle y JDK 17 sigan explícitamente fijados.
   - Añade en `linux-release.yml` un paso rápido `cargo metadata --locked --manifest-path crates/miclink-android-core/Cargo.toml --format-version 1 > /dev/null` para detectar de inmediato si el lockfile de Android quedó desincronizado.
   - Revisa `android-app/build.gradle.kts` y `android-app/app/build.gradle.kts` para garantizar que no exista ninguna versión dinámica (`+` o rangos) y que se conserve el mirror de Google para Maven Central.

2. Resiliencia operativa en CachyOS / Linux (`crates/miclink-linux`):
   - Añade `--version` (mostrando versión del binario y versión del protocolo binario) y el subcomando `doctor` que verifique sin bloquear: conexión al socket de PipeWire, existencia de `pactl` o `wpctl`, disponibilidad de `adb`, estado del servicio/adaptador BlueZ y librerías de runtime necesarias, devolviendo código de salida 0 si todo está sano o distinto de 0 con diagnóstico concreto.
   - Revisa la lógica de `--set-default`: prioriza `pactl set-default-source miclink.source` usando el nombre exacto del nodo para evitar raspar salida textual cambiante de `wpctl status`, dejando `wpctl` solo como respaldo seguro si `pactl` no está instalado.
   - Garantiza que si el servidor PipeWire se reinicia en caliente (típico tras `pacman -Syu`), el proceso detecte la caída del contexto de PipeWire y salga con error limpio en vez de quedarse bloqueado en silencio infinito.
   - Actualiza la plantilla de unidad `systemd --user` para declarar `After=pipewire.service wireplumber.service bluetooth.target`, `PartOf=pipewire.service`, `Restart=always` y `RestartSec=2`.

3. Empaquetado nativo para Arch / CachyOS:
   - Crea `packaging/arch/PKGBUILD` (y menciónalo brevemente en `README.md`) configurado para compilar `miclink-linux` con `CARGO_BUILD_JOBS=2` y declarar `depends=('pipewire' 'dbus' 'libpulse')` y `optdepends=('android-tools: modo USB via adb' 'bluez-utils: modo Bluetooth')`, instalando el binario en `/usr/bin/miclink-linux` y la unidad de usuario en `/usr/lib/systemd/user/`.

4. Detección explícita de desfase entre PC y Android:
   - En `crates/miclink-proto` y `crates/miclink-linux`, asegura que al recibir una cabecera con `magic` válido (`MLNK`) pero byte de versión incompatible se registre un aviso claro indicando la versión esperada frente a la recibida.
   - Expón `protocol_version()` desde `crates/miclink-android-core` mediante UniFFI y muéstrala de forma discreta en `MainActivity` junto a la versión de la app.

5. Validación local segura:
   - No compiles el NDK ni Gradle en local.
   - Sincroniza `crates/miclink-android-core/Cargo.lock` con `cargo metadata` si tocó alguna dependencia compartida.
   - Valida sintaxis YAML de workflows, sintaxis bash con `bash -n` (incluyendo `packaging/arch/PKGBUILD`), y ejecuta `CARGO_BUILD_JOBS=2 cargo clippy --workspace -- -D warnings` y `CARGO_BUILD_JOBS=2 cargo test --workspace`.
