# Contrato de cable miclink v1

Una sesión transmite una sucesión de tramas por un flujo de bytes fiable y ordenado. Una trama consta de la cabecera fija de 27 bytes y exactamente `payload_len` bytes de audio. Los enteros multibyte y las muestras PCM usan little-endian. Serializa campo por campo, sin padding ni representación de memoria nativa.

| Offset | Bytes | Campo | Tipo y valor v1 |
| ---: | ---: | --- | --- |
| 0 | 4 | `magic` | Bytes ASCII `MLNK` (`4D 4C 4E 4B`) |
| 4 | 1 | `version` | `u8`, valor `1` |
| 5 | 4 | `seq` | `u32`, secuencia de trama |
| 9 | 8 | `timestamp_us` | `u64`, microsegundos monotónicos desde el inicio de captura de la sesión hasta su primera muestra |
| 17 | 4 | `sample_rate` | `u32`, 16 000 o 48 000 Hz |
| 21 | 1 | `channels` | `u8`, 1 o 2 |
| 22 | 1 | `codec` | `u8`, `1` para PCM S16LE intercalado |
| 23 | 4 | `payload_len` | `u32`, longitud del payload en bytes |

Cada trama representa 10 ms. El largo válido es `(sample_rate / 100) * channels * 2`, entre 320 y 1920 bytes. En estéreo el orden es izquierda, derecha. Frecuencia, canales y codec permanecen fijos dentro de la sesión. Para USB el perfil inicial propuesto es 48 kHz mono. Para Bluetooth el perfil inicial propuesto es 16 kHz mono para reducir caudal. El timestamp sirve para continuidad y diagnóstico en el reloj de origen. Programa la reproducción con el reloj local.

El parser acumula una cabecera y valida todos sus campos y la longitud exacta antes de leer o reservar el payload. Acepta fragmentación arbitraria y varias tramas en una lectura. Un EOF entre tramas cierra limpiamente. Un EOF dentro de una trama es truncamiento. Termina la sesión al encontrar una cabecera inválida o una configuración inesperada y reinicia el parser al reconectar.

## Secuencia y jitter buffer

- El emisor arranca en cero y usa `wrapping_add(1)` por trama. El receptor toma la primera secuencia válida de cada sesión como base. Para la secuencia esperada `expected`, calcula `seq.wrapping_sub(expected)`. Distancia cero es la esperada, de 1 a `0x7fffffff` es futura y de `0x80000001` a `0xffffffff` ya pasó. Rechaza `0x80000000` por ambigua. Ignora duplicados y frames atrasados.
- Un único trabajador fuera del callback RT posee las operaciones de inserción y extracción. Usa una capacidad inicial de ocho intervalos de secuencia y un prerrelleno de tres intervalos, o inicia al vencer 30 ms desde la primera recepción. Dimensiona por intervalos de secuencia para que los huecos también estén acotados.
- En cada tick local de 10 ms, entrega la trama esperada o un bloque de ceros del mismo tamaño. Si falta trama, incrementa un contador atómico de underrun con orden relajado. Avanza una posición en ambos casos para que una trama tardía no reproduzca audio obsoleto.
- Si una trama futura desborda la ventana, adelanta el borde de lectura lo suficiente para incluirla y descarta todas las tramas que queden detrás del nuevo borde. Cuenta el evento de overrun. Acota el trabajo a la capacidad al adelantar el cursor, incluso ante un salto grande de secuencia.
- Reinicia cursores y contenido al reconectar. Conserva por separado los contadores de diagnóstico acumulados y consulta su valor fuera del callback.

## Checklist

- [ ] Vector de bytes fijo con valores multibyte conocidos y payload PCM, compartido por ambos extremos.
- [ ] Lecturas partidas en cada offset, tramas concatenadas y EOF limpio frente a EOF truncado.
- [ ] Rechazo de magic, versión, codec, tasa, canales, cambios de formato dentro de la sesión y longitudes inválidas (incluido `u32::MAX`).
- [ ] Wrap de `u32::MAX` a cero, duplicados, tardías y distancia exacta de media vuelta.
- [ ] Underrun con bloque de silencio y contador, overrun que conserva las tramas más recientes, salto grande y reset en reconexión.
- [ ] Pruebas de propiedades de ida y vuelta para tramas válidas, segmentación equivalente y límite de tamaño de colas.
- [ ] Fuzz del parser incremental con bytes arbitrarios y EOF, verificando ausencia de panic y memoria acotada por los límites del framing.
