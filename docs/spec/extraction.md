# Extracción

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

- **docx**: `zip` + `quick-xml`. Párrafos, títulos (convertidos a `#`), listas (`-`) y tablas (en Markdown), además de cabeceras, pies de página y notas.
- **odt**: `zip` + `quick-xml`. Igual que docx: párrafos, títulos, listas, tablas, cabeceras, pies de página y notas.
- **xlsx**: `calamine`. Una sección `## <nombre de la hoja>` por hoja, con su tabla en Markdown.
- **pdf**: `pdf-extract` (Rust puro; descartado `pdfium-render` porque necesita una librería del sistema). Las páginas sin texto pasan por el OCR (ver «OCR»); sin OCR, un PDF sin ninguna página con texto se registra en el informe como `needs OCR`.
- **Imágenes** (`.png`, `.jpg`, `.jpeg`, `.tif`, `.tiff`): crate `image`, solo con el OCR (ver «OCR»).
- **csv/tsv**: detectar automáticamente el separador (`,` `;` `\t`) y la codificación (UTF-8 con o sin BOM, o Windows-1252), y convertirlo en una tabla Markdown.
- **Normalización**: saltos de línea a LF, eliminar los caracteres de anchura cero y reducir las líneas en blanco consecutivas.
- **Límites contra zip bombs**: máximo 2000 entradas, 60 MB por entrada y 150 MB descomprimidos en total.
- Si un fichero falla (formato no soportado, corrupto o bloqueado), **no se detiene la ejecución**: se registra en el informe y se sigue con el siguiente.

## Decisiones de implementación

- **pdf**: se usa `pdf-extract` (Rust puro, sin librerías del sistema), página a página, para poder informar del progreso y cancelar entre páginas. Una página no tiene texto cuando, sin espacios, queda vacía. Sin OCR, un PDF es `needs OCR` cuando ninguna de sus páginas tiene texto. Los PDF cifrados con contraseña de usuario vacía se descifran; los demás se registran como protegidos. Como `pdf-extract` puede hacer *panic* con ficheros mal formados, cada llamada se aísla para que ese fichero falle solo. Si falla una página concreta, se omite, se sigue con las demás y se cuenta (`skipped_parts`) para el informe; el PDF solo falla si no se puede leer ninguna página. Lo mismo vale para una hoja de xlsx que no se pueda leer.
- **docx**: los títulos se reconocen por el nombre interno del estilo (`heading 1`…, `Title`), que no cambia con el idioma de Word, y por el nivel de esquema. Las tablas anidadas se aplanan dentro de su celda. Los cuadros de texto se extraen como párrafos propios sin perder el texto que los rodea, y la copia alternativa que Word guarda en `mc:Fallback` no se extrae para no duplicar contenido. Después del cuerpo van, si existen, las secciones `## Header`, `## Footer`, `## Footnotes` y `## Endnotes`. El texto eliminado con control de cambios no se extrae.
- **odt**: los títulos son los `text:h` (con su nivel de esquema) y los párrafos con el estilo interno `Title`, que no cambia con el idioma de LibreOffice. Las tablas anidadas se aplanan dentro de su celda y los cuadros de texto se extraen como párrafos propios. Las cabeceras y los pies de página están en las páginas maestras de `styles.xml`. Después del cuerpo van, si existen, las secciones `## Header`, `## Footer`, `## Footnotes` y `## Endnotes`. No se extraen los comentarios ni el texto eliminado con control de cambios.
- **xlsx**: las fechas se escriben como `dd/mm/aaaa` (o `dd/mm/aaaa hh:mm`), no como el número de serie de Excel, que escondería las fechas de nacimiento. Las hojas vacías se omiten.
- **json**: se valida y se conserva tal cual, dentro de un bloque de código ` ```json `.
- **Codificaciones**: además de UTF-8 y Windows-1252, se aceptan UTF-16 con BOM. Además de los caracteres de anchura cero, se elimina el guion suave (U+00AD), que también es invisible y puede partir un nombre o un DNI.
- **Ficheros protegidos**: un docx o xlsx con contraseña (contenedor OLE en vez de zip) se registra como protegido. Un odt cifrado (su manifiesto lleva `manifest:encryption-data`) también.
- **Límites**: se cuentan los bytes realmente descomprimidos, nunca los que declara la cabecera del zip. En xlsx se comprueban todas las entradas antes de que `calamine` las abra.
- **Privacidad de los mensajes**: los errores de extracción solo dicen el tipo de fallo, nunca contenido del documento. La CLI no debe instalar un logger que reenvíe los logs de las dependencias, y debe silenciar el mensaje de los *panics* atrapados, porque ambos podrían incluir texto del documento.
- **Limitación conocida (bombas PDF)**: `lopdf` descomprime los flujos del PDF sin límite de tamaño, así que un PDF preparado para inflarse a varios GB puede agotar la memoria. Un fallo de memoria aborta el proceso y no se puede atrapar dentro de él. Por eso la CLI extrae cada PDF en un proceso hijo (ver «Decisiones de la CLI»): si revienta, solo muere ese proceso y el fichero se registra como fallido.
