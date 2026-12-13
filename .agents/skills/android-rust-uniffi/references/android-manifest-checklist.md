# Biblioteca Rust y cáscara Android

## Captura y ABI

- Produce `libmiclink_android_core.so` con una biblioteca Rust `cdylib`.
  Usa el crate `oboe` para captura nativa, con AAudio a partir de API 27. El
  perfil inicial de miclink usa `minSdk=27`.
- Verifica que el runtime C++ de la toolchain Android resuelve `c++abi`.
  Para enlace estático, usa `c++_static` y `c++abi` del mismo NDK si el
  wrapper de Oboe requiere declararlos explícitamente. Si el proyecto adopta
  `c++_shared`, usa un solo runtime compartido coherente por ABI e inclúyelo
  en el APK. No mezcles runtimes ni enlaces bibliotecas C++ del host.
- Define funciones de ciclo de vida y errores tipados con proc macros UniFFI.
  Usa `uniffi::setup_scaffolding!()` y `#[uniffi::export]`. Fija la misma versión
  de UniFFI para proc macros y generador en CI. Habilita el soporte JNA requerido
  por los bindings Kotlin en Gradle. Genera Kotlin antes de `compileKotlin` y
  empaqueta un `.so` de la misma revisión por ABI.
- El servicio Kotlin se ocupa del ciclo de vida y permisos. El callback
  Oboe usa buffers preparados de antemano y entrega PCM a un trabajador.
  La E/S y las llamadas a Kotlin se ejecutan fuera del callback.

## Manifiesto y servicio

La cáscara Kotlin implementará `MiclinkService : Service()`. Declara los
permisos y el componente dentro del manifiesto fusionado.

```xml
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <uses-permission android:name="android.permission.RECORD_AUDIO" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MICROPHONE" />
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
    <uses-permission android:name="android.permission.BLUETOOTH_CONNECT" />
    <uses-permission android:name="android.permission.BLUETOOTH"
        android:maxSdkVersion="30" />
    <uses-permission android:name="android.permission.INTERNET" />

    <application>
        <service android:name=".MiclinkService"
            android:exported="false"
            android:foregroundServiceType="microphone" />
    </application>
</manifest>
```

- [ ] Desde una actividad visible, solicita `RECORD_AUDIO` antes de iniciar el servicio.
- [ ] Solicita `POST_NOTIFICATIONS` desde API 33. Proporciona la notificación obligatoria del servicio incluso si el usuario deniega ese permiso.
- [ ] Para conectar a un dispositivo emparejado, solicita `BLUETOOTH_CONNECT` desde API 31. Si en el futuro la app hace descubrimiento, revisa los permisos de escaneo por separado.
- [ ] Crea el canal de notificaciones antes de promover el servicio. Usa `startForegroundService` desde la actividad visible. En el servicio promueve con `startForeground` antes de abrir la captura y proporciona el tipo micrófono en las versiones que lo soportan.
- [ ] Empieza una sola captura, ofrece una acción de parada y libera el stream y los transportes al detener el servicio, perder el permiso o fallar el arranque.

## Empaquetado y verificación

En CI usa `cargo ndk --platform 27` y conserva `-Wl,-z,max-page-size=16384` en el enlace
Rust para Android. Usa el NDK seleccionado por el runner y AGP 8.5.1 o superior para
el empaquetado de bibliotecas nativas sin comprimir. Inspecciona todos los
segmentos LOAD de cada `.so` con `llvm-readelf -lW` para verificar una
alineación de al menos `0x4000`, incluido cualquier runtime compartido.
Ejecuta `zipalign -c -P 16 -v 4 app.apk` sobre el APK y prueba arranque y
carga de UniFFI en un sistema con páginas de 16 KB.

[Servicio de micrófono](https://developer.android.com/develop/background-work/services/fgs/service-types#microphone) · [Permisos Bluetooth](https://developer.android.com/develop/connectivity/bluetooth/bt-permissions) · [Oboe](https://developer.android.com/games/sdk/oboe/low-latency-audio) · [UniFFI con proc macros](https://mozilla.github.io/uniffi-rs/latest/proc_macro/index.html) · [Soporte de páginas de 16 KB](https://developer.android.com/guide/practices/page-sizes)
