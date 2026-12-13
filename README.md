# MicLink por USB

Requiere PipeWire, un gestor de sesión y `adb` en el PATH. Conecta un solo
teléfono por USB, activa la depuración y autoriza el equipo. Descarga y
descomprime el artefacto **miclink-linux-x86_64** de GitHub Actions
(Ubuntu 24.04). Desde el directorio del binario ejecuta

```sh
install -Dm755 miclink-linux ~/.local/bin/miclink-linux
~/.local/bin/miclink-linux usb
```

Para compilar desde la raíz con Rust estable, Clang, libclang, mold,
pkg-config y las cabeceras de PipeWire usa

```sh
CARGO_BUILD_JOBS=2 cargo check
CARGO_BUILD_JOBS=2 cargo build --release --locked -p miclink-linux
install -Dm755 target/release/miclink-linux ~/.local/bin/miclink-linux
```

En Android deja `127.0.0.1` y el puerto `5550`, pulsa **Iniciar** y concede
el permiso de micrófono. Para cambiar el puerto usa por ejemplo
`miclink-linux usb --port 6000` y escribe el mismo valor en Android.
Selecciona **MicLink Virtual Mic** en Discord. La opción `--set-default`
requiere `pactl` y PipeWire Pulse. Cambia la entrada de la sesión y no
restaura la anterior al salir.

El proceso conserva el nodo y entrega silencio sin teléfono. Los underruns
incluyen esos intervalos sin señal. Al reconectar usa el mismo teléfono.
Para cambiar de dispositivo reinicia el proceso. Ctrl+C o SIGTERM retiran
la regla creada si el teléfono sigue accesible. Si ya existe una regla
hacia otro puerto, revísala con `adb -d reverse --list`.

## Inicio automático

Detén primero la instancia manual. Desde la raíz del repositorio ejecuta

```sh
install -Dm644 systemd/miclink-linux.service ~/.config/systemd/user/miclink-linux.service
systemctl --user daemon-reload
systemctl --user enable --now miclink-linux.service
journalctl --user -fu miclink-linux.service
```

Para detener y desactivar usa `systemctl --user disable --now miclink-linux.service`.
Para probar sin teléfono ejecuta `miclink-linux serve` y en otra terminal
`miclink-linux test-tone`. Detén y reinicia el tono mientras grabas con
`pw-record --target miclink.source /tmp/miclink.wav` para verificar la recuperación.
