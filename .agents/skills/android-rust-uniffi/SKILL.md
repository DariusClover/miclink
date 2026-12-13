---
name: android-rust-uniffi
description: >-
  Usa esta skill para captura Oboe/AAudio, exports UniFFI, generación de
  bindings Kotlin, enlace nativo Android de 16 KB o ForegroundService de
  micrófono y sus permisos. Use for Android microphone capture, UniFFI
  bindings, native library alignment, or Kotlin service lifecycle. Excluye
  tareas limitadas a orquestar CI, cambiar el protocolo o conectar BlueZ/ADB.
---

# Captura Android y UniFFI

1. Mantén la biblioteca Rust como `cdylib`. Usa `oboe` con AAudio a partir de API 27 y verifica el enlace de `c++abi` mediante el runtime C++ del NDK. Separa el callback de captura de la E/S de transporte.
2. Define la API con `uniffi::setup_scaffolding!()` y proc macros como `#[uniffi::export]`. Genera Kotlin con [gen-uniffi-kotlin.sh](scripts/gen-uniffi-kotlin.sh) a partir de la biblioteca compilada. Evita JNI manual.
3. Usa [el checklist Android](references/android-manifest-checklist.md) para el servicio Kotlin, los permisos y la verificación del APK. Compila con `cargo-ndk` en CI y conserva `-Wl,-z,max-page-size=16384`. Respeta la restricción local del NDK en el archivo de gobierno.
4. Verifica que los bindings cargan la biblioteca incluida, que el servicio inicia con permiso de micrófono y que la captura se libera al detenerlo o revocar el permiso.

Con cargo-ndk 4.x usa `--platform 27` para seleccionar la API mínima de Android. La opción `-p` selecciona un paquete Cargo.

Ante un fallo del generador, compara la versión de UniFFI, las features y las exportaciones del artefacto de entrada. Si Android lanza `SecurityException`, inspecciona el manifiesto fusionado, permisos concedidos y estado visible de la app al arrancar. Si el APK falla en un sistema de páginas de 16 KB, inspecciona ELF y empaquetado por separado.
