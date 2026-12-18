# MicLink

MicLink convierte el micrófono de tu teléfono Android en una entrada de
audio para Linux. Conecta el teléfono por USB o Bluetooth Classic y
selecciona **MicLink Virtual Mic** en Discord, OBS o tu aplicación de audio.

**MicLink Linux 0.3.0 y Android 0.2.0 usan el protocolo v2**, incompatible con v1.
Actualiza ambos clientes si todavía usas v1. Ambos transportes conservan PCM S16LE mono a 48 kHz.

## Descarga e instalación

Descarga ambos archivos desde la [última versión de MicLink](../../releases/latest).
La publicación incluye `SHA256SUMS.txt` para comprobar las descargas con
`sha256sum -c SHA256SUMS.txt` desde la carpeta que contiene ambos archivos.

### Linux

El paquete precompilado es para **Linux x86_64 GNU** y se genera en Ubuntu 24.04.
Necesitas una distribución compatible con sus bibliotecas de sistema, PipeWire,
D-Bus y un gestor de sesión como WirePlumber. Instala `pactl` (herramientas
de PulseAudio) o `wpctl` para seleccionar el micrófono predeterminado.
Instala `adb` para usar USB o activa BlueZ y un adaptador Bluetooth Classic
para usar Bluetooth. `notify-send` (libnotify) permite mostrar avisos de escritorio.

Extrae el archivo y ejecuta el instalador dentro del directorio extraído.
Sustituye `v0.3.0` por la versión que descargaste.

```sh
tar -xzf miclink-linux-v0.3.0-x86_64-linux-gnu.tar.gz
cd miclink-linux-v0.3.0-x86_64-linux-gnu
./install.sh
```

El instalador copia el binario a `~/.local/bin/miclink-linux`, el lanzador a
`~/.local/share/applications` y el icono al tema `hicolor` de tu cuenta.

En Arch o CachyOS también puedes construir el paquete desde un checkout
completo del repositorio. Instala las dependencias de compilación, incluido
`mold`, que usa el enlazador del proyecto. Desde la raíz ejecuta:

```sh
cd packaging/arch
CARGO_BUILD_JOBS=2 makepkg -si
```

El paquete instala `/usr/bin/miclink-linux`, el lanzador, el icono y la unidad
opcional de usuario de systemd, deshabilitada por defecto.
Usa esa ruta en los ejemplos si elegiste el paquete de Arch.

Ejecuta `miclink-linux doctor` para comprobar PipeWire, las bibliotecas,
los controles de audio, ADB y BlueZ. Puedes hacerlo antes de conectar el
teléfono. Si solo está disponible un transporte, verás una advertencia y
podrás usar el otro. Usa `~/.local/bin/miclink-linux doctor` si instalaste
el binario en tu cuenta y ese directorio queda fuera de tu `PATH`.

### Android

1. Abre `miclink-android-<tag>-arm64-v8a.apk` en un teléfono **ARM64 con Android 8.1 o posterior**. Si el sistema lo pide, permite al navegador o gestor de archivos instalar este APK.
2. Abre MicLink y concede el permiso de micrófono al iniciar la transmisión.
3. En **Ajustes → Aplicaciones → MicLink → Batería**, selecciona **Sin restricciones** o desactiva la optimización de batería para MicLink. El nombre del ajuste varía según el teléfono.

Las actualizaciones requieren la misma firma. Si instalaste un APK de
depuración con otra firma, Android pedirá desinstalarlo antes de instalar
el APK de la Release.

## Usar MicLink

Abre **MicLink** desde el lanzador de aplicaciones. La fuente
`miclink.source` aparece como **MicLink Virtual Mic** y entrega silencio
mientras espera al teléfono. Desde la bandeja selecciona USB o Bluetooth,
silencia localmente, activa RNNoise, cambia la ganancia o fija la fuente como
micrófono predeterminado. La misma fuente se conserva al cambiar de transporte.
Selecciona **Salir** para cerrar la bandeja y liberar la fuente y el transporte.

En Plasma, el icono utiliza StatusNotifierItem. En Hyprland con Waybar,
incluye el módulo `tray` en la lista de módulos de tu configuración. Si no
aparece el icono, comprueba que la bandeja esté activa, el bus de sesión D-Bus
y los avisos con `notify-send`. Puedes ejecutar `miclink-linux tray` desde
una terminal para consultar errores. Si antes habilitaste el servicio USB,
desactívalo con `systemctl --user disable --now miclink-linux.service` antes
de abrir MicLink desde el lanzador.

Las preferencias de la bandeja se guardan en
`$XDG_CONFIG_HOME/miclink/config.toml` o `~/.config/miclink/config.toml`.
Este ejemplo contiene los valores iniciales.

```toml
mode = "usb"
port = 5550
set_default = false
rnnoise_enabled = false
gain_db = 0.0
```

El modo admite `usb` y `bt`, el puerto de USB admite valores de 1 a 65535 y
la ganancia de −24 a +18 dB. El silencio local dura la sesión actual. El
silencio remoto se recibe desde Android. Desactivar `set_default` guarda la
preferencia y conserva la entrada predeterminada actual del sistema.

Las opciones siguientes permiten ejecutar MicLink desde la terminal.

### USB

1. Activa la **depuración USB** en las opciones para desarrolladores. Conecta el teléfono con un cable de datos y autoriza el equipo en Android.
2. Ejecuta en Linux:

   ```sh
   ~/.local/bin/miclink-linux usb
   ```

3. En MicLink selecciona **USB**, deja `127.0.0.1` y el puerto `5550` y pulsa **Iniciar**. Si cambias el puerto con `--port`, usa el mismo valor en el teléfono.

### Bluetooth Classic

1. Empareja el teléfono y el equipo Linux desde los ajustes del sistema.
2. Ejecuta en Linux:

   ```sh
   ~/.local/bin/miclink-linux bt
   ```

3. En MicLink selecciona **Bluetooth**, concede acceso a dispositivos cercanos si se solicita, elige el equipo emparejado y pulsa **Iniciar**.

En ambos modos, selecciona **MicLink Virtual Mic** como entrada de audio.
Añade `--set-default` para convertirla en la entrada predeterminada. MicLink
usa `pactl` y recurre a `wpctl` si falta el ejecutable de `pactl`. La fuente entrega silencio mientras
espera una conexión y permanece disponible si el teléfono se desconecta.
Pulsa **Detener** en Android o **Ctrl+C** en Linux para cerrar la sesión.

### Silencio y procesamiento de voz

Pulsa **Silenciar** desde Android para interrumpir el envío de voz sin cerrar
la conexión. La captura se mantiene activa y el teléfono envía un control de
estado cada segundo. Pulsa **Activar micrófono** para reanudar; el estado se
conserva durante las reconexiones automáticas. **Detener** libera la captura.

En Linux, los modos `serve`, `usb` y `bt` admiten estas opciones:

- `--rnnoise` activa la reducción de ruido, apagada por defecto.
- `--gain-db` ajusta la ganancia de −24 a +18 dB (0 dB por defecto).
- `--muted` mantiene el silencio local aunque Android reactive su micrófono.

```sh
miclink-linux serve --rnnoise
miclink-linux usb --rnnoise --gain-db 6
miclink-linux bt --gain-db -3.5
```

Para medir CPU y p99 del procesamiento de RNNoise en hardware real (en
particular el Celeron 1037U), compila Linux en release:

```sh
CARGO_BUILD_JOBS=2 cargo build --locked --release -p miclink-linux
```

Mide al menos 60 segundos por escenario y transporte. El presupuesto de
procesamiento es 10 ms por bloque; verifica p99, uso de CPU, saturaciones,
underruns, latencia y continuidad al silenciar y reactivar.

### Servicio opcional sin bandeja por USB

Detén la instancia manual y ejecuta esto desde el directorio extraído:

```sh
install -Dm644 systemd/miclink-linux.service ~/.config/systemd/user/miclink-linux.service
systemctl --user daemon-reload
systemctl --user enable --now miclink-linux.service
```

Con el paquete de Arch, habilita directamente la unidad instalada con
`systemctl --user enable --now miclink-linux.service`.

Consulta los registros con `journalctl --user -fu miclink-linux.service`.
Para detener y desactivar el servicio ejecuta
`systemctl --user disable --now miclink-linux.service` antes de cambiar a Bluetooth.

## Publicar una versión

Configura estos secretos en **Settings → Secrets and variables → Actions**:

- `ANDROID_KEYSTORE_BASE64` con el archivo del keystore codificado en Base64.
- `ANDROID_KEYSTORE_PASSWORD` con la contraseña del keystore.
- `ANDROID_KEY_ALIAS` con el alias de la clave.
- `ANDROID_KEY_PASSWORD` con la contraseña de la clave.

Conserva la misma clave para que Android pueda actualizar instalaciones
existentes. Al subir un tag estable como `v0.2.0`, GitHub Actions construye,
verifica y publica el APK firmado y el paquete Linux. El workflow también
permite publicar un tag existente manualmente. Si dejas el campo **tag**
vacío, genera artefactos de prueba para la revisión elegida y omite la
publicación. La compilación de prueba también requiere los secretos de firma.
