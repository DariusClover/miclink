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

## Uso obligatorio de skills

- Si trabajas en la fuente virtual, el hilo PipeWire o el callback de tiempo real, entonces usa `$rust-rt-audio-pipewire`.
- Si cambias el framing, la secuencia o el jitter buffer del protocolo, entonces usa `$miclink-binary-protocol`.
- Si trabajas en captura Android, UniFFI, Kotlin o el servicio de micrófono, entonces usa `$android-rust-uniffi`.
- Si trabajas en ADB, RFCOMM/SPP, emparejamiento o reconexión, entonces usa `$linux-transport-adb-bluez`.
- Si cambias la política de compilación Linux, el enlazador o el pipeline de CI, entonces usa `$low-ram-rust-ci`.
