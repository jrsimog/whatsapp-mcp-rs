# whatsapp-mcp-rs v0.3.0 — Consumo, Latencia y Métricas de Uso

Mediciones reales obtenidas en vivo sobre Linux `x86_64` con el binario compilado con perfil `--release` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`).

## Entorno de Medición

- **Sistema operativo:** Linux `x86_64` bajo `systemd --user`
- **Versión:** `whatsapp-mcp-rs v0.3.0`
- **Volumen real indexado en SQLite WAL + FTS5:**
  - **55,789 mensajes** (texto, audios, imágenes, stickers, videos y documentos)
  - **313 chats** (`@s.whatsapp.net`, `@lid`, `@g.us`)
  - **2,280 contactos**
  - **2,629 mapeos LID <-> teléfono** sincronizados automáticamente desde `session.db`

## Huella de Memoria, CPU y Disco

| Recurso | Valor Medido | Detalle |
| :--- | :--- | :--- |
| Binario release en disco | **25 MB** | Ejecutable único estático con Rustls y SQLite embebido |
| Daemon RAM privada real (`Private_Dirty`) | **6.1 MB** (`6,120 a 6,376 KB`) | Medido vía `/proc/<pid>/smaps_rollup` |
| Daemon RAM compartida/total (`PSS` / `RSS`) | **23.0 MB / 25.6 MB** | Incluye páginas mmap de SQLite y binario |
| Daemon `MemoryCurrent` en `systemd` cgroup | **8.5 MB** (`8,933,376 B`) | Pico inicial en arranque: **8.8 MB** (`9,199,616 B`) |
| Swap usado | **0 KB** | Tanto en daemon como en procesos MCP |
| CPU acumulada tras arranque + benchmark | **120 ms** (`0.0%` en reposo) | 17 a 19 hilos Tokio |
| Cliente MCP `stdio` RAM privada (`Private_Dirty`) | **6.9 MB** (`6,912 KB`) | `PSS`: **13.2 MB**, `RSS`: **19.8 MB** |
| Tamaño del `store/` en disco | **37.6 MB** | `messages.db` 23.55 MB + WAL 7.50 MB + `session.db` 6.53 MB |

## Arranque MCP y Costo Fijo en Contexto

| Métrica | Valor Medido | Detalle |
| :--- | :--- | :--- |
| Arranque en frío + `initialize` | **5.70 ms** | Transporte `stdio` JSON-RPC |
| `tools/list` | **1.18 ms** | 22 herramientas activas con annotations |
| Peso fijo de definiciones `tools/list` | **15,804 B** | ~**3,951 tokens** por sesión con `--toolsets all` |
| Modo `--toolsets core` | **11 herramientas** | Reduce el catálogo a solo herramientas de lectura |
| Streamable HTTP `/mcp` | **200 OK / 401 sin token** | Sesiones compartidas sobre HTTP loopback con validación Bearer |

## Latencia y Peso por Herramienta (55,789 Mensajes)

| Herramienta | Consulta de Prueba | Latencia | Payload | Tokens Estimados |
| :--- | :--- | ---: | ---: | ---: |
| `get_chat` | Metadatos por JID | **1.25 ms** | 224 B | ~56 |
| `get_last_interaction` | Último mensaje por JID | **1.31 ms** | 341 B | ~85 |
| `get_health` | Estado protocolo + conteos SQLite | **2.66 ms** | 438 B | ~109 |
| `list_messages` (por chat) | Últimos 20 mensajes de un chat | **2.63 ms** | 4.7 KB | ~1,173 |
| `get_message_context` | Contexto 5 antes + 5 después | **3.54 ms** | 2.0 KB | ~495 |
| `list_chats` (50 chats) | Orden `last_active`, sin broadcasts | **4.29 ms** | 10.8 KB | ~2,707 |
| `list_messages` (global recientes) | Últimos 20 mensajes globales | **4.55 ms** | 5.3 KB | ~1,332 |
| `get_usage_stats` | Telemetría ventana 24h | **4.75 ms** | 958 B | ~239 |
| `search_contacts` | Búsqueda con resolución LID | **8.88 ms** | 1.8 KB | ~440 |
| `list_messages` (FTS5 `"receta"`) | 20 coincidencias sobre 55.7k msgs | **15.39 ms** | 7.2 KB | ~1,792 |
| `list_messages` (FTS5 `"tramite"`) | Búsqueda sin tilde sobre 55.7k msgs | **25.49 ms** | 10.9 KB | ~2,715 |
| `list_messages` (FTS5 `"consulado"`) | 20 coincidencias sobre 55.7k msgs | **38.34 ms** | 11.2 KB | ~2,792 |

## Mejoras Internas Verificadas (v0.2.0 a v0.3.0)

- **Peso de binario:** de 46 MB a **25 MB** gracias a LTO y eliminación de símbolos de depuración.
- **RAM privada del cliente MCP `stdio`:** de 18.9 MB a **6.9 MB**.
- **Consumo de tokens en `list_messages`:** de ~41 KB a **7.2 a 11.2 KB** (~75% menos tokens por búsqueda FTS5) al hacer opcional el contexto vecinal y omitir campos `null` o URLs CDN internas.
- **Resolución de identidad:** de 0 a **2,629 mapeos `@lid`** sincronizados en solo lectura desde `session.db`, resolviendo nombres de contacto en ambas direcciones.
- **Portabilidad de desarrollador:** cambio a puerto `18785` con fallback automático a puerto libre y autodescubrimiento vía `.api_url`.

## Monitoreo Continuo Local

Consulta en cualquier momento el consumo en vivo y las estadísticas de uso acumuladas:

```bash
# Resumen tabular con RAM, CPU, disco y p50/p95 por herramienta
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --window-hours 24

# Salida JSON automatizable
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --json

# Auditoría de permisos, WAL, mapeos LID y salud del servicio
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
```
