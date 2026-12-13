# Contrato de transportes miclink

## USB

Android escucha en `127.0.0.1:5550`. Linux usa la conexión TCP local a
`127.0.0.1:5550` que ADB redirige al teléfono. Con la depuración USB autorizada,
fija el serial USB y ejecuta `adb -s SERIAL forward --no-rebind tcp:5550 tcp:5550`.
El mapeo pertenece al servidor ADB local y solo puede usar ese puerto para un
dispositivo a la vez. El comando de consulta lista mapeos en todo el servidor.

```sh
scripts/adb-tunnel.sh up SERIAL
scripts/adb-tunnel.sh status SERIAL
scripts/adb-tunnel.sh down SERIAL
```

Las rutas del ejemplo son relativas a la skill. Un estado activo confirma
el mapeo. La prueba del flujo requiere que el servidor Android esté escuchando.

## Bluetooth Classic

Usa RFCOMM/SPP con esta UUID de servicio privada y fija compartida en ambos extremos.

```text
e7c43a24-7678-4c1f-b1cc-7b0226502b57
```

Linux actúa como servidor. Usa `bluer` con `bluetoothd` y `rfcomm`, registra
un perfil servidor con esa UUID en BlueZ, requiere autenticación y mantén vivo
el handle de registro. Espera conexiones del teléfono emparejado y aplica la
selección de dispositivo antes de aceptarlas. Android actúa como cliente mediante
`createRfcommSocketToServiceRecord(UUID)` y resuelve el canal por SDP. La capa
Android inicia la conexión con el permiso aplicable. La UUID identifica el
servicio. El vínculo autenticado identifica al dispositivo.

Haz la selección, la autorización y el emparejamiento en el plano de control.
Ejecuta D-Bus, accept/connect y las lecturas parciales en tareas de transporte.
Entrega al pipeline únicamente datos acotados. El callback de audio no espera
por radio, socket ni operación de emparejamiento.

## Reconexión

- Para fallos transitorios de USB, vuelve a comprobar serial, mapeo y listener
  al reintentar. Usa esperas de 250 ms, 500 ms, 1 s, 2 s, 4 s y hasta 5 s,
  cancelables. Restablece la demora inicial al recibir una trama válida.
- Trata `unauthorized` y la colisión de puerto como estados que necesitan
  intervención. Espera un cambio de dispositivo o una decisión del usuario.
- En Bluetooth, Android reintenta la conexión con el mismo backoff cuando
  pierde RFCOMM. Linux conserva el perfil y vuelve a esperar. Registra de
  nuevo tras un reinicio de BlueZ y detén los reintentos al cerrar.
- EOF o error cancela el lector y cierra el socket antes de crear otro.
  Restablece parser y jitter buffer por conexión. Nunca mezcles bytes de
  dos sesiones. Prueba apagado de adaptador, desconexión USB y cancelación
  durante una espera.

[Manual de ADB](https://android.googlesource.com/platform/packages/modules/adb/+/HEAD/docs/user/adb.1.md) · [Perfil RFCOMM de BlueR](https://docs.rs/bluer/latest/bluer/rfcomm/struct.Profile.html)
