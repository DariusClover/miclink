# Matriz de compilación y release

## Linux local con 8 GB

- Desde la raíz usa `CARGO_BUILD_JOBS=2` y ejecuta primero `cargo check`.
  Ejecuta Clippy y pruebas en serie. Reserva `cargo build` para cuando
  necesites un binario. Verifica `clang` y `mold` en PATH en x86_64.
- `cargo metadata --no-deps --format-version 1` debe mostrar solo
  `miclink-proto` y `miclink-linux` como miembros. No introduzcas una
  dependencia desde estos crates hacia `miclink-android-core`.
- El crate Android se resuelve por separado con su manifest. Usa el NDK
  local solo si el usuario lo solicita explícitamente. Un fallo de resolución
  o de enlace del host no autoriza descargar ni ejecutar el NDK.

## Diseño de `.github/workflows/build-release.yml`

Activa el workflow cuando existan el proyecto Gradle y la API UniFFI. Separa
validación y empaquetado para consultar los diagnósticos de forma independiente.

| Job | Herramientas y alcance | Salida |
| --- | --- | --- |
| `linux-verify` | Rust y Clippy, Clang y mold, dependencias Linux cuando se añadan PipeWire/BlueZ. Ejecuta los comandos de gobierno con dos jobs. | Verificaciones del host |
| `android-release` | Rust, cargo-ndk, generador UniFFI, JDK, SDK, NDK y Gradle Wrapper fijados a versiones compatibles. | APK y, si se necesita, AAB |
| `publish` | Descarga los artefactos verificados cuando ambos jobs anteriores terminen correctamente y se cumpla el trigger de release acordado. Limita permisos y credenciales a ese job. | Artefactos de release |

Pasos del job Android, desde la raíz del repositorio.

1. Instala los targets Rust de las ABI seleccionadas. Empieza con
   `aarch64-linux-android` para dispositivos y `x86_64-linux-android` para
   pruebas de emulador. Instala un NDK r28 o superior y fija su versión también
   en Gradle. Mantén separados el lockfile y la caché del crate Android.
2. Genera bibliotecas por ABI y cópialas al árbol `jniLibs`. Ejemplo para
   el perfil `minSdk=27` una vez incorporadas las dependencias Android.

   ```sh
   cargo ndk -t arm64-v8a -t x86_64 -p 27 -o android-app/app/src/main/jniLibs \
     build --locked --release --manifest-path crates/miclink-android-core/Cargo.toml
   ```
3. Ejecuta el generador UniFFI de la misma versión que el crate. Usa el
   `.so` de una ABI para extraer metadatos y genera Kotlin una sola vez.
   Agrega la salida a los source sets Gradle. Genera las bibliotecas de todas
   las ABI desde la misma revisión y con la misma configuración UniFFI.
4. Empaqueta con `./gradlew :app:assembleRelease` desde `android-app`.
   Si el canal requiere un bundle, usa también `:app:bundleRelease`.
   Verifica segmentos LOAD de todos los ELF y ejecuta `zipalign -c -P 16 -v 4`
   sobre el APK antes de subirlo. Para el AAB, verifica `PAGE_ALIGNMENT_16K`
   en la configuración del bundle y verifica los APK producidos por bundletool.

Fija el workflow a versiones revisadas de las acciones y limita el permiso
predeterminado a lectura. Usa cachés con claves distintas para Linux y
Android, que incluyan toolchain y lockfile. Añade la versión del NDK y el
conjunto de ABI a la clave de Android. Ante OOM en CI, reduce el paralelismo
en el paso que falla y conserva los diagnósticos del build.

[Cargo NDK](https://github.com/bbqsrc/cargo-ndk/blob/main/README.md) · [Verificación de 16 KB](https://developer.android.com/guide/practices/page-sizes)
