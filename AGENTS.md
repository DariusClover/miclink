# miclink

Android envía audio a Linux, que lo publica como micrófono virtual. USB usa
`adb reverse` y Bluetooth Classic usa RFCOMM/SPP.

## Mapa del monorepo

- `crates/miclink-proto` define el formato binario y las reglas de secuencia y buffering.
- `crates/miclink-linux` contiene los transportes Linux y la fuente virtual PipeWire.
- `crates/miclink-android-core` contiene la captura nativa y la API UniFFI. Es un crate independiente, excluido del workspace raíz.
- `android-app` aloja la cáscara Kotlin, el servicio de micrófono y el empaquetado Gradle.

## Verificación local obligatoria

En Linux con 8 GB de RAM, ejecuta estos comandos desde la raíz, en orden y sin
compilaciones paralelas adicionales.

```sh
CARGO_BUILD_JOBS=2 cargo check
CARGO_BUILD_JOBS=2 cargo clippy --workspace --exclude miclink-android-core -- -D warnings
CARGO_BUILD_JOBS=2 cargo test -p miclink-proto
```

No compiles con el NDK de Android en local salvo solicitud explícita del
usuario. Ejecuta los builds completos de Android en GitHub Actions.

En GitHub Actions está prohibido usar `android-actions/setup-android@v3` porque intenta instalar el paquete obsoleto `tools`. Configura el SDK con el `sdkmanager` de `$ANDROID_HOME/cmdline-tools`. Prioriza `ANDROID_NDK_ROOT`, seguido de `ANDROID_NDK_LATEST_HOME` y del NDK instalado más reciente en `$ANDROID_HOME/ndk`. Exporta la ruta seleccionada en `ANDROID_NDK`, `ANDROID_NDK_HOME`, `ANDROID_NDK_ROOT` y `NDK_HOME`.

Con cargo-ndk 4.x usa `--platform 27` para seleccionar la API mínima de Android. La opción `-p` selecciona un paquete Cargo.

Para reducir los errores HTTP 429 de Maven Central en runners de GitHub Actions, declara `maven(url = "https://maven-central.storage-download.googleapis.com/maven2")` inmediatamente antes de `mavenCentral()` en `pluginManagement` y `dependencyResolutionManagement`. Conserva `google()`, `mavenCentral()` y `gradlePluginPortal()` en sus bloques originales y mantén habilitada la caché de `gradle/actions/setup-gradle`.

## Uso obligatorio de skills

- Si trabajas en la fuente virtual, el hilo PipeWire o el callback de tiempo real, entonces usa `$rust-rt-audio-pipewire`.
- Si cambias el framing, la secuencia o el jitter buffer del protocolo, entonces usa `$miclink-binary-protocol`.
- Si trabajas en captura Android, UniFFI, Kotlin o el servicio de micrófono, entonces usa `$android-rust-uniffi`.
- Si trabajas en ADB, RFCOMM/SPP, emparejamiento o reconexión, entonces usa `$linux-transport-adb-bluez`.
- Si cambias la política de compilación Linux, el enlazador o el pipeline de CI, entonces usa `$low-ram-rust-ci`.

El servicio RFCOMM de MicLink usa el UUID v4 fijo
`e7c43a24-7678-4c1f-b1cc-7b0226502b57` de `miclink_proto::MICLINK_UUID`.
Linux anuncia el servicio y Android consulta el UUID mediante UniFFI.
Ambos transportes usan PCM S16LE mono a 48 kHz, igual que PipeWire.

## Reglas de seguridad y robustez en Rust

- **Cero panics en tiempo de ejecución:** Está prohibido usar `.unwrap()`, `.expect()`, `panic!()` o indexación directa (`slice[i]`) fuera de tests en los tres crates. Usa propagación de errores con `?` o manejo explícito para que una desconexión USB/Bluetooth nunca cierre la aplicación.
- **Validación de entrada en transportes:** Todo paquete recibido por ADB/TCP o RFCOMM/SPP debe validar su cabecera y longitud máxima permitida antes de reservar memoria para el payload. En v2 el máximo es de 960 bytes, con exactamente 960 bytes para Audio y 2 para Control. Una cabecera inválida termina la sesión. Al reconectar, reinicia el decodificador y el jitter buffer.
- **Auditoría de código `unsafe`:** Minimiza el uso de `unsafe` (solo permitido en bindings estrictos de PipeWire/FFI). Todo bloque `unsafe` requiere un comentario `// SAFETY:` explicando sus invariantes.
- **Auditoría de dependencias:** Antes de añadir un nuevo crate a `Cargo.toml`, verifica que sea mantenido activamente y ejecuta `cargo audit` si está disponible en el sistema.

## Contrato binario MicLink v2

Este contrato sustituye la referencia v1 de la skill `miclink-binary-protocol`
para USB y Bluetooth. Ambos transportes usan 48 kHz mono. V1 y v2 son
incompatibles y ambos extremos deben actualizarse juntos.

Cabecera fija de 27 bytes, sin padding, enteros y PCM little-endian.

| Offset | Bytes | Campo | Audio | Control |
|---:|---:|---|---|---|
| 0 | 4 | magic | MLNK | MLNK |
| 4 | 1 | version | 2 | 2 |
| 5 | 4 | seq | secuencia PCM u32 | secuencia control u32 |
| 9 | 8 | timestamp_us | tiempo monotónico de captura u64 | 0 |
| 17 | 4 | sample_rate | 48000 | 0 |
| 21 | 1 | channels | 1 | 0 |
| 22 | 1 | frame_type | 0x01 | 0x02 |
| 23 | 4 | payload_len | 960 | 2 |

Audio contiene 480 muestras i16 (10 ms), total 987 bytes. Control contiene
`MuteState` con opcode 0x01 y valor 0x00 (activo) o 0x01 (silenciado), total
29 bytes. Cada conexión comienza con el control de estado actual, seq 0.
Audio y Control tienen secuencias independientes que avanzan modularmente,
incluidos los keepalives de silencio cada segundo. El timestamp de audio
incluye los intervalos silenciados. Al reanudar, el primer PCM nuevo establece
la base del jitter. Descartar duplicados, atrasados y distancia 0x80000000.

Validar magic y versión a los cinco bytes, después tipo, longitud exacta,
máximo, perfil y campos reservados antes de copiar payload a un buffer fijo
de 960 bytes. Validar opcode y valor booleano antes de emitir Control.
Ante error devolver InvalidData y cerrar la sesión sin resincronizar;
una versión incompatible con magic válido informa la versión esperada y
recibida. EOF parcial es UnexpectedEof. Reiniciar decoder y jitter al
reconectar.
