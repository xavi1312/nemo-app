# OCR (texto de páginas escaneadas e imágenes)

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

## Objetivo y alcance

- Leer el texto de las páginas de PDF que no tienen texto y de las imágenes, para que pasen por la misma detección y sustitución que el resto. Sin OCR, un anexo escaneado dentro de un informe se quedaría sin anonimizar sin que nadie lo notara.
- En un PDF, solo pasan por el OCR las páginas sin texto (las que hoy dejan el PDF como `needs OCR` si lo son todas). Un PDF mixto, con páginas de texto y páginas escaneadas, se lee entero: unas con `pdf-extract` y otras con el OCR, en su orden.
- Imágenes: `.png`, `.jpg`, `.jpeg`, `.tif` y `.tiff`. Un TIFF de varias páginas se lee entero.
- Se ejecuta solo en local. Procesar documentos sigue sin hacer ninguna conexión de red; la red solo se usa para instalar el modelo cuando el usuario lo pide.

## Motor y modelo

- **Modelos**: PaddleOCR PP-OCRv5, el detector de texto `PP-OCRv5_mobile_det` (~4,6 MiB) y el reconocedor latino `latin_PP-OCRv5_mobile_rec` (~7,7 MiB) con su diccionario de 836 caracteres, en ONNX. Licencia Apache-2.0. PaddleOCR no publica en ONNX el reconocedor latino v5, así que se usa la conversión del proyecto `oar-ocr` (Apache-2.0), fijada por versión, tamaño y SHA-256.
- **Por qué no `ocrs`** (la opción prevista): su modelo solo reconoce ASCII. Sin tildes, `ñ`, `ç` ni `l·l`, «Muñoz» saldría como «Munoz», que empeora la detección de nombres y el Markdown que recibe el LLM. El diccionario latino de PaddleOCR tiene todos los caracteres del castellano y del catalán salvo `¡`.
- **Motor**: `tract-onnx` (Rust puro) en todas las plataformas, con un solo hilo. Con `ort` 2.0.0-rc.15 en macOS Apple Silicon el reconocedor daba texto erróneo a partir del tercer o cuarto carácter, incluso sin optimizaciones; `tract` da el texto exacto con el mismo modelo, y además da el mismo resultado en todas las plataformas. `tract` carga los modelos ignorando las formas intermedias y de salida que trae el ONNX (`with_ignore_output_shapes`, `with_ignore_value_info`).
- **Rasterizado de PDF**: `hayro` (Rust puro, Apache-2.0/MIT) dibuja a 300 dpi cada página sin texto. Decodifica también CCITT, JBIG2 y JPEG 2000, habituales en escaneos.
- **Resultado en la prueba de concepto** (informe inventado en castellano y catalán, A4 a 300 dpi, con ruido y desenfoque, como PNG, JPEG de calidad 70 y PDF escaneado): las 13 líneas, exactas, con todas las tildes, `ñ`, `ç`, `l·l`, `º`, `ª`, `¿` y `€`. Entre 1 y 2 s por página.

## Activación

- `process` pasa el OCR por defecto si hay un modelo de OCR compatible instalado. `--no-ocr` lo desactiva.
- Sin modelo (o con `--no-ocr`), todo funciona como antes: un PDF sin ninguna página con texto es `needs OCR` (código de salida `2`), las páginas sin texto de un PDF mixto se omiten y se cuentan en `skipped_parts`, y las imágenes se omiten como formato no soportado, con el motivo `image (OCR not available)`, sin cambiar el código de salida. Si no hay modelo instalado y hay algún fichero `needs OCR` o alguna imagen omitida, la terminal muestra una sola línea que sugiere `nemo model install ocr` (con `--no-ocr` no se sugiere nada).
- Si el modelo instalado está dañado o es incompatible, `process` aborta con código `1` y un mensaje que pide reinstalarlo, como con el NER. El proceso principal solo carga el modelo si hay imágenes; si solo hay PDF, comprueba el manifiesto, y el modelo lo carga el proceso hijo con la primera página sin texto. Si ahí no se puede cargar, ese PDF falla con `cannot load the OCR model` (código `2`), para no cargar el modelo en cada ejecución con PDF.

## Inferencia

- **Detección**: la imagen de la página se reduce para que su lado mayor no pase de 1600 píxeles (ajustado a múltiplos de 32) y se normaliza con la media y la desviación de ImageNet. El mapa de probabilidad se binariza a 0,3, se buscan las regiones conectadas, se descartan las de probabilidad media por debajo de 0,6 y cada región se amplía (*unclip*, factor 1,5) para recuperar el borde del texto. Las cajas son rectángulos alineados con los ejes.
- **Reconocimiento**: cada caja se recorta de la imagen original, se escala a 48 píxeles de alto conservando la proporción (hasta 3200 de ancho) y se normaliza a [-1, 1]. La salida se decodifica con CTC voraz: índice 0 en blanco, después los 836 caracteres del diccionario y por último el espacio.
- **Orden de lectura**: las cajas cuyo centro vertical cae dentro de otra forman una línea; las líneas van de arriba abajo y las cajas de cada línea, de izquierda a derecha, separadas por un espacio. Cada página da un bloque de texto, y las páginas se separan como en el resto de PDF.
- **Límites**: una imagen o página de más de 50 megapíxeles no se lee (se omite y se cuenta en `skipped_parts`, o falla si es la única). Una página de PDF muy grande se dibuja a la resolución que la deja por debajo de ese límite.
- Los modelos se cargan una sola vez por ejecución, y solo si hay algo que leer con OCR.

## API del núcleo

- El OCR vive en `core`, detrás de la feature de Cargo `ocr` (activa por defecto en la CLI), y añade `tract-onnx`, `hayro` e `image` como dependencias de esa feature.
- `core` recibe del llamante la ruta del directorio del modelo; nunca lee variables de entorno ni resuelve rutas del sistema.
- Cada página leída con OCR emite `PageProgress`, y el `CancellationToken` se comprueba entre páginas.
- `ExtractError` gana variantes para los fallos al cargar el modelo de OCR, que nunca contienen texto de los documentos.
- El motor de inferencia está detrás de un trait interno, para que los tests puedan usar un motor falso.

## Paquete del modelo

- Igual que el del NER (ver «Paquete del modelo e instalación»): release aparte con el tag `model-ocr-v<N>`, que contiene `nemo-ocr-<N>.tar.xz` y su `.minisig`, firmado con la misma clave que el ejecutable y con el comentario de confianza `nemo-ocr-model <tag> <archivo>`. Se instala en la subcarpeta `ocr` del directorio de modelos.
- El `.tar.xz` incluye `det.onnx`, `rec.onnx`, `dict.txt`, `manifest.json` y la licencia y atribución de PaddleOCR y de la conversión a ONNX. `manifest.json` es el del NER (`format` 1) con el campo nuevo `model` (`"ocr"`) y sin `labels` ni `special_tokens`. Un manifiesto sin `model` es del NER, que es como están publicados los paquetes del NER.
- **Publicación**: el mismo workflow `publish-model.yml`, con una entrada nueva para elegir el modelo. Los ficheros fijados están en `model/ocr/sources.json` y la licencia y la atribución, en `model/ocr/`.

## Informe

- Línea nueva en la cabecera: `OCR: on (model <version>)`, `OCR: off (no model installed)`, `OCR: off (--no-ocr)` o `OCR: off (not available on this platform)` (para una compilación sin OCR).
- Estado nuevo `ocr` en el detalle por fichero: procesado, pero con al menos una página leída con OCR. Cuenta como procesado en el resumen. Si además se renombró, el estado es `renamed`, y el fichero sigue apareciendo en «Ficheros leídos con OCR».
- La fila del resumen y la sección de «Revisar» solo aparecen con el OCR activo, así que un informe sin OCR no cambia.
- En «Revisar», la sección nueva **Ficheros leídos con OCR**: cada fichero con el número de páginas leídas con OCR. El OCR puede equivocarse en algún carácter y hacer que un dato no se detecte, así que conviene revisar esos ficheros.
- Nunca se registra el texto reconocido, ni en el informe ni en los logs.

## Tests

- Unitarios con el motor falso: selección de las páginas sin texto en un PDF mixto, decodificación CTC, orden de lectura, límites de tamaño y cancelación entre páginas.
- Los de integración con el modelo real llevan `#[ignore]` y se ejecutan en el job de CI que instala los modelos firmados, con imágenes y un PDF escaneado inventados en castellano y catalán.

## Limitaciones conocidas

- Velocidad: entre 1 y 2 s por página, con un solo hilo.
- Texto inclinado o girado: las cajas son rectángulos alineados con los ejes, así que un escaneo torcido unos grados se lee peor, y uno girado 90° no se lee. Tampoco se reconoce la escritura a mano.
- El diccionario no tiene `¡`.
- El decodificador de JBIG2 de `hayro` todavía está en desarrollo.
- `hayro` puede hacer *panic* o agotar la memoria con ficheros mal formados, así que los PDF se siguen leyendo en el proceso hijo (ver «Decisiones de la CLI»).
