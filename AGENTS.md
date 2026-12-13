# CLAUDE.md

Proyecto **Nemo**: CLI en Rust que anonimiza o seudonimiza documentos sueltos o directorios y los convierte a Markdown para usarlos con un LLM. La especificación está repartida: `SPEC.md` es el índice (alcance, idioma, requisitos no funcionales y una tabla que dice en qué fichero de `docs/spec/` está cada área). Antes de empezar una tarea, lee `SPEC.md` y después **solo** los ficheros de `docs/spec/` de las áreas que toca. No leas toda la especificación si la tarea no lo necesita.

## Estructura

Workspace de Cargo:

```
crates/
  core/   # paquete `nemo-core`, librería: extracción, detección, sustitución, mapa, informe
  host/   # paquete `nemo-host`, librería compartida por cli y gui: PDF en proceso hijo, informe Markdown, modelos NER y OCR (estado e instalación), bloqueo del mapa, revert; red solo en `net`, detrás de `updater`
  cli/    # binario `nemo` (paquete `nemo-cli`, clap), solo orquesta llamadas a core y host
  gui/    # binario `nemo-gui` (paquete `nemo-gui`, Slint): asistente de 4 pasos (Documents → How to protect → Review → Save) y pantallas Models y Recover data, en castellano y catalán, sobre core y host
```

`core` no puede depender de `cli`, ni hacer E/S de terminal, ni leer variables de entorno. En el futuro habrá un crate `gui` (Slint) que usará `core` igual que la CLI. Por eso la API de `core` separa `analyze` y `apply`, informa del progreso con eventos y admite cancelación (ver `docs/spec/core-api.md`). Ten en cuenta esto desde la fase 1, aunque la CLI no lo aproveche todo.

## Orden de trabajo

Trabaja por fases y no empieces una nueva hasta que la anterior tenga los tests en verde:

1. Validadores (DNI, NIE, CIF, NSS, IBAN, Luhn) y reglas de detección, con tests.
2. Detección de nombres (diccionario + contexto) y resolución de solapamientos.
3. Sustitución con tokens coherentes y `revert`.
4. Extracción: txt/md/csv/tsv/json, después docx, xlsx y pdf.
5. CLI `process` con ficheros sueltos, recorrido de directorios e informe (`report.md`).
6. Mapa cifrado con `age` y modo `--pseudonymize`.
7. CI en GitHub Actions (Linux, macOS, Windows).
8. Publicación con `cargo-dist` (Homebrew y winget) y el comando `update` con verificación de firma.
9. NER local con `ort` y `nemo model install`.

## Reglas

- **Sin red**: ningún código puede hacer conexiones de red en tiempo de ejecución, excepto `update`, `model install`, `model status --check`, la instalación de modelos desde la interfaz gráfica y la comprobación y descarga de actualizaciones de la interfaz gráfica (ver «Actualizar desde la interfaz» en `docs/spec/gui.md`). El código de red vive solo en un módulo de red, detrás de la feature de Cargo `updater`, y `core` nunca depende de él.
- **Escrituras atómicas**: los ficheros de salida se escriben en un temporal y después se renombran.
- **Sin datos reales**: en tests, fixtures, ejemplos y comentarios, usa solo datos inventados.
- **No registrar valores detectados** en logs, errores, panics ni en el informe: solo tipos, recuentos y ubicaciones.
- **Errores**: `thiserror` en `core` y `anyhow` en `cli`. Nada de `unwrap()` ni `expect()` fuera de los tests.
- **Expresiones regulares**: usa el crate `regex`. Solo `fancy-regex` si es imprescindible, y justifícalo en un comentario.
- **Dependencias**: añade solo las necesarias, preferiblemente de Rust puro. Se admite código nativo solo si se enlaza de forma estática dentro del ejecutable, para que el usuario final nunca tenga que instalar runtimes, lenguajes ni librerías del sistema (por ejemplo, ONNX Runtime con `ort`).
- **Calidad**: `cargo fmt` y `cargo clippy -- -D warnings` sin avisos antes de dar una tarea por terminada.
- **Idioma**: todo en inglés: código, identificadores, comentarios, comandos y opciones de la CLI, mensajes, errores, logs, nombres de ficheros generados, informe y tokens. Solo la especificación (`SPEC.md` y `docs/spec/`) y este fichero están en castellano. Las reglas de detección buscan términos en castellano y catalán *dentro* de los documentos, pero se definen con identificadores en inglés.
- **Dudas**: si una decisión no está en la especificación, pregunta antes de inventarla. Al especificar algo nuevo, escríbelo en el fichero de su área en `docs/spec/`, no en `SPEC.md`.

## Comandos

```
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo run -p nemo-cli -- process --input tests/fixtures/input --output /tmp/anon
```