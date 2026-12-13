# Nemo — Especificación

Herramienta, escrita en Rust, que convierte documentos sueltos o directorios enteros en ficheros Markdown con los datos personales sustituidos, listos para pasarlos a un LLM. El objetivo es reducir al máximo los datos problemáticos según el RGPD/LOPDGDD. Tiene una CLI (`nemo`) y una interfaz gráfica (`nemo-gui`) sobre el mismo núcleo.

Todo se procesa en local. **Procesar o revertir documentos nunca hace ninguna conexión de red.** Las únicas excepciones son `update` y `model install` / `model status --check`, que solo se ejecutan cuando el usuario los pide (ver «Actualizaciones» y «NER»), y la actualización de la interfaz gráfica, que por defecto pregunta a GitHub por la última versión al abrirse (ver «Actualizar desde la interfaz»).

## Cómo leer esta especificación

Este fichero es el índice: contiene lo que vale para todo el proyecto (idioma, alcance y requisitos no funcionales). El detalle de cada área está en `docs/spec/`. **Lee este fichero y después solo los de las áreas que toque la tarea.** Las referencias del tipo «ver «Revisión»» nombran una sección; la tabla de abajo dice en qué fichero está.

| Área | Fichero | Secciones que contiene |
|---|---|---|
| CLI | [`docs/spec/cli.md`](docs/spec/cli.md) | Comandos, Entrada y salida, Otras reglas (códigos de salida), Terminal, Decisiones de la CLI (PDF en un proceso aparte, panics, Ctrl+C) |
| API del núcleo | [`docs/spec/core-api.md`](docs/spec/core-api.md) | `analyze` / `apply`, revisión por valor y alta a mano, progreso, cancelación, hilos, `Report` |
| Detección | [`docs/spec/detection.md`](docs/spec/detection.md) | `Hit` y confianza, categorías y reglas, solapamientos, nombres y diccionario |
| NER | [`docs/spec/ner.md`](docs/spec/ner.md) | Motor y modelo, Activación, Inferencia, Detecciones (Organizaciones marcadas como lugar), Paquete del modelo e instalación, `nemo model` |
| OCR | [`docs/spec/ocr.md`](docs/spec/ocr.md) | Motor y modelo, Activación, Inferencia, Paquete del modelo |
| Lista de términos | [`docs/spec/terms.md`](docs/spec/terms.md) | Formato, Funcionamiento (proteger y conservar), CLI `--terms`, Privacidad |
| Salida en el formato original | [`docs/spec/keep-format.md`](docs/spec/keep-format.md) | Cómo se ocultan los valores, Lo que no se lee, se quita, PDF que salen en Markdown, Los originales no se tocan, `--keep-format` |
| Sustitución, mapa y `revert` | [`docs/spec/substitution.md`](docs/spec/substitution.md) | Tokens y coherencia, Mapa (modo seudonimizar), `revert` |
| Extracción | [`docs/spec/extraction.md`](docs/spec/extraction.md) | Extractores por formato, límites, ficheros protegidos, bombas PDF |
| Informe | [`docs/spec/report.md`](docs/spec/report.md) | Secciones de `report.md` y ejemplo |
| Actualizaciones | [`docs/spec/updates.md`](docs/spec/updates.md) | Publicación, versionado con `release-please`, `nemo update`, firma, winget (la actualización de la GUI está en «Interfaz gráfica») |
| Interfaz gráfica | [`docs/spec/gui.md`](docs/spec/gui.md) | Alcance, Diseño de referencia, Marco, Asistente, Models (en Preferences), Recover data, Revisión, Vocabulario y privacidad, Idioma de la interfaz, Icono de la aplicación, Instalador (`.dmg` de macOS), Actualizar desde la interfaz |
| Tests | [`docs/spec/tests.md`](docs/spec/tests.md) | Fixtures, snapshots, ida y vuelta, entrada y salida, privacidad del informe, red, CI |
| Ideas para el futuro | [`docs/spec/future-ideas.md`](docs/spec/future-ideas.md) | Fuera de alcance: no se implementan |

Al cambiar la especificación, edita el fichero del área. Si añades un área nueva, añade su fila a esta tabla.

## Idioma

**Todo lo que forma parte del programa está en inglés**:
- código, identificadores y comentarios;
- comandos, opciones y variables de entorno;
- mensajes de la terminal, errores y logs;
- nombres de los ficheros generados y contenido del informe;
- tokens de sustitución;
- textos de la interfaz gráfica, que se traducen al castellano y al catalán con gettext (ver «Idioma de la interfaz»).

Solo la especificación (este fichero y `docs/spec/`) está en castellano. Los datos que se detectan son españoles, así que las reglas sí buscan términos en castellano y catalán dentro de los documentos (por ejemplo, «paciente:» o «firmado por»), pero los identificadores del código que las definen siguen en inglés.

## Alcance

Incluido:
- Extracción de texto: `.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.docx`, `.odt`, `.xlsx`, `.pdf`.
- OCR local de PDF escaneados (las páginas sin texto) e imágenes (`.png`, `.jpg`, `.jpeg`, `.tif`, `.tiff`) con un modelo opcional que se instala aparte (`nemo model install`).
- Detección por reglas con validación.
- Detección de nombres por diccionario y contexto.
- NER local (personas, organizaciones y lugares) con un modelo opcional que se instala aparte (`nemo model install`).
- Sustitución por tokens coherentes entre ficheros.
- Modo anonimizar (por defecto) y modo seudonimizar (`--pseudonymize`), con la tabla de equivalencias cifrada.
- Lista de términos del usuario: valores que se sustituyen siempre y valores que nunca se sustituyen (`--terms`).
- Salida en Markdown o en el formato original (`--keep-format`).
- Comando para revertir.
- Informe de resultados.
- Interfaz gráfica (ver «Interfaz gráfica»).

Fuera del alcance: ver «Ideas para el futuro».

## Requisitos no funcionales

- Multiplataforma: Windows, macOS y Linux. Se compila un ejecutable para cada uno.
- Rutas: compatibles con Windows (separador `\`, tildes y espacios, más de 260 caracteres) y con sistemas de ficheros que no distinguen mayúsculas. Si dos ficheros de salida coinciden sin tener en cuenta las mayúsculas, se añade un sufijo.
- Sin telemetría. Sin red, salvo `update`, `model install`, `model status --check`, la instalación de modelos desde la interfaz gráfica y la comprobación y descarga de actualizaciones de la interfaz gráfica. Nunca se escribe fuera de `--output` y `--map`, salvo en el directorio del modelo, y solo con `nemo model install`, `nemo model remove` o la instalación desde la interfaz gráfica; en el fichero de preferencias de la interfaz gráfica (`gui-preferences.json`), que solo guarda el idioma, si se buscan actualizaciones al abrirla y la fecha de la última comprobación (ver «Idioma de la interfaz» y «Actualizar desde la interfaz»); al lado de `Nemo.app`, solo al instalar una actualización de la interfaz; y en la lista de términos, solo desde la interfaz gráfica y solo cuando el usuario lo pide (ver «Lista de términos»).
- Ni los logs (`--verbose`) ni el informe muestran **nunca** valores detectados, solo tipos, recuentos y ubicaciones.
