# NER (entidades con un modelo local)

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

## Objetivo y alcance

- Detecta personas, organizaciones y lugares que las reglas no encuentran, sobre todo en texto libre (PDF, docx): nombres sin tratamiento ni etiqueta, organizaciones sin forma jurídica y topónimos.
- Complementa las reglas, no las sustituye: sus detecciones se juntan con las de las reglas antes de resolver solapamientos.
- Se ejecuta solo en local. Procesar documentos sigue sin hacer ninguna conexión de red; la red solo se usa para instalar el modelo cuando el usuario lo pide.

## Motor y modelo

- **Modelo**: `Davlan/xlm-roberta-base-ner-hrl`, en la exportación ONNX `tjruesch/xlm-roberta-base-ner-hrl-onnx`, cuantizado a INT8 (~278 MB). Licencia AFL-3.0 (el XLM-RoBERTa base es MIT). Etiquetas `PER`, `ORG`, `LOC` y `DATE`; `DATE` se ignora.
- **Motor**: crate `ort` 2.x (ONNX Runtime), enlazado de forma estática con su feature `download-binaries`. Se usa con `default-features = false` y solo `std`, `download-binaries` y `tls-rustls`, para no depender de OpenSSL. En macOS Intel, donde `ort` no publica binarios, el mismo paquete de modelo (INT8, firmado) se ejecuta con `tract-onnx` (Rust puro, sin hilos adicionales).
- **Tokenizador**: crate `tokenizers` con `default-features = false` y `fancy-regex` (Rust puro, sin oniguruma).
- ONNX Runtime es código nativo, pero queda dentro del ejecutable: el usuario no instala ningún runtime ni librería del sistema. En Linux solo añade `libstdc++` al enlazar, y `cargo tree -e normal` no muestra ningún crate de red.
- **Por qué `ort` salvo en macOS Intel** (donde se usa `tract`, Rust puro): medido en Linux x86_64 con 8 núcleos, 60 KB de texto (~20 páginas, 34 ventanas de 512 tokens) y el mismo modelo:

  | Variante | s/página | Memoria máxima |
  |---|---|---|
  | `ort` INT8, 8 hilos | 0,44 | 758 MiB |
  | `ort` INT8, 1 hilo | 1,23 | — |
  | `ort` FP32, 8 hilos | 0,61 | 2,1 GiB |
  | `tract` FP32, 1 hilo | 3,21 | 2,5 GiB |
  | `tract` INT8 | 8,58 | 841 MiB |

  Todas las variantes dieron las mismas detecciones. `tract` es entre 7 y 20 veces más lento. Se usa INT8 porque, con las mismas detecciones, es más rápido y usa casi un tercio de la memoria que FP32.
- **Plataformas** (el código las admite todas; solo se publican binarios de macOS Apple Silicon y Windows x86_64, que son los que prueba el CI):
  - **Linux** (x86_64 y ARM64): el ONNX Runtime precompilado exige **glibc 2.38 o superior** (Ubuntu 24.04+, Debian 13+, Fedora 39+). Los binarios de Linux se compilan en Ubuntu 24.04, y ese pasa a ser el mínimo de Nemo en Linux, también sin NER.
  - **Windows**: necesita el runtime de Visual C++ (`VCRUNTIME140.dll`, `MSVCP140.dll`); el ejecutable ya necesitaba `VCRUNTIME140.dll` antes del NER.
  - **macOS Apple Silicon**: `ort` solo publica binarios con CoreML, así que en macOS se activa su feature `coreml` (CoreML es parte del sistema).
  - **macOS Intel**: `ort` no publica binarios, así que ese target ejecuta el NER con `tract-onnx` (Rust puro) y el mismo paquete INT8. Es unas 20 veces más lento que `ort` (8,58 s/página en la tabla anterior) pero da las mismas detecciones, y el informe dice `NER: on (model …)` igual que en el resto de plataformas.
- **Resultado en fixtures inventadas**: el NER encontró 16/16 personas en castellano y 14/14 en catalán, frente a 11/16 y 6/14 de las reglas actuales, que tampoco encuentran organizaciones sin forma jurídica ni lugares.

## Activación

- `process` ejecuta el NER por defecto si hay un modelo compatible instalado. `--no-ner` lo desactiva.
- Sin modelo instalado, `process` funciona exactamente igual que sin NER: muestra una sola línea en la terminal que sugiere `nemo model install`, y la cabecera del informe lo indica. El código de salida no cambia.
- Si el modelo instalado está dañado o es incompatible, `process` aborta con código `1` y un mensaje que pide reinstalarlo. Nunca se pasa en silencio a usar solo las reglas.

## Inferencia

- El texto extraído se parte en ventanas de 512 tokens (510 del texto más `<s>` y `</s>`) que se solapan 64 tokens. Si un token cae en dos ventanas, se usa la predicción de la ventana en la que queda más centrado.
- Los offsets del tokenizador se traducen a offsets en bytes del texto extraído. Los offsets de *metaspace* pueden incluir el espacio inicial: se recorta.
- Agregación BIO con la etiqueta del primer subtoken de cada palabra.
- De los extremos de cada tramo se recortan la puntuación, las comillas y los artículos elididos del catalán y del castellano (`l'`, `d'`, con apóstrofo recto o tipográfico), para no absorber casos como `'Hospital`. Se descartan los tramos sin ninguna letra o de un solo carácter.
- Hilos: tantos como núcleos disponibles.
- El modelo se carga una sola vez por ejecución, y solo si hay al menos un fichero que analizar.

## Detecciones

| Etiqueta | `rule_id` | `category` | `confidence` | Token |
|---|---|---|---|---|
| `PER` | `ner_person` | `person` | `Medium` si la probabilidad media del tramo es ≥ 0,80; si no, `Low` | `[PERSON_01]` |
| `ORG` | `ner_org` | `organization` | igual que `PER` | `[ORG_01]` |
| `LOC` | `ner_location` | `location` (nueva) | siempre `Low` | `[LOCATION_01]` |

- Motivos en «Revisar»: `low confidence` para personas y organizaciones por debajo de 0,80, y `possible location` para los lugares.
- **El origen es transparente para el usuario**: una detección del NER y una de las reglas producen el mismo token, cuentan en la misma categoría del informe y sus motivos no mencionan el NER. El `rule_id` (`ner_*`) solo existe dentro de `core`, para desempatar y para los tests; nunca aparece en la salida ni en el informe.
- Las detecciones del NER se juntan con las de las reglas antes de resolver solapamientos y siguen las mismas normas: gana la más larga, el tramo se amplía a todo el grupo y una `Low` nunca tapa una que se sustituye. Las reglas `ner_*` van después de todas las demás, así que en un empate total gana la regla. Consecuencia: una persona `Medium` del NER puede cubrir un nombre del diccionario que quedó por debajo del umbral, y entonces se sustituye.
- **Organizaciones marcadas como lugar**: el modelo etiqueta a veces como `LOC` organizaciones que llevan un topónimo en el nombre («Hospital Comarcal de …»). Un tramo `LOC` se reclasifica como organización (`ner_org`, categoría `organization`, token `ORG`) cuando empieza por una palabra clave de organización y le sigue al menos otra palabra con alguna letra. Una palabra clave puede ser una sola palabra («Hospital») o una frase que tiene que aparecer entera («Centro de Salud»): «centro» suelto no es palabra clave, porque «Centro de Vallnova» suele ser un lugar. La comparación no distingue mayúsculas ni tildes, y el apóstrofo tipográfico equivale al recto. Su confianza sigue la regla de `ORG`: `Medium` si la probabilidad media del tramo es ≥ 0,80; si no, `Low` con el motivo `low confidence`.
  - Solo se mira la primera palabra: «Calle del Hospital» sigue siendo un lugar. Una palabra clave sola («Hospital») tampoco se reclasifica, porque no identifica nada.
  - Solo afecta a tramos que el NER ya marcó como `LOC`: nunca crea detecciones nuevas, y sin modelo no cambia nada.
  - Las palabras clave están en un fichero de datos del crate (`org_keywords.txt`), en castellano y catalán. Solo incluye organizaciones cuyo nombre delata dónde vive, estudia o se atiende alguien: hospitales, clínicas, centros de salud, ayuntamientos, escuelas, residencias, fundaciones, asociaciones… Las grandes instituciones públicas («Generalitat de Catalunya», «Ministerio de …», «Diputació de …») quedan fuera a propósito: no son datos personales y sustituirlas le quita contexto al LLM, así que siguen siendo lugares dudosos.
- **Tokens**: `ner_person` comparte el tipo `PERSON` con `person_name`, así que la misma persona recibe el mismo token venga de una regla o del NER. `ner_org` usa `ORG`. `ner_location` usa `[LOCATION_01]`, pero solo se sustituye si alguien acepta el lugar a mano (por ejemplo, al revisar en la interfaz gráfica).
- **Privacidad**: nunca se registran valores. El logging de ONNX Runtime se desactiva y no se instala ningún logger.

## API del núcleo

- El NER vive en `core`, detrás de la feature de Cargo `ner` (activa por defecto en la CLI).
- `core` recibe del llamante la ruta del directorio del modelo; nunca lee variables de entorno ni resuelve rutas del sistema.
- La detección pasa a ser cancelable y a informar del progreso: el `CancellationToken` se comprueba entre ventanas y se emite el evento nuevo `ProgressEvent::DetectionProgress { done, total }` (el enum es `#[non_exhaustive]`). Si se cancela a mitad de un fichero, no se escribe nada de ese fichero.
- `DetectError` gana variantes para los fallos al cargar el modelo, que nunca contienen texto de los documentos.
- El motor de inferencia está detrás de un trait interno, para que los tests puedan usar un motor falso.

## Paquete del modelo e instalación

- **Paquete**: release aparte en GitHub Releases, con su propio tag `model-ner-v<N>`, independiente de la versión del ejecutable. Contiene `nemo-ner-<N>.tar.xz` y su `.minisig`, firmado con la misma clave que el ejecutable. El comentario de confianza debe ser exactamente `nemo-ner-model <tag> <archivo>`, por el mismo motivo que en `update`.
- El `.tar.xz` incluye `model.onnx` (INT8), `tokenizer.json`, `manifest.json` y la licencia y atribución del modelo. `manifest.json` lleva `format` (entero; hoy `1`), `version` (texto, por ejemplo `"1"`), `labels`, `special_tokens` (`bos`, `eos`, `pad`), `source`, `license` y `files`, un objeto con el nombre de cada fichero y su `sha256` y `size`. Al cargar el modelo solo se comprueban la existencia y el tamaño de los ficheros; las SHA-256 se verifican al instalarlo.
- El ejecutable declara qué `format` de manifiesto admite y rechaza los demás.
- **Publicación**: workflow manual `.github/workflows/publish-model.yml`, con la versión `N` como entrada. `model/ner/package.py` descarga los ficheros fijados en `model/ner/sources.json` (revisión de Hugging Face, tamaño y SHA-256), añade la licencia y la atribución de `model/ner/` y genera el manifiesto y un `.tar.xz` reproducible. El workflow solo se ejecuta desde `main`, para que la clave de firma solo firme código revisado. Lo firma con los mismos secretos que `sign-release.yml`, lo instala con `nemo model install --from` en una compilación release (que solo confía en `minisign.pub`) y pasa los tests del modelo real. Solo si se marca `publish` crea la release, marcada como no `latest`, porque `nemo update` lee la última release de GitHub y esa debe ser siempre del ejecutable.
- **Comandos** (los mismos para el modelo de OCR; ver «OCR»). Sin argumento, cada comando actúa sobre todos los modelos (`ner` y `ocr`); con `ner` u `ocr`, solo sobre ese:
  - `nemo model install`: descarga el último paquete compatible (solo HTTPS y con tamaños máximos), verifica la firma, lo extrae con límites de descompresión, comprueba las SHA-256 del manifiesto y lo instala de forma atómica: lo extrae en un directorio temporal y después lo renombra. Sin argumento instala todos los modelos, uno detrás de otro; si alguno falla, sigue con los demás y sale con `1`. Con `--from <FILE>`, instala sin red un paquete descargado a mano, con las mismas comprobaciones (la firma `<FILE>.minisig` va al lado). El paquete dice en su manifiesto qué modelo es, así que `--from` no necesita el argumento; si se da y no coincide, se rechaza.
  - `nemo model status`: sin red, muestra una línea por modelo con la versión instalada o `not installed` (`NER model: 1`, `OCR model: not installed`). Con `--check`, pregunta a GitHub si hay un paquete compatible más nuevo, sin descargarlo.
  - `nemo model remove`: borra el modelo instalado; sin argumento, todos.
- **Ubicación**: directorio de datos del usuario, que resuelve la CLI: `$XDG_DATA_HOME/nemo/models` o `~/.local/share/nemo/models` en Linux, `~/Library/Application Support/nemo/models` en macOS y `%LOCALAPPDATA%\nemo\models` en Windows. Los ficheros del modelo NER van en la subcarpeta `ner` (`…/nemo/models/ner/manifest.json`), para dejar sitio a otros modelos; la instalación atómica renombra solo esa subcarpeta. Las variables con rutas relativas se ignoran, como pide la especificación XDG.
- **Red**: el código de red de `model install` y `model status --check` está en el mismo módulo de red y detrás de la misma feature `updater` que `update`. `nemo update` nunca toca el modelo.

## Informe

- Línea nueva en la cabecera: `NER: on (model <version>)`, `NER: off (no model installed)`, `NER: off (--no-ner)` o `NER: off (not available on this platform)` (para una compilación sin NER; ningún target de las releases la usa).
- Categoría nueva `location` en las tablas de detecciones.
- Los motivos `low confidence` y `possible location` aparecen en «Revisar», sin indicar que vienen del NER.

## Tests

- Unitarios con el motor falso: partición en ventanas, traducción de offsets, recorte de los extremos, nivel de confianza, combinación con las reglas y cancelación entre ventanas.
- Los de integración con el modelo real llevan `#[ignore]` por defecto y se ejecutan en un job de CI propio que instala el paquete firmado del modelo. Fixtures en castellano y catalán, solo con datos inventados.
- El CI compila con `ner` los 5 targets de `cargo-dist`. La comprobación de red sigue pasando para `nemo-core` con `ner`: `ort` descarga ONNX Runtime solo al compilar, como dependencia de compilación.

## Limitaciones conocidas

- Tamaño: ~280 MB en disco y ~800 MiB de memoria máxima.
- Velocidad: ~0,4–0,5 s por página con 8 núcleos.
- Algunas organizaciones salen como `LOC` («Hospital Comarcal de …»). Las que empiezan por una palabra clave de organización se reclasifican (ver «Organizaciones marcadas como lugar»); el resto queda como lugar dudoso, sin sustituir.
- El catalán funciona por transferencia entre idiomas: no estaba en los datos de entrenamiento del modelo.
- La descarga de ONNX Runtime al compilar hace depender la cadena de suministro del proyecto `ort`; por eso su versión se fija.
