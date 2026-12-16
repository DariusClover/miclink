# Hito 5: Bandeja del sistema Linux con ksni y empaquetado de escritorio

> Nota para Codex: revisa primero el estado actual del repositorio en modo Plan antes de editar código y adapta rutas o versiones que hayan cambiado.

Usa $rust-rt-audio-pipewire, $linux-transport-adb-bluez y $low-ram-rust-ci para implementar el Hito 5: modo bandeja del sistema en Linux con `ksni` (D-Bus nativo, sin GTK), persistencia de configuración, archivo `.desktop`, icono SVG e integración completa en `packaging/arch/PKGBUILD` y releases. No toques Android ni el protocolo binario.

1. Persistencia y control de instancia única (`crates/miclink-linux`):
   - Crea carga y guardado atómico de configuración en `$XDG_CONFIG_HOME/miclink/config.toml` (respaldo `~/.config/miclink/config.toml`) guardando: `mode` (`usb` o `bt`), `port` (`5550`), `set_default` (`bool`), `rnnoise_enabled` (`bool`) y `gain_db` (`f32`).
   - Implementa un bloqueo exclusivo de instancia única usando `$XDG_RUNTIME_DIR/miclink.lock` (respaldo `/tmp/miclink-<uid>.lock`) para el modo `tray`, saliendo con mensaje claro si ya hay otra instancia activa.

2. Modo bandeja del sistema con `ksni` (`crates/miclink-linux`):
   - Añade el subcomando `tray` (manteniendo intactos `serve`, `usb`, `bt`, `doctor` y `test-tone`).
   - Usa el crate `ksni` (StatusNotifierItem nativo por D-Bus, sin GTK ni `libappindicator`).
   - Genera en Rust puro tres iconos ARGB32 embebidos (32x32) para el estado en bandeja: esperando/desconectado (gris), transmitiendo activo (verde/cian) y silenciado local o remoto (rojo/ámbar).
   - Al iniciar `miclink-linux tray`, levanta el nodo persistente `miclink.source` en PipeWire una sola vez, carga `config.toml` y arranca la tarea del transporte elegido (`usb` o `bt`) dentro de Tokio con un token de cancelación para poder cambiar entre USB y Bluetooth en caliente desde el menú sin destruir el nodo de PipeWire.
   - Construye el menú contextual de `ksni` con:
     a) Etiqueta informativa no clickable con estado actual (ej. "Conectado (USB)", "Esperando (Bluetooth)", "Silenciado desde teléfono").
     b) Acción alternable "Silenciar micrófono" conectada a `AudioControl::local_muted`.
     c) Acción alternable "Supresión de ruido (RNNoise)" conectada a `AudioControl::rnnoise_enabled` y persistida en `config.toml`.
     d) Submenú "Ganancia" con presets seleccionables (`-6 dB`, `0 dB`, `+3 dB`, `+6 dB`, `+10 dB`) conectados a `AudioControl::gain_mdb` y persistidos en `config.toml`.
     e) Submenú "Transporte" para cambiar en vivo entre `USB (ADB)` y `Bluetooth (RFCOMM)`.
     f) Acción alternable "Fijar como micrófono predeterminado" (`set_default`).
     g) Acción "Salir" que cancele el transporte, limpie `adb reverse` o el perfil BlueZ, cierre PipeWire y libere el lockfile.
   - Actualiza el icono y la etiqueta del menú de `ksni` automáticamente cuando cambie el estado de conexión o silencio remoto.

3. Integración de escritorio e instalación nativa:
   - Crea `packaging/icons/miclink.svg` con el mismo estilo visual vectorial minimalista del icono Android.
   - Crea `packaging/linux/miclink.desktop` apuntando a `Exec=miclink-linux tray`, `Icon=miclink`, `Terminal=false`, `Type=Application`, `Categories=AudioVideo;Audio;`, `StartupNotify=false`.
   - Actualiza `packaging/arch/PKGBUILD` para instalar:
     - `/usr/bin/miclink-linux`
     - `/usr/share/applications/miclink.desktop`
     - `/usr/share/icons/hicolor/scalable/apps/miclink.svg`
     - La unidad `systemd --user` actualizada (añadiendo también una opción de servicio o autostart documentado).
   - Actualiza el script `install.sh` empaquetado en `.github/workflows/release.yml` para instalar el binario en `~/.local/bin/miclink-linux`, el lanzador en `~/.local/share/applications/miclink.desktop` y el icono en `~/.local/share/icons/hicolor/scalable/apps/miclink.svg` (ejecutando `update-desktop-database` si existe).
   - Documenta en `README.md` la instalación en Arch/CachyOS mediante `makepkg -si` (y cómo instalar vía `.tar.gz` en cualquier otra distro Linux), además de señalar que en entornos Wayland minimalistas como Waybar basta tener activo el módulo `tray`.

4. Validación local segura:
   - No compiles NDK ni Gradle en local.
   - Valida sintaxis bash con `bash -n` en `install.sh` y `packaging/arch/PKGBUILD`.
   - Valida el archivo `.desktop` con `desktop-file-validate` si está disponible en el entorno.
   - Ejecuta `CARGO_BUILD_JOBS=2 cargo clippy --workspace -- -D warnings` y `CARGO_BUILD_JOBS=2 cargo test --workspace`.
