# MicLink

## Bluetooth Classic

Empareja el teléfono y el equipo Linux desde los ajustes del sistema.
Con BlueZ y PipeWire activos, detén cualquier otra instancia de MicLink
(incluido el servicio USB si está habilitado) y ejecuta:

```sh
miclink-linux bt
```

En Android selecciona **Bluetooth**, concede el permiso de dispositivos
cercanos si se solicita, elige el equipo emparejado y pulsa **Iniciar**.
Concede acceso al micrófono. En Linux elige **MicLink Virtual Mic** o
usa `miclink-linux bt --set-default` con `pactl`.

El servidor admite un teléfono emparejado a la vez. Android resuelve el
canal RFCOMM mediante SDP y reintenta la conexión tras un corte, con esperas
de 250 ms a 5 s. El nodo `miclink.source` entrega silencio mientras espera.
**Detener** cancela los reintentos. Ctrl+C o SIGTERM cierran el perfil en Linux.
Ambos modos envían PCM S16LE mono a 48 kHz en tramas de 10 ms (98 700 bytes/s
incluidas las cabeceras). Si hay cortes, comprueba los contadores y la
estabilidad del enlace.

## USB

Requiere PipeWire, un gestor de sesión y `adb` en el PATH. Conecta un solo
teléfono por USB, activa la depuración y autoriza el equipo. Descarga y
descomprime el artefacto **miclink-linux-x86_64** de GitHub Actions
(Ubuntu 24.04). Desde el directorio del binario ejecuta

```sh
install -Dm755 miclink-linux ~/.local/bin/miclink-linux
~/.local/bin/miclink-linux usb
```

Para compilar desde la raíz con Rust estable, Clang, libclang, mold,
pkg-config y las cabeceras de PipeWire y D-Bus (`libdbus-1-dev`) usa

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

## Inicio automático por USB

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
