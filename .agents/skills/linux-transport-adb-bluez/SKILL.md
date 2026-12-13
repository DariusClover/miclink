---
name: linux-transport-adb-bluez
description: >-
  Usa esta skill para el túnel USB con adb forward, sockets Bluetooth Classic
  RFCOMM/SPP con BlueZ, emparejamiento o backoff de reconexión. Use for ADB
  forwarding, BlueZ RFCOMM/SPP links, pairing, or reconnect backoff. Excluye
  tareas limitadas al parser binario, al servicio de micrófono Android o al
  callback de PipeWire.
---

# Transportes ADB y BlueZ

1. Lee [el contrato de transporte](references/transport-spec.md) para los roles, la UUID y los estados de reconexión.
2. En USB, selecciona el dispositivo por serial y mapea `adb forward tcp:5550 tcp:5550` sin sobrescribir otro dueño del puerto. Usa [adb-tunnel.sh](scripts/adb-tunnel.sh) para crear, inspeccionar o retirar el mapeo.
3. En Bluetooth Classic, gestiona RFCOMM/SPP con `bluer` y la UUID compartida con Android. Ejecuta emparejamiento, D-Bus y E/S en el plano de control o transporte, fuera del hilo de audio.
4. Verifica los flujos con una lectura parcial, desconexión, cancelación durante el backoff y reconexión. En cada socket nuevo entrega un flujo limpio al parser y limita las colas.

Si ADB muestra `unauthorized`, espera autorización en el teléfono. Ante conflicto de puerto, identifica el mapeo actual antes de reintentar. Si RFCOMM falla, comprueba adaptador activo, vínculo, permiso de Android y coincidencia de UUID y roles.
