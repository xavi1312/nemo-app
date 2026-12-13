# Salida en el formato original

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

## Objetivo y alcance

Markdown es el formato adecuado cuando el destino es un LLM, pero no cuando el destino es una persona: se pierden la maqueta, los estilos y las cabeceras del documento. Para ese caso existe un segundo **modo de salida**, que conserva el formato y la maqueta del original.

- **Markdown** (por defecto): lo de siempre, para pasarlo a un LLM.
- **Mismo formato que el original**: cada `.docx` sale como `.docx`, cada `.odt` como `.odt` y cada `.pdf` como `.pdf`. El fichero se **reescribe por dentro**: solo cambian los valores sustituidos y lo que haya que quitar por privacidad (ver «Lo que no se lee, se quita»). No se regenera a partir del texto.
- En este modo, los demás formatos (`.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.xlsx` e imágenes) salen en Markdown, como en el modo por defecto. El informe indica el formato de salida de cada fichero.
- Nunca se convierte de un formato a otro (por ejemplo, de PDF a docx): sin un motor de maquetación, que exigiría un runtime externo como LibreOffice, la conversión no conserva la maqueta.
- El modo es único por ejecución: todos los ficheros siguen el mismo.

## Cómo se ocultan los valores

- **docx y odt**: con los mismos tokens que en Markdown (`[PERSON_01]`). En modo seudonimizar, los tokens van al mapa como siempre.
- **pdf**: con una **barra negra**. Se eliminan los glifos del valor del flujo de contenido de la página y en su lugar se dibuja un rectángulo negro del mismo tamaño. Así no se mueve nada del resto de la página y el valor no se puede recuperar copiando el texto de debajo. La barra es **irreversible**.
  - **Tamaño de la barra**: tan ancha como el avance de los glifos quitados y tan alta como el cuerpo de la fuente, desde un poco por debajo de la línea base. Un valor partido en varias líneas lleva una barra por línea.
  - El texto que sigue al valor en la misma operación conserva su posición.
- **Seudonimizar con PDF**: los PDF llevan barras igualmente. Sus valores no van al mapa, porque no se escribe ningún token, y el PDF no se puede revertir. Los demás ficheros de la ejecución se revierten como siempre. Se avisa antes de guardar (ver «Interfaz gráfica») y en el informe, con el número de PDF afectados. Un PDF que acaba saliendo en Markdown (ver «PDF que salen en Markdown») lleva tokens y va al mapa, como cualquier otro fichero en Markdown.
- **Por qué el PDF no lleva tokens**: un token casi nunca ocupa lo mismo que el valor, así que movería o taparía el texto de al lado, y las fuentes incrustadas en un PDF suelen incluir solo los glifos que usa el documento.

## Lo que no se lee, se quita

En Markdown, lo que el extractor no lee no llega a la salida. En este modo ocurre lo contrario: lo que no se lee se quedaría en la salida tal cual, con los datos personales que contenga. Por eso la regla es: **toda parte del fichero que Nemo no analiza se elimina o se vacía en la salida**. Nunca se copia sin analizar.

- **docx y odt**: metadatos del documento (autor, empresa, última modificación…), comentarios, texto eliminado con control de cambios, imágenes, y cualquier otra parte que el extractor no lea.
- **odt**, además: la miniatura de la primera página (`Thumbnails/`), que es una imagen del documento con los datos a la vista; las macros y los scripts; los formularios; los objetos incrustados; y `settings.xml`.
- **pdf**: metadatos (diccionario `Info` y XMP), anotaciones, campos de formulario, marcadores, ficheros adjuntos, imágenes, y cualquier otra parte que el extractor no lea. Entre ellas: JavaScript y acciones, miniaturas de página y la estructura de etiquetas, que repite el texto (`ActualText`, `Alt`); la salida pierde las etiquetas de accesibilidad. También los recursos de una página (fuentes, espacios de color, estados gráficos, sombreados, patrones y objetos de dibujo) que su contenido no usa.
- **PDF cifrados**: un PDF cifrado con contraseña de apertura vacía, que Nemo ya lee, sale **sin cifrar y sin restricciones** (de impresión, copia o edición). Las restricciones solo protegían el original. El informe lo indica.
- **Imágenes**: se quitan siempre, porque Nemo no analiza su contenido y pueden llevar datos personales (firmas, fotos, documentos escaneados, capturas). Las páginas de PDF escaneadas son un caso aparte (ver «PDF que salen en Markdown»).
  - **Dejan su hueco**: en lugar de la imagen queda un área en blanco del mismo tamaño y en la misma posición, para que no se mueva el texto ni cambie la paginación. En docx y odt, el marco de la imagen se conserva con sus dimensiones y la imagen se sustituye por una imagen en blanco. En pdf, simplemente no se dibuja.
  - El texto alternativo, el título y la descripción de la imagen también se quitan, porque nadie los ve y pueden incluir datos personales.
- El informe cuenta, por fichero, lo que se ha quitado y de qué tipo (por ejemplo, `3 comments, metadata`), nunca su contenido.
- **Nombres de fuente**: en docx y odt se conservan tal cual, sean o no fuentes conocidas, sin ningún filtro. Cambiarlos cambia el aspecto del documento, y que un nombre de fuente lleve datos personales es un riesgo mínimo que se acepta; si algún usuario encuentra un caso, se revisará.

## PDF que salen en Markdown

- Si un PDF tiene **alguna** página leída con OCR, el PDF entero sale en Markdown, como en el modo por defecto. No se puede hacer página a página, porque una página en Markdown no cabe dentro de un PDF.
- **Por qué**: en una página escaneada el texto está en los píxeles, y Nemo solo sabe lo que el OCR ha creído leer. Si el OCR lee mal un valor, no se detecta y en la imagen seguiría viéndose perfectamente, mientras que en Markdown quedaría un texto deformado. Es el único caso en que la salida fiel sería peor para la privacidad que Markdown.
- El informe indica que ese PDF ha salido en Markdown y por qué.
- Sin OCR (sin modelo o con `--no-ocr`), un PDF sin ninguna página con texto sigue siendo `needs OCR`, y las páginas sin texto de un PDF mixto se omiten como siempre. Esas páginas tampoco se pueden copiar a la salida sin analizar, así que un PDF mixto también sale en Markdown.
- **Lo que Nemo no sabe tachar con seguridad**: el PDF entero también sale en Markdown, y el informe dice por qué, si alguna página tiene:
  - texto con una fuente cuyos códigos de glifo Nemo no sabe separar (por ejemplo, una fuente Type3, o una fuente compuesta con una codificación que no reconoce);
  - texto dibujado con operadores que el extractor no lee (`'` y `"`);
  - texto dentro de un objeto de dibujo reutilizable (*Form XObject*) que alguna página dibuja (uno que no dibuja ninguna página se quita, como cualquier otro recurso sin usar);
  - un flujo de contenido con una compresión que Nemo no sabe leer;
  - texto cuyos glifos Nemo no sabe leer como texto (una fuente sin `ToUnicode`, o con códigos que no corresponden a ningún carácter): se vería en la salida sin haberse analizado;
  - una página cuyo texto es todo invisible, como la capa de texto de un escaneo reconocido con OCR: se trata como una página escaneada;
  - o texto que, leído para tachar, no coincide con el que se analizó.
  Nada de eso se puede copiar a un PDF sin analizar, y quitarlo cambiaría el documento sin avisar.
- **Límite conocido**: si el `ToUnicode` de una fuente miente (dibuja un dígito pero dice que es otra letra), Nemo analiza el texto que dice y no el que se ve. No se puede detectar sin dibujar la página.
- **Nombre del fichero**: un PDF que sale en Markdown conserva el nombre previsto con la extensión `.md` (`contrato.anon.pdf` pasa a ser `contrato.anon.md`), también cuando es un fichero suelto con `--output contrato.anon.pdf` o elegido en la interfaz gráfica. Ese nombre sigue las reglas de siempre (`--force`, nombres repetidos), y el informe y la interfaz indican el cambio. Con `--force`, si en el nombre previsto (`contrato.anon.pdf`) hay un fichero de una ejecución anterior, se borra, para que no quede junto al `.md` una salida antigua que podría mostrar valores que la nueva oculta. Nunca se borra una entrada: se compara la identidad del fichero, como en «Los originales no se tocan».

## Los originales no se tocan

- El original solo se **lee**. La salida es siempre un fichero nuevo, escrito de forma atómica dentro de `--output`.
- Ahora la salida de un fichero suelto puede tener la misma extensión que su entrada, así que la regla general se refuerza: **una salida nunca puede ser el mismo fichero que una entrada**, ni siquiera con `--force`. Se compara la identidad del fichero (dispositivo e inodo, o su equivalente en Windows) y no la ruta, para cubrir las rutas que solo se diferencian en mayúsculas y los enlaces simbólicos.

## CLI

- `nemo process … --keep-format`. Es un interruptor sin valor; sin él, la salida es Markdown como siempre.
- **Fichero suelto**: con `--keep-format` y una sola entrada de un formato que se puede reescribir, `--output` puede ser un fichero con la misma extensión que la entrada (`--input contract.docx --output contract.anon.docx`). Si la entrada no se puede reescribir, el fichero tiene que acabar en `.md`, como siempre.
- Una extensión de `--output` que no corresponde al modo (por ejemplo, `.docx` sin `--keep-format`, o `.pdf` con una entrada `.docx`) es un error de argumentos (código `1`). El modo nunca se deduce de la extensión.
- El informe sigue siendo Markdown (`report.md`, o `<name>.report.md` junto a un fichero suelto) en los dos modos.

## Entregas

Se implementa en tres entregas, cada una con su PR:

1. **Infraestructura y docx**: el modo de salida en `core`, el plan, la CLI y la interfaz gráfica; el mapa de origen (ver «API del núcleo»); la reescritura de docx; la comprobación de identidad de ficheros. Entregada.
2. **odt**: la entrada `.odt` (extracción) y su reescritura. Entregada.
3. **pdf**: la redacción con barras negras. Entregada.

## API del núcleo

- Cada extractor de un formato que se puede reescribir devuelve, junto al texto, un **mapa de origen**: para cada tramo del texto extraído, de qué parte del fichero viene (un *run* de un XML concreto, o una operación de texto de una página del PDF). El texto que el extractor añade por su cuenta (por ejemplo, `#` o `## Header`) no tiene origen.
- La reescritura recibe el original, el mapa de origen y las sustituciones ya decididas (tramo y token, o tramo y barra) y devuelve los bytes del fichero de salida, junto con los recuentos de lo que se ha quitado. La detección, la revisión, los tokens y el mapa no cambian.
- Un valor repartido entre varios *runs* se sustituye por un solo token, que va en el primer *run* y conserva su formato; los demás *runs* pierden su parte del valor.
- Si un valor no se puede situar en el original (no tiene origen), el fichero falla con un motivo que no incluye el valor, en lugar de escribirse con el valor dentro.

## Fuera de alcance por ahora

- `revert` sobre `.docx` y `.odt`: de momento solo revierte texto (ver «`revert`»).
- Tokens en PDF en lugar de barras.
- Salida en el formato original para `.xlsx`.
