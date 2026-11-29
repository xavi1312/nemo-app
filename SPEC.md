# Nemo — Especificación (fase CLI)

Herramienta de línea de comandos, escrita en Rust, que convierte documentos sueltos o directorios enteros en ficheros Markdown con los datos personales sustituidos, listos para pasarlos a un LLM. El objetivo es reducir al máximo los datos problemáticos según el RGPD/LOPDGDD.

Todo se procesa en local. **Procesar o revertir documentos nunca hace ninguna conexión de red.** La única excepción es el comando `update`, que solo se ejecuta cuando el usuario lo pide (ver «Actualizaciones»).

## Idioma

**Todo lo que forma parte del programa está en inglés**:
- código, identificadores y comentarios;
- comandos, opciones y variables de entorno;
- mensajes de la terminal, errores y logs;
- nombres de los ficheros generados y contenido del informe;
- tokens de sustitución.

Solo este documento de especificación está en castellano. Los datos que se detectan son españoles, así que las reglas sí buscan términos en castellano y catalán dentro de los documentos (por ejemplo, «paciente:» o «firmado por»), pero los identificadores del código que las definen siguen en inglés.

## Alcance de esta fase

Incluido:
- Extracción de texto: `.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.docx`, `.xlsx`, `.pdf` (solo PDF con texto, sin OCR).
- Detección por reglas con validación.
- Detección de nombres por diccionario y contexto (sin NER todavía).
- Sustitución por tokens coherentes entre ficheros.
- Modo anonimizar (por defecto) y modo seudonimizar (`--pseudonymize`), con la tabla de equivalencias cifrada.
- Comando para revertir.
- Informe de resultados.

Fuera de esta fase: ver «Ideas para el futuro» al final del documento.

## Comandos

```
nemo process --input <FILE|DIR>... --output <DIR|FILE.md> [--pseudonymize --map <FILE>] [--force] [--verbose]
nemo revert  --map <FILE> --input <FILE|DIR>... [--output <DIR|FILE>]
nemo update  [--check]
nemo --version
```

### Entrada y salida

- `--input` acepta **ficheros sueltos, directorios o una combinación**, y se puede repetir:
  ```
  nemo process --input contract.docx --output ./anon
  nemo process --input contract.docx --output contract.anon.md
  nemo process --input ./docs --output ./anon
  nemo process --input invoice.pdf --input ./reports --output ./anon
  ```
- **Fichero suelto**: si `--output` es un directorio, el resultado es `<output>/<name>.md`. Si `--output` termina en `.md` y hay **un único** fichero de entrada, se escribe exactamente en esa ruta. Con varias entradas, `--output` tiene que ser un directorio.
- **Directorio**: se recorre de forma recursiva y su estructura se replica en `--output`, por ejemplo `docs/a/contract.docx` → `anon/a/contract.md`. Si se pasa más de un directorio, cada uno se coloca en una subcarpeta con su nombre (`anon/docs/…`, `anon/reports/…`) para que no se mezclen.
- **Colisiones**: si dos entradas acaban con el mismo nombre de salida (incluso diferenciándose solo por mayúsculas), se añade un sufijo (`contract-2.md`) y se indica en el informe.
- **Informe**: si la salida es un directorio, se escribe `<output>/report.md`. Si es un fichero `.md`, el informe va al lado como `<name>.report.md`. En los dos casos, al acabar se muestra un resumen breve en la terminal. El contenido está detallado en «Informe».
- **Sobrescribir**: si `--output` ya contiene ficheros, o el fichero de salida ya existe, se aborta, salvo que se pase `--force`.
- **Directorios anidados**: ninguna ruta de salida puede quedar dentro de una de entrada, ni al revés.
- Al recorrer directorios se ignoran los ficheros y carpetas ocultos (los que empiezan por `.`, como `.DS_Store` o `.git`) y los enlaces simbólicos, para no entrar en bucles ni salir del directorio indicado.
- `report.md` está reservado en la raíz de la salida: si una entrada acabaría con ese nombre (por ejemplo `report.txt`), recibe sufijo (`report-2.md`).
- Las rutas del informe se muestran relativas al directorio de trabajo (con `..` si hace falta); si no comparten raíz (otra unidad en Windows), solo se muestra el nombre del fichero. Nunca se muestra la ruta absoluta, que incluiría el nombre de usuario.
- Todo lo que se procesa en una misma ejecución, sean ficheros o directorios, comparte la tabla de tokens: la misma persona tiene el mismo token en todas partes.

### Otras reglas

- `--pseudonymize` exige `--map`. El mapa **no puede** estar dentro de `--output`.
- La contraseña del mapa se pide de forma interactiva, sin mostrarla en pantalla. Como alternativa, se lee de la variable de entorno `NEMO_PASSWORD`, nunca de un argumento.
- Si el mapa ya existe, se carga y se amplía, para mantener los tokens entre ejecuciones.
- `revert` sustituye los tokens por los valores originales y avisa de los tokens que no encuentre en el mapa. Igual que `process`, acepta ficheros sueltos o directorios. Si no se indica `--output`, escribe `<name>.reverted.md` al lado del original, sin sobrescribirlo nunca.
- Códigos de salida:
  - `0`: todo correcto;
  - `1`: error que impide la ejecución (argumentos, permisos, contraseña);
  - `2`: completado, pero con ficheros fallidos o pendientes de OCR;
  - `130`: cancelado por el usuario (Ctrl+C).

## API del núcleo (pensada para la futura interfaz gráfica)

La CLI es solo una de las interfaces de `core`; la futura interfaz gráfica (Slint) usará la misma API. Por eso, desde la fase 1:

- **Detección y sustitución van separadas**:
  1. `analyze(input) -> Analysis`: extrae el texto y devuelve todas las detecciones, incluidas las dudosas. No escribe nada.
  2. El llamante puede modificar el `Analysis`: aceptar un dudoso, descartar una detección o añadir una a mano.
  3. `apply(analysis, &mut TokenMap) -> Output`: sustituye y genera el Markdown.
  
  La CLI ejecuta 1 y 3 seguidos; la interfaz gráfica mostrará el paso 2 para que el usuario revise.
- **Progreso**: las operaciones largas aceptan un `&dyn ProgressSink` (o un canal) que recibe eventos como `FileStarted { index, total, path }`, `PageProgress { page, total }`, `FileFinished { path, stats }` y `FileFailed { path, error }`. La CLI los muestra con una barra en la terminal (`indicatif`).
- **Cancelación**: las operaciones largas aceptan un `CancellationToken` (un `Arc<AtomicBool>` basta) que se comprueba entre ficheros y entre páginas. Si se cancela, se terminan de escribir los ficheros que ya estaban en curso, el resto no se toca y la función devuelve `Cancelled`. La salida nunca debe quedar con un fichero escrito a medias: se escribe en un fichero temporal y después se renombra.
- **Hilos**: `core` debe poder ejecutarse en un hilo aparte de la interfaz. Los tipos públicos tienen que ser `Send`.
- **Informe**: `core` genera el informe como una estructura de datos (`Report`), y la CLI la convierte a Markdown. Así la interfaz gráfica podrá mostrarlo con su propio formato.

## Detección

Cada detección es un `Hit { start, end, value, rule_id, category, confidence }`, con los offsets en bytes sobre el texto extraído.

`confidence` es un enum de tres niveles, no un número:
- `High`: la coincidencia ha pasado una validación (letra de control, módulo 97, Luhn) o es un formato inequívoco (email, JWT, clave PEM).
- `Medium`: coincide con el patrón, pero no tiene validación posible (teléfono, matrícula, dirección…).
- `Low`: dudosas (`uncertain`): nombres con puntuación por debajo del umbral e identificadores dudosos. No se sustituyen.

Solo se usa para desempatar solapamientos de igual longitud y para marcar las dudosas.

| Categoría (`category`) | Reglas | Validación |
|---|---|---|
| `identity` | DNI, NIE, CIF, NSS, pasaporte, matrícula | Letra o dígito de control (DNI/NIE/CIF), módulo 97 (NSS) |
| `contact` | email, teléfono (ES e internacional), dirección postal, coordenadas GPS | — |
| `financial` | IBAN, tarjeta de pago, BIC | Módulo 97 (IBAN), Luhn (tarjeta) |
| `person` | nombres de persona | Diccionario de nombres y apellidos + contexto (ver abajo) |
| `organization` | empresas con forma jurídica (S.L., S.A., S.C.P., etc.) | — |
| `health` | historia clínica / NHC / CIP, códigos CIE-10, texto tras «diagnóstico:», «tratamiento:», etc. | — |
| `legal` | n.º de expediente, NIG, autos, fecha de nacimiento | — |
| `secret` | claves de API conocidas, JWT, claves privadas PEM, cadenas de conexión, `password=`/`token=` | — |
| `technical` | IPv4, rutas de usuario (`C:\Users\…`, `/home/…`) | — |

Reglas generales:
- Una coincidencia que no pasa la validación **se descarta**, salvo que tenga una forma inconfundible.
- **Identificadores dudosos**: si una coincidencia tiene la forma inconfundible de un DNI, NIE, CIF o IBAN (DNI y NIE con la letra de control en mayúscula; CIF solo si el control es una letra, porque «letra + 8 cifras» también es la forma de facturas y referencias; IBAN con el código de país en mayúsculas y la longitud del registro de su país, por ejemplo 24 en España) pero el control no cuadra, no se descarta. Se registra como dudosa (`confidence: Low`), no se sustituye y aparece en «Revisar» del informe, sin mostrar el valor. Un DNI mal copiado sigue siendo de una persona. El NSS y las tarjetas no entran aquí: un número de 12 a 19 cifras puede ser cualquier cosa.
- Si dos detecciones se solapan, gana la más larga; si son iguales de largas, la de mayor confianza. Si también empatan en confianza, gana la de la regla que va antes. La ganadora conserva su regla y su categoría, pero su tramo se amplía hasta cubrir todo el grupo de detecciones solapadas, para que ningún trozo de un dato seguro quede sin sustituir. Las dudosas (`Low`) no compiten: solo se conservan si no se solapan con ninguna detección que se vaya a sustituir, para que una duda nunca tape un dato seguro.
- **Nombres**: se buscan secuencias de 1 a 5 palabras que empiecen por mayúscula. Entre ellas pueden ir partículas (`de`, `del`, `la`, `las`, `los`, `y`, `i`, también en mayúsculas en textos en mayúsculas), como en «María de la Cruz», «MARÍA DE LA CRUZ» o «Puig i Ferrer». La puntuación y los saltos de línea cortan la secuencia. Una conjunción (`y`, `i`) seguida de un nombre de pila empieza otro nombre («Laura García y Juan Pérez» son dos personas), pero seguida de un apellido no («Puig i Ferrer» es un solo nombre); tampoco cuando detrás solo queda una palabra que además es apellido, porque es el segundo apellido («Puig i Martí»). Una secuencia de más de 5 palabras se parte por todas sus conjunciones, que suelen unir dos nombres distintos, y la etiqueta del primero vale también para los siguientes («Paciente: Juan Pérez y Ana López»); lo que siga teniendo más de 5 palabras se marca como dudoso, nunca se descarta. Si la secuencia empieza una frase (o una línea) con palabras que no están en el diccionario seguidas de un nombre de pila, esas palabras se recortan: en «Llamó Juan Pérez» el nombre empieza en «Juan». Nunca se recorta tras un tratamiento o una etiqueta, ni en mitad de una frase («Paciente: Nayzorith María López» conserva «Nayzorith»), y lo recortado se registra como dudoso para que nunca desaparezca en silencio. Cada una se puntúa:
  - +2 si contiene un nombre del diccionario.
  - +2 si contiene un apellido.
  - +3 si va precedida de un tratamiento (Sr., Sra., D., Dña., Dr., Dra.).
  - +3 si va precedida de una etiqueta (`paciente:`, `titular:`, `firmado por`…).
  
  Se descartan las palabras comunes (lista de exclusión). Una misma palabra no puede sumar como nombre y como apellido a la vez: «Martín» solo vale 2. Una secuencia con 0 puntos no es una detección. El umbral es **4**: por ejemplo, «Juan Pérez» (2 + 2) se sustituye, pero «Juan» solo (2) no. Si la puntuación queda por debajo del umbral, la detección va al informe como **dudosa** (`uncertain`) y no se sustituye. El diccionario es un fichero de datos dentro del crate, no está incrustado en el código.
- **Diccionario de nombres**: se construye a partir de las estadísticas públicas de nombres y apellidos del INE (licencia CC BY 4.0), citando la fuente en un `README` junto a los datos. No se usa Idescat: sus datos salen del mismo Padrón y solo añadirían nombres muy raros. Formato: ficheros de texto UTF-8, una entrada por línea, ya normalizada (minúsculas, sin acentos): `data/given_names.txt`, `data/surnames.txt` y `data/common_words.txt` (lista de exclusión, escrita a mano). Las dos primeras las genera la herramienta `tools/dictgen` a partir de los Excel del INE, que no se guardan en el repositorio: parte los nombres compuestos en palabras, quita las partículas y conserva las palabras que llevan al menos 1.000 personas (unos 2.000 nombres y 4.400 apellidos).
- **Limitación conocida**: con el diccionario del INE, algunos topónimos suman nombre y apellido y se sustituyen como persona («Puerto Rico», «Camino Real»). Se acepta: sacar esas palabras del diccionario dejaría sin sustituir apellidos frecuentes como «Río» o «Sierra». Ante la duda, sustituir de más es preferible a filtrar un dato.
- **Etiquetas de salud** (`diagnóstico:`, `tratamiento:`…): se sustituye el texto desde la etiqueta hasta el final de la línea.
- Cada regla tiene la protección de que el crate `regex` siempre tarda un tiempo lineal. Solo se usa `fancy-regex` donde sea imprescindible, y nunca con patrones que proporcione el usuario.

## Sustitución

- **Tokens numerados por tipo**, en inglés: `[PERSON_01]`, `[ORG_01]`, `[EMAIL_03]`, `[PHONE_02]`, `[ADDRESS_01]`… Los identificadores españoles conservan su sigla, porque es su nombre propio: `[DNI_01]`, `[NIE_01]`, `[NSS_01]`, `[IBAN_01]`.
- **Coherencia**: el mismo valor normalizado (en minúsculas, sin acentos, sin espacios ni guiones) recibe **el mismo token en todos los ficheros** de una ejecución, y entre ejecuciones si se usa el mismo mapa.
- **Numeración determinista**: los ficheros se ordenan por ruta antes de asignar tokens y, dentro de cada fichero, las detecciones se numeran por orden de aparición. Así la misma entrada produce siempre los mismos tokens, aunque la extracción se haga en paralelo. Cada tipo de token tiene su propio contador, con dos dígitos como mínimo (`[PERSON_01]` … `[PERSON_99]`, `[PERSON_100]`).
- **Tipos de token por regla**:

  | Categoría | Regla | Token |
  |---|---|---|
  | `identity` | DNI / NIE / CIF / NSS | `[DNI_01]` / `[NIE_01]` / `[CIF_01]` / `[NSS_01]` |
  | `identity` | pasaporte / matrícula | `[PASSPORT_01]` / `[PLATE_01]` |
  | `contact` | email / teléfono / dirección / coordenadas | `[EMAIL_01]` / `[PHONE_01]` / `[ADDRESS_01]` / `[GPS_01]` |
  | `financial` | IBAN / tarjeta / BIC | `[IBAN_01]` / `[CARD_01]` / `[BIC_01]` |
  | `person` | nombre | `[PERSON_01]` |
  | `organization` | empresa | `[ORG_01]` |
  | `health` | NHC / CIP / CIE-10 / texto tras etiqueta | `[NHC_01]` / `[CIP_01]` / `[ICD10_01]` / `[HEALTH_01]` |
  | `legal` | expediente y autos / NIG / fecha de nacimiento | `[CASE_01]` / `[NIG_01]` / `[BIRTHDATE_01]` |
  | `secret` | cualquier secreto | `[SECRET_01]` |
  | `technical` | IPv4 / ruta de usuario | `[IP_01]` / `[USERNAME_01]` |

  En `password=`/`token=` solo se sustituye el valor, no la clave. En las rutas de usuario solo se sustituye el nombre de usuario: `C:\Users\[USERNAME_01]\Documents`.
- **No se usan hashes** del valor como token. Si en el futuro hace falta, será con HMAC-SHA256 y una clave secreta, nunca con un hash sin clave.
- La coherencia se calcula por tipo de token: el mismo valor normalizado dentro del mismo tipo comparte token. Excepciones a la normalización: los secretos y los nombres de usuario se comparan tal cual (`Hunter2` y `hunter2` son contraseñas distintas), y los emails solo sin distinguir mayúsculas (`juan-perez@` y `juanperez@` son direcciones distintas). El mapa guarda la primera forma que aparece.
- Solo se sustituyen las detecciones `Medium` y `High`; las dudosas quedan en el texto tal cual. Una detección añadida a mano con una regla desconocida usa un tipo según su categoría (`[ID_01]`, `[CONTACT_01]`…).
- `revert` reconoce como token cualquier `[TIPO_NN]` (tipo en mayúsculas y al menos dos dígitos). Los que no están en el mapa se dejan igual y se avisan. Ojo: si el documento original ya contenía algo con forma de token, `revert` también intentará sustituirlo.

## Mapa (modo seudonimizar)

- Contenido: `token → { value, kind, category }`, más metadatos (versión y fecha).
- Se serializa en JSON y se cifra con el crate `age`, con una frase de contraseña (scrypt).
- En modo anonimizar, el mapa solo existe en memoria y se descarta al acabar.

### Decisiones de implementación

- **Formato**: JSON `{format: "nemo-map", version, created, updated, entries}`, cifrado entero con `age` (scrypt). Fuera del cifrado no queda nada legible: ni valores, ni tipos, ni categorías. Se escribe de forma atómica.
- **Contraseña**: se lee de `NEMO_PASSWORD` o se pide en la terminal sin mostrarla. Si el mapa es nuevo, se pide dos veces para confirmarla. Una contraseña vacía se rechaza. El mapa se carga **antes** de procesar nada, para que una contraseña incorrecta falle en el acto (código `1`).
- **Ubicación**: además de no poder estar dentro de `--output`, el mapa no puede coincidir con una entrada, una salida ni el informe.
- **Cancelación**: si se cancela con Ctrl+C, el mapa se guarda igualmente antes de salir, porque las salidas ya escritas usan sus tokens.
- **Bloqueo**: mientras una ejecución usa un mapa, existe `<mapa>.lock` junto a él. Otra ejecución con el mismo mapa se niega a arrancar, porque las dos continuarían la misma numeración y el último guardado pisaría al otro. El bloqueo se borra al terminar; si un proceso muere de forma abrupta y lo deja, el mensaje indica qué fichero borrar.
- **Informe**: el modo aparece como `pseudonymize (map used)`, sin la ruta del mapa.

### `revert`

- Solo revierte texto: `.md`, `.markdown` y `.txt`. Los demás ficheros se omiten con un aviso.
- Sin `--output`, escribe `<nombre>.reverted.md` junto a cada entrada. Si ese fichero ya existe, no lo toca y lo avisa. Al recorrer un directorio se ignoran los `*.reverted.md` de ejecuciones anteriores.
- Con `--output`, sigue las mismas reglas que `process` (estructura replicada, colisiones, rutas anidadas, no sobrescribir).
- En la terminal muestra cada fichero con los tokens desconocidos (los tokens no son datos personales), nunca valores. Sale con `2` si algún fichero no se pudo revertir.

## Extracción

- **docx**: `zip` + `quick-xml`. Párrafos, títulos (convertidos a `#`), listas (`-`) y tablas (en Markdown), además de cabeceras, pies de página y notas.
- **xlsx**: `calamine`. Una sección `## <nombre de la hoja>` por hoja, con su tabla en Markdown.
- **pdf**: `pdf-extract` (Rust puro; descartado `pdfium-render` porque necesita una librería del sistema). Si un PDF no tiene texto, se registra en el informe como `needs OCR`.
- **csv/tsv**: detectar automáticamente el separador (`,` `;` `\t`) y la codificación (UTF-8 con o sin BOM, o Windows-1252), y convertirlo en una tabla Markdown.
- **Normalización**: saltos de línea a LF, eliminar los caracteres de anchura cero y reducir las líneas en blanco consecutivas.
- **Límites contra zip bombs**: máximo 2000 entradas, 60 MB por entrada y 150 MB descomprimidos en total.
- Si un fichero falla (formato no soportado, corrupto o bloqueado), **no se detiene la ejecución**: se registra en el informe y se sigue con el siguiente.

### Decisiones de implementación

- **pdf**: se usa `pdf-extract` (Rust puro, sin librerías del sistema), página a página, para poder informar del progreso y cancelar entre páginas. Un PDF es `needs OCR` cuando ninguna de sus páginas tiene texto. Los PDF cifrados con contraseña de usuario vacía se descifran; los demás se registran como protegidos. Como `pdf-extract` puede hacer *panic* con ficheros mal formados, cada llamada se aísla para que ese fichero falle solo. Si falla una página concreta, se omite, se sigue con las demás y se cuenta (`skipped_parts`) para el informe; el PDF solo falla si no se puede leer ninguna página. Lo mismo vale para una hoja de xlsx que no se pueda leer.
- **docx**: los títulos se reconocen por el nombre interno del estilo (`heading 1`…, `Title`), que no cambia con el idioma de Word, y por el nivel de esquema. Las tablas anidadas se aplanan dentro de su celda. Los cuadros de texto se extraen como párrafos propios sin perder el texto que los rodea, y la copia alternativa que Word guarda en `mc:Fallback` no se extrae para no duplicar contenido. Después del cuerpo van, si existen, las secciones `## Header`, `## Footer`, `## Footnotes` y `## Endnotes`. El texto eliminado con control de cambios no se extrae.
- **xlsx**: las fechas se escriben como `dd/mm/aaaa` (o `dd/mm/aaaa hh:mm`), no como el número de serie de Excel, que escondería las fechas de nacimiento. Las hojas vacías se omiten.
- **json**: se valida y se conserva tal cual, dentro de un bloque de código ` ```json `.
- **Codificaciones**: además de UTF-8 y Windows-1252, se aceptan UTF-16 con BOM. Además de los caracteres de anchura cero, se elimina el guion suave (U+00AD), que también es invisible y puede partir un nombre o un DNI.
- **Ficheros protegidos**: un docx o xlsx con contraseña (contenedor OLE en vez de zip) se registra como protegido.
- **Límites**: se cuentan los bytes realmente descomprimidos, nunca los que declara la cabecera del zip. En xlsx se comprueban todas las entradas antes de que `calamine` las abra.
- **Privacidad de los mensajes**: los errores de extracción solo dicen el tipo de fallo, nunca contenido del documento. La CLI no debe instalar un logger que reenvíe los logs de las dependencias, y debe silenciar el mensaje de los *panics* atrapados, porque ambos podrían incluir texto del documento.
- **Limitación conocida (bombas PDF)**: `lopdf` descomprime los flujos del PDF sin límite de tamaño, así que un PDF preparado para inflarse a varios GB puede agotar la memoria. Un fallo de memoria aborta el proceso y no se puede atrapar dentro de él. Por eso la CLI extrae cada PDF en un proceso hijo (ver «Decisiones de la CLI»): si revienta, solo muere ese proceso y el fichero se registra como fallido.

## Informe

El informe sirve para que el usuario sepa qué se ha hecho, qué tiene que revisar y qué ha fallado, **sin que el propio informe contenga datos personales**. Puede acabar subido al LLM junto con el resto de la salida, así que nunca incluye valores detectados ni rutas de usuario completas.

### Secciones

1. **Encabezado**:
   - versión de la herramienta, fecha y hora;
   - modo (`anonymize` o `pseudonymize`) y opciones usadas;
   - entradas, con rutas relativas al directorio desde donde se ejecuta y sin el nombre de usuario;
   - si hay mapa, se indica que se ha usado, **pero no su ruta**.
2. **Resumen**:
   - ficheros procesados, omitidos, fallidos y pendientes de OCR;
   - detecciones por categoría;
   - número de entidades distintas (por ejemplo, «14 personas distintas en 9 ficheros»).
3. **Revisar** (va arriba, porque es lo importante):
   - **Detecciones dudosas no sustituidas**. Para cada una: fichero, línea y columna **en el texto extraído**, categoría, motivo (por ejemplo, `low score: 2/4, no title or label` o `checksum failed: dni`) y un fragmento de contexto en el que el valor dudoso aparece como `«?»`. La ubicación permite al usuario abrir el original y decidir.
   - **Avisos de categorías especiales**: si se han detectado datos de salud, se avisa de que son una categoría especial del art. 9 RGPD y conviene revisar el texto libre del documento.
   - **Ficheros sin ninguna detección**. No es un error, pero un informe médico o un contrato sin detecciones es sospechoso: suele ser señal de un PDF escaneado o de un formato mal extraído.
4. **Detalle por fichero**: una tabla con la entrada (ruta relativa), la salida, el estado (`ok`, `failed`, `needs OCR`, `skipped`, `renamed`) y el número de detecciones por categoría.
5. **Errores y omisiones**: el fichero y el motivo, como formato no soportado, fichero corrupto, bloqueado por otro programa, límite de tamaño superado o PDF sin texto.
6. **Renombrados**: colisiones resueltas con sufijo (`contract.docx` → `contract-2.md`).
7. **Aviso final**: la herramienta reduce el riesgo, pero no garantiza la anonimización; hay que revisar los documentos antes de compartirlos.

### Ejemplo

```markdown
# Nemo report

- Version: 0.1.0 · 2026-11-28 14:53
- Mode: pseudonymize (map used)
- Inputs: docs/, invoice.pdf

## Summary

| Files | Count |
|---|---|
| Processed | 18 |
| Failed | 1 |
| Needs OCR | 2 |

| Category | Detections | Distinct |
|---|---|---|
| person | 57 | 14 |
| identity | 23 | 11 |
| contact | 31 | 12 |
| health | 6 | 6 |

## Needs review

### Uncertain detections (not replaced)

| File | Line:Col | Category | Reason | Context |
|---|---|---|---|---|
| docs/report-03.md | 12:31 | person | low score: 2/4, no title or label | "…visited by «?» on Monday…" |

### Special categories

- Health data detected in 4 files (art. 9 GDPR). Review free text.

### Files without detections

- docs/scan-2024.pdf (possibly scanned)

## Files

| Input | Output | Status | person | identity | contact | health |
|---|---|---|---|---|---|---|
| docs/contract.docx | docs/contract.md | ok | 4 | 2 | 3 | 0 |

## Errors

- docs/old.doc: unsupported format (.doc). Save as .docx.

---
This tool reduces risk but does not guarantee anonymization. Review documents before sharing them.
```

### Terminal

Al acabar, la CLI muestra solo el resumen (ficheros y detecciones por categoría), el número de detecciones dudosas y la ruta del informe. Con `--verbose`, muestra también el progreso de cada fichero, igualmente sin mostrar ningún valor.


### Decisiones de la CLI

- **Códigos de salida**: un argumento incorrecto también sale con `1` (no con el `2` que usa `clap` por defecto, que aquí significa «completado con problemas»). Los ficheros omitidos por formato no soportado no cuentan como problema: solo los fallidos y los pendientes de OCR dan `2`.
- **PDF en un proceso aparte**: cada PDF se extrae con `nemo extract-worker <ruta>` (subcomando oculto). Si el proceso hijo revienta, tarda más de 5 minutos o produce más de 64 MiB de texto, se detiene y el fichero se registra como fallido; el límite de texto evita que el proceso padre se quede sin memoria con un PDF que se infla a un texto enorme. No se fija un límite duro de memoria en el hijo (no es portable entre sistemas). El hijo descarta su stderr y silencia sus *panics*.
- **Panics**: la CLI instala un *panic hook* que solo dice que ha habido un error interno, sin el mensaje, que podría citar contenido del documento. No se instala ningún logger.
- **Ctrl+C**: el primero cancela entre ficheros (o entre páginas de un PDF), termina de escribir el fichero en curso y sale con `130` sin escribir informe. Un segundo Ctrl+C sale en el acto con `130`; como las salidas se escriben de forma atómica, no queda ninguna a medias (como mucho, un fichero temporal oculto). En modo seudonimizar, en cambio, el segundo Ctrl+C no sale: avisa y espera a guardar el mapa, porque sin él las salidas ya escritas no se podrían revertir, y con un mapa existente una ejecución posterior reutilizaría esos números de token para otros valores. Si el proceso muere de forma abrupta (por ejemplo, con `kill -9`), el mapa no se guarda: es una limitación conocida.
- **Errores de escritura**: si no se puede escribir la salida de un fichero (disco lleno, permisos, un fichero que ocupa el lugar de una carpeta), ese fichero se registra como fallido y se sigue con los demás. Los ficheros temporales usan un nombre corto (`.nemo-<pid>-<n>.tmp`) para no superar el límite de longitud de nombre aunque la salida tenga un nombre muy largo.
- **El informe nunca sustituye una entrada**: si la ruta del informe coincide con un fichero de entrada, se rechaza la ejecución, también con `--force`.
- **Informe**: la fecha se escribe en UTC. La cabecera indica las opciones usadas (`--force`, `--verbose`) y las entradas tal como se pasaron, relativas al directorio de trabajo. En «Errores» también se avisa de las páginas o hojas que no se pudieron leer.
- **Progreso**: en una terminal se muestra una barra en stderr; con `--verbose`, una línea por fichero con el número de sustituciones y de dudosas. Los nombres de los ficheros sí aparecen (igual que en el informe), nunca los valores detectados.
## Actualizaciones

- **Publicación**: cada versión se publica en GitHub Releases mediante `cargo-dist`, que genera:
  - los ejecutables para Windows, macOS y Linux;
  - los instaladores;
  - la fórmula de Homebrew (en un *tap* propio);
  - el manifiesto para winget.
  
  El usuario puede actualizar con `brew upgrade` o `winget upgrade`.
- **Versionado y releases (implementado)**: siempre SemVer, sin elegir la versión a mano y sin IA. `release-please` lee los commits convencionales de `main` (`feat` → minor, `fix` → patch, cambio incompatible → major; por debajo de 1.0.0, un cambio incompatible sube la minor) y mantiene abierto un PR de release con la versión nueva y la entrada de `CHANGELOG.md`, generada de forma determinista a partir de los mensajes de los commits. Al fusionar ese PR se crea el tag `vX.Y.Z` y una GitHub Release en borrador; el workflow `release.yml` de `cargo-dist` se lanza por `workflow_dispatch` con ese tag (los tags creados con `GITHUB_TOKEN` no disparan otros workflows), compila los binarios de macOS (Intel y Apple Silicon), Linux (x86_64 y ARM64) y Windows, los adjunta con sus sumas de comprobación y los instaladores de shell y PowerShell, y publica la Release. La versión vive en `[workspace.package]` de `Cargo.toml`, y la actualiza `release-please`; como `release-please` no sabe actualizar `Cargo.lock`, el mismo workflow ejecuta `cargo update --workspace` en la rama del PR de release y sube el `Cargo.lock` resultante. Homebrew y winget quedan pendientes; de momento se instala con los instaladores de shell y PowerShell (`curl … | sh`).
- **`nemo update` (implementado)**: comando propio, en el módulo `update` de la CLI y detrás de la feature `updater` (activa por defecto), que:
  1. consulta la última versión en GitHub Releases y la compara con SemVer;
  2. descarga el archivo de su plataforma (`nemo-cli-<target>.tar.xz` o `.zip`) y su firma `.minisig`, solo por HTTPS y con tamaños máximos;
  3. **verifica la firma** con minisign (crate `minisign-verify`) y la clave pública de `minisign.pub`, que `build.rs` incrusta en el binario. Además, el comentario de confianza de la firma debe ser exactamente `nemo-cli <tag> <archivo>`: así una firma válida de una versión antigua no sirve para hacerla pasar por la última;
  4. extrae el ejecutable con límites de descompresión y solo entonces sustituye el actual (crate `self-replace`).
  
  Si la firma no es válida, aborta sin tocar nada. Un binario compilado sin `minisign.pub` se niega a actualizarse. El cliente HTTP es `ureq` con `rustls` (Rust puro, sin OpenSSL). El CI comprueba que ni `nemo-core` ni la CLI sin `updater` dependen de ningún crate de red.
- **Firma de las releases (implementado)**: el workflow `sign-release.yml` corre dentro de `release.yml` (un `global-artifacts-jobs` de `cargo-dist`) después de compilar y **antes** de que `host` publique la Release, para que nunca haya una Release publicada sin firmas. Firma cada archivo con la clave privada de los secretos `MINISIGN_SECRET_KEY` y `MINISIGN_PASSWORD`, comprueba cada firma contra `minisign.pub` y deja los `.minisig` para que `host` los suba. La clave privada solo la tiene el autor y GitHub. `cargo-dist` 0.34.0 genera mal la ruta de estos jobs (`$/.github/...`), así que en `release.yml` está corregida a mano y `allow-dirty = ["ci"]` lo permite. Con esa opción, `dist generate` no toca `release.yml`: para regenerarlo hay que quitarla, generar, restaurarla y repetir la corrección en cada job propio.
- **winget (implementado a falta del primer envío)**: el paquete `xavi1312.nemo` instala el `.zip` de Windows como paquete portable (`InstallerType: zip` + `NestedInstallerType: portable`), sin MSI. El job `publish-winget.yml` (un `post-announce-jobs` de `cargo-dist`) abre tras cada release un PR en `microsoft/winget-pkgs` con la acción `winget-releaser`. Necesita el secreto `WINGET_TOKEN` (token clásico con `public_repo`, dueño de un fork de `winget-pkgs`) y que la primera versión ya esté aceptada en `winget-pkgs`, porque la acción parte de ella; sin el secreto, el job no hace nada. El primer envío se hace a mano con `komac new`. `update` reconoce una instalación de winget porque el ejecutable está bajo `WinGet\Packages` (alcance de usuario o de máquina).
- `--check` solo informa de si hay una versión nueva, sin descargar nada.
- **Nunca se comprueban versiones automáticamente**: ni al arrancar ni al ejecutar `process` o `revert`. El comando `update` solo envía la petición de versión a GitHub; nunca envía datos de documentos ni del sistema.
- Si la herramienta se instaló con un gestor de paquetes (Homebrew o winget), `update` lo detecta por la ruta del ejecutable y muestra el comando del gestor (`brew upgrade nemo`, `winget upgrade xavi1312.nemo`) en vez de sustituirlo, para no dejar la instalación desincronizada.
- **Más adelante**: el modelo NER y los diccionarios tendrán una versión propia, independiente del ejecutable, para poder actualizarlos por separado.

## Requisitos no funcionales

- Multiplataforma: Windows, macOS y Linux. Se compila un ejecutable para cada uno.
- Rutas: compatibles con Windows (separador `\`, tildes y espacios, más de 260 caracteres) y con sistemas de ficheros que no distinguen mayúsculas. Si dos ficheros de salida coinciden sin tener en cuenta las mayúsculas, se añade un sufijo.
- Sin telemetría. Sin red, salvo el comando `update`. Nunca se escribe fuera de `--output` y `--map`.
- Ni los logs (`--verbose`) ni el informe muestran **nunca** valores detectados, solo tipos, recuentos y ubicaciones.

## Tests

- Fixtures en `tests/fixtures/` con **datos ficticios**: DNI, NIE e IBAN inventados pero válidos, nombres y direcciones inventados.
- Tests unitarios por validador, con casos válidos e inválidos, y por regla.
- Tests de integración: ejecutar `process` sobre las fixtures y comparar la salida con unos ficheros esperados (tests de snapshot con `insta`).
- Test de ida y vuelta: `process --pseudonymize` seguido de `revert` debe devolver el texto extraído original **una vez normalizado** (minúsculas, sin acentos). El mapa guarda una sola forma por token (la primera que aparece), así que «JUAN PEREZ» puede volver como «Juan Pérez».
- Tests de entrada y salida:
  - un fichero suelto hacia un directorio;
  - un fichero suelto hacia un `.md` concreto;
  - varios directorios;
  - una mezcla de ficheros y directorios;
  - colisiones de nombre, incluidas las que solo difieren en mayúsculas;
  - rechazo de rutas anidadas y de una salida `.md` con varias entradas.
- Test del informe: ningún valor de las fixtures (DNI, nombres, emails…) puede aparecer en `report.md`.
- Test de cancelación: si se cancela a mitad de un directorio, no debe quedar ningún fichero de salida escrito a medias.
- Test de red: comprobar que `process` y `revert` no abren ninguna conexión. Basta con que el código de red solo exista en el módulo de `update` y que una feature de Cargo permita compilar sin él.
- Test de actualización: un binario con una firma inválida debe rechazarse.
- CI en GitHub Actions con una matriz `ubuntu-latest`, `macos-latest` y `windows-latest`: `cargo fmt --check`, `cargo clippy -D warnings` y `cargo test`.

## Ideas para el futuro

**No forman parte del alcance actual. No hay que implementarlas ni preparar código específico para ellas.** Se listan solo para tenerlas en cuenta en el diseño general:

- **NER local con ONNX** (`ort` + `tokenizers`) para detectar nombres, organizaciones y lugares que las reglas no detectan.
- **Cabeceras de tabla como etiquetas**: en CSV y xlsx, usar la cabecera de la columna (`nombre`, `paciente`, `titular`…) como etiqueta de sus celdas, para que «Ana Zorbaldo» en la columna `nombre` sume los puntos de una etiqueta.
- **Reversión exacta**: guardar en el mapa todas las formas originales de cada valor (por ejemplo, con tokens de variante como `[PERSON_01.2]`) para que `revert` devuelva el texto exacto.
- **Generalización (`--generalize`)**, desactivada por defecto:
  - en texto libre: edades a rangos, municipios a comarca o provincia, fechas a mes o año;
  - en tablas: k-anonimato;
  - configuración por columnas con `--columns rules.toml`.
- **OCR** para PDF escaneados e imágenes (preferiblemente `ocrs`, en Rust puro).
- **Interfaz gráfica con Slint**, sobre la misma API de `core`, con revisión de los casos dudosos antes de exportar.
- **Salida en Word (.docx)** que conserve la maqueta del original, como alternativa a Markdown cuando el destino es una persona y no un LLM.
- **Revisión con un LLM local** (por ejemplo, vía Ollama) como segunda pasada para buscar datos personales que se hayan escapado. Nunca con un LLM remoto.
- **Versiones propias para el modelo NER y los diccionarios**, que se puedan actualizar sin cambiar de versión del ejecutable.
- **Traducción de los mensajes y del informe** (castellano, catalán) con un sistema de i18n. Por defecto, en inglés.