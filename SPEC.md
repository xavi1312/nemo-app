# Nemo — Especificación (fase CLI)

Herramienta de línea de comandos, escrita en Rust, que convierte documentos sueltos o directorios enteros en ficheros Markdown con los datos personales sustituidos, listos para pasarlos a un LLM. El objetivo es reducir al máximo los datos problemáticos según el RGPD/LOPDGDD.

Todo se procesa en local. **Procesar o revertir documentos nunca hace ninguna conexión de red.** Las únicas excepciones son `update` y `model install` / `model status --check`, que solo se ejecutan cuando el usuario los pide (ver «Actualizaciones» y «NER»), y la actualización de la interfaz gráfica, que por defecto pregunta a GitHub por la última versión al abrirse (ver «Actualizar desde la interfaz»).

## Idioma

**Todo lo que forma parte del programa está en inglés**:
- código, identificadores y comentarios;
- comandos, opciones y variables de entorno;
- mensajes de la terminal, errores y logs;
- nombres de los ficheros generados y contenido del informe;
- tokens de sustitución;
- textos de la interfaz gráfica, que se traducen al castellano con gettext (ver «Interfaz gráfica»).

Solo este documento de especificación está en castellano. Los datos que se detectan son españoles, así que las reglas sí buscan términos en castellano y catalán dentro de los documentos (por ejemplo, «paciente:» o «firmado por»), pero los identificadores del código que las definen siguen en inglés.

## Alcance de esta fase

Incluido:
- Extracción de texto: `.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.docx`, `.odt`, `.xlsx`, `.pdf`.
- OCR local de PDF escaneados (las páginas sin texto) e imágenes (`.png`, `.jpg`, `.jpeg`, `.tif`, `.tiff`) con un modelo opcional que se instala aparte (`nemo model install`).
- Detección por reglas con validación.
- Detección de nombres por diccionario y contexto.
- NER local (personas, organizaciones y lugares) con un modelo opcional que se instala aparte (`nemo model install`).
- Sustitución por tokens coherentes entre ficheros.
- Modo anonimizar (por defecto) y modo seudonimizar (`--pseudonymize`), con la tabla de equivalencias cifrada.
- Lista de términos del usuario: valores que se sustituyen siempre y valores que nunca se sustituyen (`--terms`).
- Comando para revertir.
- Informe de resultados.

Fuera de esta fase: ver «Ideas para el futuro» al final del documento.

## Comandos

```
nemo process --input <FILE|DIR>... --output <DIR|FILE> [--keep-format] [--pseudonymize --map <FILE>] [--terms <FILE>] [--no-ner] [--no-ocr] [--force] [--verbose]
nemo revert  --map <FILE> --input <FILE|DIR>... [--output <DIR|FILE>]
nemo update  [--check]
nemo model install [ner|ocr] [--from <FILE>]
nemo model status  [ner|ocr] [--check]
nemo model remove  [ner|ocr]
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
- **Sobrescribir**: si `--output` ya contiene ficheros, o el fichero de salida ya existe, se aborta, salvo que se pase `--force`. Una salida nunca puede ser el mismo fichero que una entrada, ni siquiera con `--force` (ver «Salida en el formato original»).
- **Formato de salida**: por defecto, Markdown. Con `--keep-format` se conserva el formato original de docx, odt y pdf (ver «Salida en el formato original»).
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
- **Revisión por valor**: aceptar, descartar o añadir a mano un dato afecta a todas sus apariciones en todos los ficheros de la ejecución. Para añadir uno a mano:
  - `find_occurrences(value, category, &[Analysis]) -> Result<Occurrences, ManualHitError>` busca todas las apariciones del valor en todos los análisis, sin modificar nada. `Occurrences` da el número de apariciones (`occurrences()`) y de ficheros afectados (`files()`), para que la interfaz pida confirmación («23 apariciones en 7 ficheros»), y los `Hit` de cada análisis (`hits()`).
  - `Occurrences::add_to(&mut [Analysis])` los añade a los mismos análisis en los que se buscaron. Si no son esos, o su texto ha cambiado, no añade nada y devuelve `StaleOccurrences`.
  - Una aparición coincide si comparte token con el valor según las reglas de coherencia de la sustitución: por defecto se ignoran mayúsculas, acentos, espacios y guiones, y los secretos se comparan de forma exacta. Solo cuentan palabras completas: «Ana» no coincide dentro de «Mariana», ni «Pérez» dentro de «Pérezgil».
  - Cada `Hit` añadido lleva `rule_id: "manual"` y `confidence: High`, así que se sustituye. Su tipo de token sale de la categoría (`[ID_01]`, `[CONTACT_01]`…); por eso un nombre de usuario o un email añadido a mano se compara con la normalización por defecto, no con la exacta de su regla.
  - Las apariciones que se solapan con otras detecciones también se añaden; `apply` vuelve a resolver los solapamientos. Una detección dudosa (`Low`) nunca tapa una manual.
  - Un valor vacío, o sin letras ni dígitos (solo espacios, guiones o puntuación), devuelve `EmptyValue`. Los errores nunca contienen el valor.
- **Progreso**: las operaciones largas aceptan un `&dyn ProgressSink` (o un canal) que recibe eventos como `FileStarted { index, total, path }`, `PageProgress { page, total }`, `FileFinished { path, stats }` y `FileFailed { path, error }`. La CLI los muestra con una barra en la terminal (`indicatif`).
- **Cancelación**: las operaciones largas aceptan un `CancellationToken` (un `Arc<AtomicBool>` basta) que se comprueba entre ficheros y entre páginas. Si se cancela, se terminan de escribir los ficheros que ya estaban en curso, el resto no se toca y la función devuelve `Cancelled`. La salida nunca debe quedar con un fichero escrito a medias: se escribe en un fichero temporal y después se renombra.
- **Hilos**: `core` debe poder ejecutarse en un hilo aparte de la interfaz. Los tipos públicos tienen que ser `Send`.
- **Informe**: `core` genera el informe como una estructura de datos (`Report`), y la CLI la convierte a Markdown. Así la interfaz gráfica podrá mostrarlo con su propio formato.

## Detección

Cada detección es un `Hit { start, end, value, rule_id, category, confidence }`, con los offsets en bytes sobre el texto extraído.

`confidence` es un enum de tres niveles, no un número:
- `High`: la coincidencia ha pasado una validación (letra de control, módulo 97, Luhn) o es un formato inequívoco (email, JWT, clave PEM).
- `Medium`: coincide con el patrón, pero no tiene validación posible (teléfono, matrícula, dirección…).
- `Low`: dudosas (`uncertain`): nombres con puntuación por debajo del umbral, identificadores dudosos, detecciones del NER poco seguras y lugares. No se sustituyen.

Solo se usa para desempatar solapamientos de igual longitud y para marcar las dudosas.

| Categoría (`category`) | Reglas | Validación |
|---|---|---|
| `identity` | DNI, NIE, CIF, NSS, pasaporte, matrícula | Letra o dígito de control (DNI/NIE/CIF), módulo 97 (NSS) |
| `contact` | email, teléfono (ES e internacional), dirección postal, coordenadas GPS | — |
| `financial` | IBAN, tarjeta de pago, BIC | Módulo 97 (IBAN), Luhn (tarjeta) |
| `person` | nombres de persona; NER (`ner_person`) | Diccionario de nombres y apellidos + contexto (ver abajo); probabilidad del modelo (ver «NER») |
| `organization` | empresas con forma jurídica (S.L., S.A., S.C.P., etc.); NER (`ner_org`, incluidos los lugares que empiezan por una palabra clave de organización) | Probabilidad del modelo, solo en el NER |
| `location` | lugares, solo con NER (`ner_location`) | — (siempre `Low`) |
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

## NER (entidades con un modelo local)

### Objetivo y alcance

- Detecta personas, organizaciones y lugares que las reglas no encuentran, sobre todo en texto libre (PDF, docx): nombres sin tratamiento ni etiqueta, organizaciones sin forma jurídica y topónimos.
- Complementa las reglas, no las sustituye: sus detecciones se juntan con las de las reglas antes de resolver solapamientos.
- Se ejecuta solo en local. Procesar documentos sigue sin hacer ninguna conexión de red; la red solo se usa para instalar el modelo cuando el usuario lo pide.

### Motor y modelo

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

### Activación

- `process` ejecuta el NER por defecto si hay un modelo compatible instalado. `--no-ner` lo desactiva.
- Sin modelo instalado, `process` funciona exactamente igual que sin NER: muestra una sola línea en la terminal que sugiere `nemo model install`, y la cabecera del informe lo indica. El código de salida no cambia.
- Si el modelo instalado está dañado o es incompatible, `process` aborta con código `1` y un mensaje que pide reinstalarlo. Nunca se pasa en silencio a usar solo las reglas.

### Inferencia

- El texto extraído se parte en ventanas de 512 tokens (510 del texto más `<s>` y `</s>`) que se solapan 64 tokens. Si un token cae en dos ventanas, se usa la predicción de la ventana en la que queda más centrado.
- Los offsets del tokenizador se traducen a offsets en bytes del texto extraído. Los offsets de *metaspace* pueden incluir el espacio inicial: se recorta.
- Agregación BIO con la etiqueta del primer subtoken de cada palabra.
- De los extremos de cada tramo se recortan la puntuación, las comillas y los artículos elididos del catalán y del castellano (`l'`, `d'`, con apóstrofo recto o tipográfico), para no absorber casos como `'Hospital`. Se descartan los tramos sin ninguna letra o de un solo carácter.
- Hilos: tantos como núcleos disponibles.
- El modelo se carga una sola vez por ejecución, y solo si hay al menos un fichero que analizar.

### Detecciones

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

### API del núcleo

- El NER vive en `core`, detrás de la feature de Cargo `ner` (activa por defecto en la CLI).
- `core` recibe del llamante la ruta del directorio del modelo; nunca lee variables de entorno ni resuelve rutas del sistema.
- La detección pasa a ser cancelable y a informar del progreso: el `CancellationToken` se comprueba entre ventanas y se emite el evento nuevo `ProgressEvent::DetectionProgress { done, total }` (el enum es `#[non_exhaustive]`). Si se cancela a mitad de un fichero, no se escribe nada de ese fichero.
- `DetectError` gana variantes para los fallos al cargar el modelo, que nunca contienen texto de los documentos.
- El motor de inferencia está detrás de un trait interno, para que los tests puedan usar un motor falso.

### Paquete del modelo e instalación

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

### Informe

- Línea nueva en la cabecera: `NER: on (model <version>)`, `NER: off (no model installed)`, `NER: off (--no-ner)` o `NER: off (not available on this platform)` (para una compilación sin NER; ningún target de las releases la usa).
- Categoría nueva `location` en las tablas de detecciones.
- Los motivos `low confidence` y `possible location` aparecen en «Revisar», sin indicar que vienen del NER.

### Tests

- Unitarios con el motor falso: partición en ventanas, traducción de offsets, recorte de los extremos, nivel de confianza, combinación con las reglas y cancelación entre ventanas.
- Los de integración con el modelo real llevan `#[ignore]` por defecto y se ejecutan en un job de CI propio que instala el paquete firmado del modelo. Fixtures en castellano y catalán, solo con datos inventados.
- El CI compila con `ner` los 5 targets de `cargo-dist`. La comprobación de red sigue pasando para `nemo-core` con `ner`: `ort` descarga ONNX Runtime solo al compilar, como dependencia de compilación.

### Limitaciones conocidas

- Tamaño: ~280 MB en disco y ~800 MiB de memoria máxima.
- Velocidad: ~0,4–0,5 s por página con 8 núcleos.
- Algunas organizaciones salen como `LOC` («Hospital Comarcal de …»). Las que empiezan por una palabra clave de organización se reclasifican (ver «Organizaciones marcadas como lugar»); el resto queda como lugar dudoso, sin sustituir.
- El catalán funciona por transferencia entre idiomas: no estaba en los datos de entrenamiento del modelo.
- La descarga de ONNX Runtime al compilar hace depender la cadena de suministro del proyecto `ort`; por eso su versión se fija.

## OCR (texto de páginas escaneadas e imágenes)

### Objetivo y alcance

- Leer el texto de las páginas de PDF que no tienen texto y de las imágenes, para que pasen por la misma detección y sustitución que el resto. Sin OCR, un anexo escaneado dentro de un informe se quedaría sin anonimizar sin que nadie lo notara.
- En un PDF, solo pasan por el OCR las páginas sin texto (las que hoy dejan el PDF como `needs OCR` si lo son todas). Un PDF mixto, con páginas de texto y páginas escaneadas, se lee entero: unas con `pdf-extract` y otras con el OCR, en su orden.
- Imágenes: `.png`, `.jpg`, `.jpeg`, `.tif` y `.tiff`. Un TIFF de varias páginas se lee entero.
- Se ejecuta solo en local. Procesar documentos sigue sin hacer ninguna conexión de red; la red solo se usa para instalar el modelo cuando el usuario lo pide.

### Motor y modelo

- **Modelos**: PaddleOCR PP-OCRv5, el detector de texto `PP-OCRv5_mobile_det` (~4,6 MiB) y el reconocedor latino `latin_PP-OCRv5_mobile_rec` (~7,7 MiB) con su diccionario de 836 caracteres, en ONNX. Licencia Apache-2.0. PaddleOCR no publica en ONNX el reconocedor latino v5, así que se usa la conversión del proyecto `oar-ocr` (Apache-2.0), fijada por versión, tamaño y SHA-256.
- **Por qué no `ocrs`** (la opción prevista): su modelo solo reconoce ASCII. Sin tildes, `ñ`, `ç` ni `l·l`, «Muñoz» saldría como «Munoz», que empeora la detección de nombres y el Markdown que recibe el LLM. El diccionario latino de PaddleOCR tiene todos los caracteres del castellano y del catalán salvo `¡`.
- **Motor**: `tract-onnx` (Rust puro) en todas las plataformas, con un solo hilo. Con `ort` 2.0.0-rc.15 en macOS Apple Silicon el reconocedor daba texto erróneo a partir del tercer o cuarto carácter, incluso sin optimizaciones; `tract` da el texto exacto con el mismo modelo, y además da el mismo resultado en todas las plataformas. `tract` carga los modelos ignorando las formas intermedias y de salida que trae el ONNX (`with_ignore_output_shapes`, `with_ignore_value_info`).
- **Rasterizado de PDF**: `hayro` (Rust puro, Apache-2.0/MIT) dibuja a 300 dpi cada página sin texto. Decodifica también CCITT, JBIG2 y JPEG 2000, habituales en escaneos.
- **Resultado en la prueba de concepto** (informe inventado en castellano y catalán, A4 a 300 dpi, con ruido y desenfoque, como PNG, JPEG de calidad 70 y PDF escaneado): las 13 líneas, exactas, con todas las tildes, `ñ`, `ç`, `l·l`, `º`, `ª`, `¿` y `€`. Entre 1 y 2 s por página.

### Activación

- `process` pasa el OCR por defecto si hay un modelo de OCR compatible instalado. `--no-ocr` lo desactiva.
- Sin modelo (o con `--no-ocr`), todo funciona como antes: un PDF sin ninguna página con texto es `needs OCR` (código de salida `2`), las páginas sin texto de un PDF mixto se omiten y se cuentan en `skipped_parts`, y las imágenes se omiten como formato no soportado, con el motivo `image (OCR not available)`, sin cambiar el código de salida. Si no hay modelo instalado y hay algún fichero `needs OCR` o alguna imagen omitida, la terminal muestra una sola línea que sugiere `nemo model install ocr` (con `--no-ocr` no se sugiere nada).
- Si el modelo instalado está dañado o es incompatible, `process` aborta con código `1` y un mensaje que pide reinstalarlo, como con el NER. El proceso principal solo carga el modelo si hay imágenes; si solo hay PDF, comprueba el manifiesto, y el modelo lo carga el proceso hijo con la primera página sin texto. Si ahí no se puede cargar, ese PDF falla con `cannot load the OCR model` (código `2`), para no cargar el modelo en cada ejecución con PDF.

### Inferencia

- **Detección**: la imagen de la página se reduce para que su lado mayor no pase de 1600 píxeles (ajustado a múltiplos de 32) y se normaliza con la media y la desviación de ImageNet. El mapa de probabilidad se binariza a 0,3, se buscan las regiones conectadas, se descartan las de probabilidad media por debajo de 0,6 y cada región se amplía (*unclip*, factor 1,5) para recuperar el borde del texto. Las cajas son rectángulos alineados con los ejes.
- **Reconocimiento**: cada caja se recorta de la imagen original, se escala a 48 píxeles de alto conservando la proporción (hasta 3200 de ancho) y se normaliza a [-1, 1]. La salida se decodifica con CTC voraz: índice 0 en blanco, después los 836 caracteres del diccionario y por último el espacio.
- **Orden de lectura**: las cajas cuyo centro vertical cae dentro de otra forman una línea; las líneas van de arriba abajo y las cajas de cada línea, de izquierda a derecha, separadas por un espacio. Cada página da un bloque de texto, y las páginas se separan como en el resto de PDF.
- **Límites**: una imagen o página de más de 50 megapíxeles no se lee (se omite y se cuenta en `skipped_parts`, o falla si es la única). Una página de PDF muy grande se dibuja a la resolución que la deja por debajo de ese límite.
- Los modelos se cargan una sola vez por ejecución, y solo si hay algo que leer con OCR.

### API del núcleo

- El OCR vive en `core`, detrás de la feature de Cargo `ocr` (activa por defecto en la CLI), y añade `tract-onnx`, `hayro` e `image` como dependencias de esa feature.
- `core` recibe del llamante la ruta del directorio del modelo; nunca lee variables de entorno ni resuelve rutas del sistema.
- Cada página leída con OCR emite `PageProgress`, y el `CancellationToken` se comprueba entre páginas.
- `ExtractError` gana variantes para los fallos al cargar el modelo de OCR, que nunca contienen texto de los documentos.
- El motor de inferencia está detrás de un trait interno, para que los tests puedan usar un motor falso.

### Paquete del modelo

- Igual que el del NER (ver «Paquete del modelo e instalación»): release aparte con el tag `model-ocr-v<N>`, que contiene `nemo-ocr-<N>.tar.xz` y su `.minisig`, firmado con la misma clave que el ejecutable y con el comentario de confianza `nemo-ocr-model <tag> <archivo>`. Se instala en la subcarpeta `ocr` del directorio de modelos.
- El `.tar.xz` incluye `det.onnx`, `rec.onnx`, `dict.txt`, `manifest.json` y la licencia y atribución de PaddleOCR y de la conversión a ONNX. `manifest.json` es el del NER (`format` 1) con el campo nuevo `model` (`"ocr"`) y sin `labels` ni `special_tokens`. Un manifiesto sin `model` es del NER, que es como están publicados los paquetes del NER.
- **Publicación**: el mismo workflow `publish-model.yml`, con una entrada nueva para elegir el modelo. Los ficheros fijados están en `model/ocr/sources.json` y la licencia y la atribución, en `model/ocr/`.

### Informe

- Línea nueva en la cabecera: `OCR: on (model <version>)`, `OCR: off (no model installed)`, `OCR: off (--no-ocr)` o `OCR: off (not available on this platform)` (para una compilación sin OCR).
- Estado nuevo `ocr` en el detalle por fichero: procesado, pero con al menos una página leída con OCR. Cuenta como procesado en el resumen. Si además se renombró, el estado es `renamed`, y el fichero sigue apareciendo en «Ficheros leídos con OCR».
- La fila del resumen y la sección de «Revisar» solo aparecen con el OCR activo, así que un informe sin OCR no cambia.
- En «Revisar», la sección nueva **Ficheros leídos con OCR**: cada fichero con el número de páginas leídas con OCR. El OCR puede equivocarse en algún carácter y hacer que un dato no se detecte, así que conviene revisar esos ficheros.
- Nunca se registra el texto reconocido, ni en el informe ni en los logs.

### Tests

- Unitarios con el motor falso: selección de las páginas sin texto en un PDF mixto, decodificación CTC, orden de lectura, límites de tamaño y cancelación entre páginas.
- Los de integración con el modelo real llevan `#[ignore]` y se ejecutan en el job de CI que instala los modelos firmados, con imágenes y un PDF escaneado inventados en castellano y catalán.

### Limitaciones conocidas

- Velocidad: entre 1 y 2 s por página, con un solo hilo.
- Texto inclinado o girado: las cajas son rectángulos alineados con los ejes, así que un escaneo torcido unos grados se lee peor, y uno girado 90° no se lee. Tampoco se reconoce la escritura a mano.
- El diccionario no tiene `¡`.
- El decodificador de JBIG2 de `hayro` todavía está en desarrollo.
- `hayro` puede hacer *panic* o agotar la memoria con ficheros mal formados, así que los PDF se siguen leyendo en el proceso hijo (ver «Decisiones de la CLI»).

## Lista de términos

### Objetivo y alcance

Ningún detector conoce los datos propios de cada usuario: nombres de clientes, de proyectos, códigos internos o productos que no están en el diccionario del INE ni los reconoce el NER. Tampoco sabe qué detecciones son falsos positivos en su caso (el nombre de la propia empresa, o topónimos como «Camino Real» que se sustituyen como persona, ver «Detección»).

La **lista de términos** es un fichero de texto del usuario con dos tipos de entradas:
- **Proteger**: valores que se sustituyen siempre, con la categoría que diga el usuario.
- **Conservar**: valores que nunca se sustituyen por una detección automática.

Nemo la lee en cada ejecución, así que lo que se añade una vez sirve para todas las siguientes. Funciona igual en los dos modos (anonimizar y seudonimizar).

### Formato

Un fichero de texto UTF-8 (con o sin BOM), una entrada por línea:

```
# Nemo terms
person: Ana Zorbaldo
organization: Proyecto Zafiro
secret: ZX-ALPHA-7
keep: Camino Real
keep: Zorbaldo Consulting
```

- `<categoría>: <valor>` es un término a proteger. La categoría es uno de los identificadores de la tabla de «Detección» (`identity`, `contact`, `financial`, `person`, `organization`, `location`, `health`, `legal`, `secret`, `technical`), sin distinguir mayúsculas.
- `keep: <valor>` es un término a conservar.
- Las líneas vacías y las que empiezan por `#` se ignoran. Se quitan los espacios del principio y del final del valor. El valor puede contener `:`; solo cuenta el primero.
- Se eligió este formato y no TOML porque es el más fácil de escribir a mano y no añade dependencias.
- **Errores**: una línea sin `:`, con una categoría desconocida, con un valor sin letras ni dígitos o repetida con categorías distintas detiene la ejecución con código `1`. El mensaje indica el número de línea y el motivo, **nunca el valor**. Una línea repetida con la misma categoría se ignora.
- Un mismo valor (con la normalización de la sustitución) no puede estar a la vez en proteger y en conservar: es un error con los números de las dos líneas.
- **Límites**: como máximo 1 MiB y 5.000 términos. Si se superan, es un error.
- Un fichero vacío, o solo con comentarios, es válido y no cambia nada.

### Funcionamiento

Los términos se aplican después de `analyze` y antes de revisar y de `apply`, sobre todos los análisis de la ejecución a la vez:

- **Proteger**: cada término se busca igual que un dato añadido a mano (ver «API del núcleo»): todas sus apariciones en todos los ficheros, solo palabras completas y con la normalización de la sustitución (los secretos, tal cual). Cada aparición se añade como `Hit` con `rule_id: "terms"`, la categoría del término y `confidence: High`. Su tipo de token sale de la categoría, igual que en las manuales (`[PERSON_01]`, `[ORG_01]`, `[ID_01]`…), y comparte token con las detecciones automáticas del mismo valor.
- **Conservar**: se descarta cada detección automática cuyo tramo quede **entero** dentro de una aparición de un término a conservar (palabras completas, misma normalización). Una detección más larga que lo contiene no se descarta: con `keep: Camino Real`, la persona «Camino Real» se descarta, pero la dirección «Calle Camino Real 5» se sigue sustituyendo.
- **Ante la duda, se sustituye**: conservar nunca descarta una detección de la lista ni una añadida a mano. Si un término a proteger aparece dentro de uno a conservar (`organization: Zafiro` y `keep: Proyecto Zafiro`), «Zafiro» se sustituye igualmente.
- Los solapamientos se resuelven después con las reglas de siempre (ver «Detección»): una dudosa (`Low`) nunca tapa una detección de la lista.
- Un término a proteger que no aparece en ningún fichero no es un error; solo cuenta en el informe.

### API del núcleo

- `TermList::parse(&str) -> Result<TermList, TermListError>` valida el texto. `core` no lee el fichero: lo lee `host`, que es quien comprueba el tamaño y la ruta.
- `TermList::apply_to(&mut [Analysis]) -> TermStats` añade las detecciones de proteger y descarta las de conservar. `TermStats` solo tiene recuentos: términos encontrados y no encontrados, apariciones sustituidas y detecciones conservadas.
- `TermListError` indica la línea y el motivo, nunca el valor.
- Las detecciones descartadas por conservar no desaparecen del `Analysis`: quedan marcadas con el motivo `in keep list`, para que la interfaz gráfica pueda mostrarlas y deshacerlas.

### CLI

- `nemo process … --terms <FILE>`. Es opcional y no se puede repetir.
- La lista se carga y se valida **antes** de procesar nada, igual que el mapa, para que un error falle en el acto (código `1`).
- **Ubicación**: no puede estar dentro de `--output` ni coincidir con una entrada, una salida, el informe o el mapa. Si está dentro de un directorio de entrada, se omite al recorrerlo, para que no acabe procesada como un documento más.
- Nemo nunca escribe la lista desde la CLI: la edita el usuario.

### Informe

- En la cabecera, la línea `Terms list: used`, **sin su ruta**, igual que el mapa.
- En el resumen, una tabla `Terms list` solo con recuentos: términos de la lista encontrados y no encontrados, apariciones sustituidas por la lista y detecciones conservadas por la lista. Nunca los valores. La terminal muestra los mismos recuentos en una línea.
- En el detalle por fichero, las detecciones de la lista cuentan en su categoría, como las demás.

### Privacidad

- La lista contiene valores en claro, así que es la única excepción a la regla de no guardar valores en disco. Por eso Nemo nunca la crea ni la escribe por su cuenta: la ruta la elige el usuario y, desde la interfaz gráfica, solo se escribe cuando el usuario lo pide (ver «Revisión»).
- Nunca se cifra: tiene que poder editarse a mano. Si el usuario necesita protegerla, la guarda donde guarde el resto de los documentos sensibles.
- Ni los logs, ni los errores, ni el informe muestran sus valores.

## Salida en el formato original

### Objetivo y alcance

Markdown es el formato adecuado cuando el destino es un LLM, pero no cuando el destino es una persona: se pierden la maqueta, los estilos y las cabeceras del documento. Para ese caso existe un segundo **modo de salida**, que conserva el formato y la maqueta del original.

- **Markdown** (por defecto): lo de siempre, para pasarlo a un LLM.
- **Mismo formato que el original**: cada `.docx` sale como `.docx`, cada `.odt` como `.odt` y cada `.pdf` como `.pdf`. El fichero se **reescribe por dentro**: solo cambian los valores sustituidos y lo que haya que quitar por privacidad (ver «Lo que no se lee, se quita»). No se regenera a partir del texto.
- En este modo, los demás formatos (`.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.xlsx` e imágenes) salen en Markdown, como en el modo por defecto. El informe indica el formato de salida de cada fichero.
- Nunca se convierte de un formato a otro (por ejemplo, de PDF a docx): sin un motor de maquetación, que exigiría un runtime externo como LibreOffice, la conversión no conserva la maqueta.
- El modo es único por ejecución: todos los ficheros siguen el mismo.

### Cómo se ocultan los valores

- **docx y odt**: con los mismos tokens que en Markdown (`[PERSON_01]`). En modo seudonimizar, los tokens van al mapa como siempre.
- **pdf**: con una **barra negra**. Se eliminan los glifos del valor del flujo de contenido de la página y en su lugar se dibuja un rectángulo negro del mismo tamaño. Así no se mueve nada del resto de la página y el valor no se puede recuperar copiando el texto de debajo. La barra es **irreversible**.
  - **Tamaño de la barra**: tan ancha como el avance de los glifos quitados y tan alta como el cuerpo de la fuente, desde un poco por debajo de la línea base. Un valor partido en varias líneas lleva una barra por línea.
  - El texto que sigue al valor en la misma operación conserva su posición.
- **Seudonimizar con PDF**: los PDF llevan barras igualmente. Sus valores no van al mapa, porque no se escribe ningún token, y el PDF no se puede revertir. Los demás ficheros de la ejecución se revierten como siempre. Se avisa antes de guardar (ver «Interfaz gráfica») y en el informe, con el número de PDF afectados. Un PDF que acaba saliendo en Markdown (ver «PDF que salen en Markdown») lleva tokens y va al mapa, como cualquier otro fichero en Markdown.
- **Por qué el PDF no lleva tokens**: un token casi nunca ocupa lo mismo que el valor, así que movería o taparía el texto de al lado, y las fuentes incrustadas en un PDF suelen incluir solo los glifos que usa el documento.

### Lo que no se lee, se quita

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

### PDF que salen en Markdown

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

### Los originales no se tocan

- El original solo se **lee**. La salida es siempre un fichero nuevo, escrito de forma atómica dentro de `--output`.
- Ahora la salida de un fichero suelto puede tener la misma extensión que su entrada, así que la regla general se refuerza: **una salida nunca puede ser el mismo fichero que una entrada**, ni siquiera con `--force`. Se compara la identidad del fichero (dispositivo e inodo, o su equivalente en Windows) y no la ruta, para cubrir las rutas que solo se diferencian en mayúsculas y los enlaces simbólicos.

### CLI

- `nemo process … --keep-format`. Es un interruptor sin valor; sin él, la salida es Markdown como siempre.
- **Fichero suelto**: con `--keep-format` y una sola entrada de un formato que se puede reescribir, `--output` puede ser un fichero con la misma extensión que la entrada (`--input contract.docx --output contract.anon.docx`). Si la entrada no se puede reescribir, el fichero tiene que acabar en `.md`, como siempre.
- Una extensión de `--output` que no corresponde al modo (por ejemplo, `.docx` sin `--keep-format`, o `.pdf` con una entrada `.docx`) es un error de argumentos (código `1`). El modo nunca se deduce de la extensión.
- El informe sigue siendo Markdown (`report.md`, o `<name>.report.md` junto a un fichero suelto) en los dos modos.

### Entregas

Se implementa en tres entregas, cada una con su PR:

1. **Infraestructura y docx**: el modo de salida en `core`, el plan, la CLI y la interfaz gráfica; el mapa de origen (ver «API del núcleo»); la reescritura de docx; la comprobación de identidad de ficheros. Entregada.
2. **odt**: la entrada `.odt` (extracción) y su reescritura. Entregada.
3. **pdf**: la redacción con barras negras. Entregada.

### API del núcleo

- Cada extractor de un formato que se puede reescribir devuelve, junto al texto, un **mapa de origen**: para cada tramo del texto extraído, de qué parte del fichero viene (un *run* de un XML concreto, o una operación de texto de una página del PDF). El texto que el extractor añade por su cuenta (por ejemplo, `#` o `## Header`) no tiene origen.
- La reescritura recibe el original, el mapa de origen y las sustituciones ya decididas (tramo y token, o tramo y barra) y devuelve los bytes del fichero de salida, junto con los recuentos de lo que se ha quitado. La detección, la revisión, los tokens y el mapa no cambian.
- Un valor repartido entre varios *runs* se sustituye por un solo token, que va en el primer *run* y conserva su formato; los demás *runs* pierden su parte del valor.
- Si un valor no se puede situar en el original (no tiene origen), el fichero falla con un motivo que no incluye el valor, en lugar de escribirse con el valor dentro.

### Fuera de alcance por ahora

- `revert` sobre `.docx` y `.odt`: de momento solo revierte texto (ver «`revert`»).
- Tokens en PDF en lugar de barras.
- Salida en el formato original para `.xlsx`.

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
  | `person` | nombre / NER (`ner_person`) | `[PERSON_01]` |
  | `organization` | empresa / NER (`ner_org`) | `[ORG_01]` |
  | `location` | NER (`ner_location`), solo si se acepta a mano | `[LOCATION_01]` |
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
- **odt**: `zip` + `quick-xml`. Igual que docx: párrafos, títulos, listas, tablas, cabeceras, pies de página y notas.
- **xlsx**: `calamine`. Una sección `## <nombre de la hoja>` por hoja, con su tabla en Markdown.
- **pdf**: `pdf-extract` (Rust puro; descartado `pdfium-render` porque necesita una librería del sistema). Las páginas sin texto pasan por el OCR (ver «OCR»); sin OCR, un PDF sin ninguna página con texto se registra en el informe como `needs OCR`.
- **Imágenes** (`.png`, `.jpg`, `.jpeg`, `.tif`, `.tiff`): crate `image`, solo con el OCR (ver «OCR»).
- **csv/tsv**: detectar automáticamente el separador (`,` `;` `\t`) y la codificación (UTF-8 con o sin BOM, o Windows-1252), y convertirlo en una tabla Markdown.
- **Normalización**: saltos de línea a LF, eliminar los caracteres de anchura cero y reducir las líneas en blanco consecutivas.
- **Límites contra zip bombs**: máximo 2000 entradas, 60 MB por entrada y 150 MB descomprimidos en total.
- Si un fichero falla (formato no soportado, corrupto o bloqueado), **no se detiene la ejecución**: se registra en el informe y se sigue con el siguiente.

### Decisiones de implementación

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

## Informe

El informe sirve para que el usuario sepa qué se ha hecho, qué tiene que revisar y qué ha fallado, **sin que el propio informe contenga datos personales**. Puede acabar subido al LLM junto con el resto de la salida, así que nunca incluye valores detectados ni rutas de usuario completas.

### Secciones

1. **Encabezado**:
   - versión de la herramienta, fecha y hora;
   - modo (`anonymize` o `pseudonymize`) y opciones usadas;
   - entradas, con rutas relativas al directorio desde donde se ejecuta y sin el nombre de usuario;
   - si hay mapa, se indica que se ha usado, **pero no su ruta**. Lo mismo con la lista de términos.
2. **Resumen**:
   - ficheros procesados, omitidos, fallidos y pendientes de OCR;
   - si el OCR está activo, ficheros leídos con OCR;
   - detecciones por categoría;
   - número de entidades distintas (por ejemplo, «14 personas distintas en 9 ficheros»);
   - si hay lista de términos, sus recuentos (ver «Lista de términos»).
3. **Revisar** (va arriba, porque es lo importante):
   - **Detecciones dudosas no sustituidas**. Para cada una: fichero, línea y columna **en el texto extraído**, categoría, motivo (por ejemplo, `low score: 2/4, no title or label` o `checksum failed: dni`) y un fragmento de contexto en el que el valor dudoso aparece como `«?»`. La ubicación permite al usuario abrir el original y decidir.
   - **Avisos de categorías especiales**: si se han detectado datos de salud, se avisa de que son una categoría especial del art. 9 RGPD y conviene revisar el texto libre del documento.
   - **Ficheros leídos con OCR** (ver «OCR»).
   - **Ficheros sin ninguna detección**. No es un error, pero un informe médico o un contrato sin detecciones es sospechoso: suele ser señal de un PDF escaneado o de un formato mal extraído.
4. **Detalle por fichero**: una tabla con la entrada (ruta relativa), la salida, el estado (`ok`, `ocr`, `failed`, `needs OCR`, `skipped`, `renamed`) y el número de detecciones por categoría.
5. **Errores y omisiones**: el fichero y el motivo, como formato no soportado, fichero corrupto, bloqueado por otro programa, límite de tamaño superado o PDF sin texto.
6. **Renombrados**: colisiones resueltas con sufijo (`contract.docx` → `contract-2.md`).
7. **Aviso final**: la herramienta reduce el riesgo, pero no garantiza la anonimización; hay que revisar los documentos antes de compartirlos.

### Ejemplo

```markdown
# Nemo report

- Version: 0.1.0 · 2026-11-28 14:53
- Mode: pseudonymize (map used)
- NER: on (model 1)
- OCR: off (no model installed)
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
- **PDF en un proceso aparte**: cada PDF se extrae con `nemo extract-worker <ruta>` (subcomando oculto). Si el OCR está activo, el hijo recibe también la ruta del modelo de OCR, dibuja y lee él mismo las páginas sin texto y envía una línea de progreso por cada página leída. Si el proceso hijo revienta, pasa más de 5 minutos sin terminar ni enviar progreso, o produce más de 64 MiB de texto, se detiene y el fichero se registra como fallido; el límite de texto evita que el proceso padre se quede sin memoria con un PDF que se infla a un texto enorme. No se fija un límite duro de memoria en el hijo (no es portable entre sistemas). El hijo descarta su stderr y silencia sus *panics*. Con `--keep-format`, la reescritura de cada PDF (tachar y guardar) también se hace en un proceso hijo, con los mismos límites; el hijo escribe el PDF en un temporal junto a la salida y el padre lo renombra.
- **Panics**: la CLI instala un *panic hook* que solo dice que ha habido un error interno, sin el mensaje, que podría citar contenido del documento. No se instala ningún logger.
- **Ctrl+C**: el primero cancela entre ficheros (o entre páginas de un PDF, o entre ventanas del NER), termina de escribir el fichero en curso si ya estaba escribiéndose (si aún estaba en la extracción o la detección, se descarta sin escribir nada) y sale con `130` sin escribir informe. Un segundo Ctrl+C sale en el acto con `130`; como las salidas se escriben de forma atómica, no queda ninguna a medias (como mucho, un fichero temporal oculto). En modo seudonimizar, en cambio, el segundo Ctrl+C no sale: avisa y espera a guardar el mapa, porque sin él las salidas ya escritas no se podrían revertir, y con un mapa existente una ejecución posterior reutilizaría esos números de token para otros valores. Si el proceso muere de forma abrupta (por ejemplo, con `kill -9`), el mapa no se guarda: es una limitación conocida.
- **Errores de escritura**: si no se puede escribir la salida de un fichero (disco lleno, permisos, un fichero que ocupa el lugar de una carpeta), ese fichero se registra como fallido y se sigue con los demás. Los ficheros temporales usan un nombre corto (`.nemo-<pid>-<n>.tmp`) para no superar el límite de longitud de nombre aunque la salida tenga un nombre muy largo.
- **El informe nunca sustituye una entrada**: si la ruta del informe coincide con un fichero de entrada, se rechaza la ejecución, también con `--force`.
- **Informe**: la fecha se escribe en UTC. La cabecera indica las opciones usadas (`--force`, `--verbose`) y las entradas tal como se pasaron, relativas al directorio de trabajo. En «Errores» también se avisa de las páginas o hojas que no se pudieron leer.
- **Progreso**: en una terminal se muestra una barra en stderr; con `--verbose`, una línea por fichero con el número de sustituciones y de dudosas. Los nombres de los ficheros sí aparecen (igual que en el informe), nunca los valores detectados.
## Actualizaciones

- **Publicación**: cada versión se publica en GitHub Releases mediante `cargo-dist`, que genera:
  - los ejecutables para Windows x86_64 y macOS Apple Silicon (otros sistemas compilan desde el código fuente);
  - los instaladores;
  - la fórmula de Homebrew (en un *tap* propio);
  - el manifiesto para winget.
  
  El usuario puede actualizar con `brew upgrade` o `winget upgrade`.
- **Versionado y releases (implementado)**: siempre SemVer, sin elegir la versión a mano y sin IA. `release-please` lee los commits convencionales de `main` (`feat` → minor, `fix` → patch, cambio incompatible → major; por debajo de 1.0.0, un cambio incompatible sube la minor) y mantiene abierto un PR de release con la versión nueva y la entrada de `CHANGELOG.md`, generada de forma determinista a partir de los mensajes de los commits. Al fusionar ese PR se crea el tag `vX.Y.Z` y una GitHub Release en borrador; el workflow `release.yml` de `cargo-dist` se lanza por `workflow_dispatch` con ese tag (los tags creados con `GITHUB_TOKEN` no disparan otros workflows), compila los binarios de macOS Apple Silicon y Windows x86_64, los adjunta con sus sumas de comprobación y los instaladores de shell y PowerShell, y publica la Release. La versión vive en `[workspace.package]` de `Cargo.toml`, y la actualiza `release-please`; como `release-please` no sabe actualizar `Cargo.lock`, el mismo workflow ejecuta `cargo update --workspace` en la rama del PR de release y sube el `Cargo.lock` resultante. Homebrew y winget quedan pendientes; de momento se instala con los instaladores de shell y PowerShell (`curl … | sh`).
- **`nemo update` (implementado)**: comando propio, en el módulo `update` de la CLI y detrás de la feature `updater` (activa por defecto), que:
  1. consulta la última versión en GitHub Releases y la compara con SemVer;
  2. descarga el archivo de su plataforma (`nemo-cli-<target>.tar.xz` o `.zip`) y su firma `.minisig`, solo por HTTPS y con tamaños máximos;
  3. **verifica la firma** con minisign (crate `minisign-verify`) y la clave pública de `minisign.pub`, que `build.rs` incrusta en el binario. Además, el comentario de confianza de la firma debe ser exactamente `nemo-cli <tag> <archivo>`: así una firma válida de una versión antigua no sirve para hacerla pasar por la última;
  4. extrae el ejecutable con límites de descompresión y solo entonces sustituye el actual (crate `self-replace`).
  
  Si la firma no es válida, aborta sin tocar nada. Un binario compilado sin `minisign.pub` se niega a actualizarse. El cliente HTTP es `ureq` con `rustls` (Rust puro, sin OpenSSL). El CI comprueba que ni `nemo-core` ni la CLI sin `updater` dependen de ningún crate de red.
- **Firma de las releases (implementado)**: el workflow `sign-release.yml` corre dentro de `release.yml` (un `global-artifacts-jobs` de `cargo-dist`) después de compilar y **antes** de que `host` publique la Release, para que nunca haya una Release publicada sin firmas. Firma cada archivo con la clave privada de los secretos `MINISIGN_SECRET_KEY` y `MINISIGN_PASSWORD`, comprueba cada firma contra `minisign.pub` y deja los `.minisig` para que `host` los suba. La clave privada solo la tiene el autor y GitHub. `cargo-dist` 0.34.0 genera mal la ruta de estos jobs (`$/.github/...`), así que en `release.yml` está corregida a mano y `allow-dirty = ["ci"]` lo permite. Con esa opción, `dist generate` no toca `release.yml`: para regenerarlo hay que quitarla, generar, restaurarla y repetir la corrección en cada job propio.
- **winget (implementado a falta del primer envío)**: el paquete `xavi1312.nemo` instala el `.zip` de Windows como paquete portable (`InstallerType: zip` + `NestedInstallerType: portable`), sin MSI. El job `publish-winget.yml` (un `post-announce-jobs` de `cargo-dist`) abre tras cada release un PR en `microsoft/winget-pkgs` con la acción `winget-releaser`. Necesita el secreto `WINGET_TOKEN` (token clásico con `public_repo`, dueño de un fork de `winget-pkgs`) y que la primera versión ya esté aceptada en `winget-pkgs`, porque la acción parte de ella; sin el secreto, el job no hace nada. El primer envío se hace a mano con `komac new`. `update` reconoce una instalación de winget porque el ejecutable está bajo `WinGet\Packages` (alcance de usuario o de máquina).
- `--check` solo informa de si hay una versión nueva, sin descargar nada.
- **La CLI nunca comprueba versiones automáticamente**: ni al arrancar ni al ejecutar `process` o `revert`. La interfaz gráfica sí lo hace al abrirse, salvo que el usuario lo desactive (ver «Actualizar desde la interfaz»). El comando `update` solo envía la petición de versión a GitHub; nunca envía datos de documentos ni del sistema.
- Si la herramienta se instaló con un gestor de paquetes (Homebrew o winget), `update` lo detecta por la ruta del ejecutable y muestra el comando del gestor (`brew upgrade nemo`, `winget upgrade xavi1312.nemo`) en vez de sustituirlo, para no dejar la instalación desincronizada.
- **Modelos de NER y de OCR**: tienen versión propia, independiente del ejecutable, y se instalan o actualizan con `nemo model install` (ver «NER» y «OCR»). Los diccionarios siguen compilados dentro del ejecutable por ahora.

## Interfaz gráfica

Es un crate `gui` (Slint) que usa la misma API de `core` que la CLI y nunca depende de `cli`. Su razón de ser es el paso que la CLI no tiene: **revisar las detecciones entre `analyze` y `apply`**.

### Alcance

- **v1**: el flujo principal (elegir entradas → opciones → analizar → revisar → aplicar → resultado) y el estado de los modelos NER y OCR, solo de lectura.
- **v2**: `revert` y la instalación de los modelos desde la interfaz.
- **v3**: el rediseño de este apartado (dirección C): un asistente de cuatro pasos, la carpeta de salida elegida justo antes de escribir, pantallas propias para Modelos y Recuperar, y la interfaz en castellano y catalán con el idioma guardado.
- **v4**: la lista de términos (ver «Lista de términos»): elegirla al proteger y ampliarla desde la revisión.
- **v5**: la revisión del tablero 6C con la alta a mano del 7A (ver «Revisión»): un documento cada vez con sus dudas, el texto original y el que verá la IA en paralelo, y un icono de preferencias en la cabecera.
- **v6**: actualizar la propia interfaz en macOS (ver «Actualizar desde la interfaz»): un aviso naranja en la cabecera cuando hay una versión nueva, y la descarga y la instalación desde la propia aplicación.
- La instalación de modelos sigue la regla de siempre: el código de red vive solo en el módulo de red (`nemo_host::net`), detrás de la feature `updater`, que la interfaz activa por defecto. Sin ella, la interfaz no contiene código de red y solo instala desde un paquete descargado a mano.

### Diseño de referencia

**Diseño de referencia**: la **fila C** del lienzo, pantallas *C1 · Documents* a *C9 · Recover results*: <https://claude.ai/artifact/5bUzYT1cmEBtpE6nxbhQmC>.
- Las filas A (barra lateral) y B (asistente de un valor cada vez) quedan en el lienzo solo como comparación. La C junta el marco guiado de la B con la revisión de la A.
- El lienzo muestra la estructura y el comportamiento. Sus textos en inglés son los que llevan los `@tr()`, y los datos que aparecen son inventados.
- **Aspecto**: fondo neutro cálido, superficies blancas y un único color de acento (verde azulado) para las acciones. El color solo distingue **categorías de datos** (persona, identidad, contacto, lugar, salud…), nunca decora. Los tokens (colores, tipografía, radios, espacios) viven en `theme.slint`. No se incluye ninguna fuente: se usa la del sistema, y una monoespaciada para los códigos.

### Marco

- No hay barra lateral. Una **cabecera** fija con:
  - a la izquierda, el logo;
  - en el centro, el progreso del asistente como **texto**, sin círculos: los pasos hechos como **«✓ Documents»**, el actual como **«3 · Review»** en el color de acento y en negrita, y los siguientes («4 · Save») en gris. En la pantalla final todos están hechos;
  - a la derecha, el **aviso de actualización** (un botón redondo naranja, solo cuando hay una versión nueva; ver «Actualizar desde la interfaz»), **«Recover data»**, el **menú de idioma** (globo y el nombre del idioma actual) y, en el extremo, un **botón de preferencias solo con icono** (controles deslizantes), con la etiqueta accesible «Preferences». Abre la pantalla **Preferences** (el apartado «Updates» y, debajo, los modelos, que siguen igual), y se muestra activo mientras está abierta.
- En **Models** y **Recover data**, el progreso se sustituye por el enlace **«← Back to protecting documents»**, que vuelve al paso en el que estaba el asistente sin perder nada, y el botón de la pantalla actual se muestra activo.
- No se puede cambiar de pantalla desde la cabecera mientras se analiza, se escribe, se recupera o se instala un modelo.
- Cada paso tiene una sola tarea, un título que es una pregunta, y un pie con «Back» a la izquierda y la acción principal a la derecha.

### Asistente: cuatro pasos y Hecho

El flujo es secuencial y tiene un punto de no retorno (guardar escribe en disco), así que es un asistente. Hasta el paso 4 no se escribe nada.

1. **Documents**: zona para arrastrar ficheros o carpetas, con «Add files…» y «Add folder…». La lista muestra cada entrada con su formato o su número de ficheros, marca las que no se pueden leer o necesitan OCR, y permite quitarlas. El pie resume («3 items · 21 files · nothing is written until step 4») y ofrece «Continue».
2. **How to protect**: dos tarjetas de opción grandes:
   - **«Remove for good»** (anonimizar): no se guarda ninguna clave.
   - **«Replace with codes I can undo»** (seudonimizar): pide el archivo de recuperación y su contraseña. Si el archivo **no existe**, se crea y hay que repetir la contraseña. Si existe, se abre con su contraseña y se reutilizan sus códigos. Se avisa de que sin el archivo o la contraseña no se pueden recuperar los datos.
   - Los modelos instalados se usan por defecto. Aquí solo se muestra, en una línea, qué modelos se usarán, con un enlace a Models para cambiarlo.
   - **«Your terms list»** (opcional): una línea para elegir un fichero de lista existente o uno nuevo (que todavía no se crea), con un enlace que explica el formato. Un fichero con errores se muestra aquí, con el número de línea y el motivo, sin el valor. La ruta elegida se mantiene al volver a Documents con «Protect more documents», igual que el archivo de recuperación, pero no se guarda en las preferencias.
   - El pie ofrece «Back» y **«Analyse N files»**. Al analizar se muestra el progreso con los eventos de `ProgressSink` y se puede cancelar con el `CancellationToken`. Una contraseña incorrecta o un archivo de recuperación inválido se muestran aquí.
3. **Review**: ver «Revisión». El pie ofrece «Back» y «Continue», con el aviso de cuántas dudas quedan sin decidir («N doubts undecided · they'll stay as they are»).
4. **Save**: aquí se elige la **carpeta de salida**, o un fichero `.md` si solo hay una entrada, con las mismas reglas que `process` (carpeta vacía o nueva). La pantalla resume qué se va a escribir (copias, valores sustituidos, archivo de recuperación creado o actualizado y, si hay altas, cuántos términos se añadirán a la lista) y una lista **«Worth a look first»** con lo que conviene revisar antes (dudosas sin decidir, datos de salud, ficheros que no se escribirán). Ofrece «Back to review» y **«Save»**.
   - Encima de la carpeta, un selector con los dos modos de salida (ver «Salida en el formato original»):
     - **«For an AI»**, seleccionado por defecto, con el subtítulo «Markdown text, the format AI tools read best.»
     - **«Same as the original»**, con el subtítulo «Word, OpenDocument and PDF keep their layout. Images are removed, and values in PDFs are blacked out.»
   - Con una sola entrada en el modo «Same as the original», el fichero que se puede elegir tiene la extensión del original.
   - En modo seudonimizar con «Same as the original», si hay PDF, «Worth a look first» lo avisa: «{n} PDF file can't be undone: values are blacked out.» / «{n} PDF files can't be undone: values are blacked out.»
   - El análisis se hace con un plan provisional. Al guardar, la ruta de salida se valida y se vuelve a planificar con ella. Se comprueba también que el archivo de recuperación no quede dentro de la salida. Si algo falla, el error se muestra en esta pantalla y la revisión sigue intacta.
   - Si falla la escritura, se vuelve a Documents con el error, como en la v2.
5. **Done**: cabecera de éxito con el destino y «Open report» y «Open folder». Siguientes pasos: **«When the AI answers, put the names back»** (abre Recover data) y **«Protect more documents»**, con el subtítulo «Start again with other files or folders» (vuelve a Documents vacío; si se seudonimizaba, el archivo de recuperación sigue elegido para mantener los mismos códigos). Debajo va la tabla de ficheros con su estado y número de sustituciones, y un pie que recuerda que Nemo reduce el riesgo pero no garantiza la anonimización. Esta pantalla ya no muestra ningún valor.

### Models

- Es el apartado de modelos de la pantalla **Preferences**, debajo de «Updates» (ver «Actualizar desde la interfaz»). Cada modelo (NER: «Names, organisations and places»; OCR: «Scanned pages and images») muestra su estado y para qué sirve, la casilla **«Use when analysing»** (marcada solo si está instalado) y sus acciones:
  - «Install» descarga el paquete más reciente, con progreso y cancelación;
  - «Check for update» o «Update» si ya está instalado;
  - «Install from file…» instala un paquete `nemo-<kind>-<N>.tar.xz` con su `.minisig` al lado.
- La comprobación de la firma, el desempaquetado y el bloqueo son los de `nemo model install` (`nemo_host::models`). Mientras se instala no se puede analizar.
- Una nota explica cómo instalar sin internet en ese ordenador.
- **OCR**: con el modelo instalado y la casilla marcada, las páginas escaneadas y las imágenes se leen como en `process`. Sin él, los PDF escaneados quedan pendientes de OCR y las imágenes se omiten. Un modelo dañado detiene el análisis con un mensaje que pide reinstalarlo, nunca se ignora en silencio.

### Recover data

- Es una sola pantalla con las mismas reglas que `revert` (la lógica es compartida, en `nemo_host::revert`), en tres partes numeradas:
  1. **Texts with codes**: textos `.md`, `.markdown` o `.txt` (ficheros o carpetas, también arrastrándolos). Lo que no se puede recuperar se marca antes de empezar.
  2. **Recovery file**: el archivo de recuperación y su contraseña.
  3. **Where to save**: junto a cada texto como `<name>.reverted.md`, o en una carpeta vacía o nueva. Nunca se sobrescribe un fichero.
- Al terminar, la misma pantalla muestra el resumen («2 of 4 texts recovered») y una fila por texto: recuperado; recuperado con códigos que no están en el archivo de recuperación (con los primeros, que son códigos y no valores); u omitido, con el motivo y qué hacer. «Recover more texts» vuelve al formulario.
- La contraseña se borra del formulario después de usarla.

### Revisión

Diseño de referencia: tablero **6C** (revisión) y **7A** (alta a mano) del lienzo de la revisión, en `odd/mockups/`.

- **Se revisa por valor, no por aparición.** Un valor es el mismo valor normalizado que comparte código. Una decisión sobre un valor se aplica a todas sus apariciones, en todos los ficheros. Una **duda** es un valor de confianza `Low` que nadie ha decidido y que la lista de términos no conserva; los demás valores ya están decididos de entrada (`Medium` y `High` se ocultan; las conservadas por la lista de términos se dejan como están).
- **Vocabulario**: en la interfaz, **«Hide»** es sustituir por un código y **«Leave»** («Leave as is») es dejar el valor en el texto. Las acciones de `core` y el informe no cambian de nombre.
- **Composición**, de izquierda a derecha:
  - **Barra lateral**: «Your review», el progreso «X of N doubts» con su barra, la línea «M values are already hidden without you doing anything» (los valores que no eran dudas y que el usuario no ha tocado) y la lista de **documentos**. Cada documento muestra una etiqueta: «N doubts», «✓ reviewed» o «✓ no doubts». El documento abierto despliega sus dudas, cada una con su estado (● actual, ○ pendiente, ✓ ocultada, – dejada como está) y los valores **añadidos a mano** («+ X · added by you»). Pulsar un documento o una duda la abre.
  - **Franja guía**: un segmento por cada duda del documento, «Doubt N of M in this document: “X”», «then, K more in J other documents» y las teclas O, D y →.
  - **Dos paneles de texto**, siempre a la vez: **«Your document»** (el texto tal como es, con los valores marcados) y **«What the AI will see»** (los valores ocultos como códigos del color de su categoría). Son el texto que Nemo ha leído: para los ficheros de texto (`.txt`, `.md`, `.csv`, `.tsv`, `.json`) es el del disco; para Word, Excel, PDF e imágenes, el panel izquierdo lleva una nota que explica que no es el fichero. Se muestra una ventana de 40 líneas alrededor de la duda actual. No hay conmutador Original/Resultado, ni navegación entre apariciones, ni pestañas, buscador, filtro de categoría ni acciones en bloque.
- **Las dudas llegan de una en una.** La duda actual se marca en los dos paneles, el panel se desplaza hasta ella y se abre un **popover anclado** a su primera aparición, «Hide “X”?» con «Doubt · categoría», el motivo (`low score: 2/4…`) y los botones **«Hide»**, **«Leave»** y **«Skip»**. Decidir pasa a la siguiente duda pendiente del documento (y da la vuelta al llegar al final). **«Skip»** pasa a la siguiente sin decidir nada; la duda sigue pendiente. Al terminar un documento aparece una tarjeta «This document is ready. Next: <fichero>, with N doubts.» con «Go to next →».
- **Cualquier valor se puede pulsar, en los dos paneles.** Un valor ocultado abre un popover con «Leave as is»; uno dejado como está, con «Hide»; uno dudoso, el de la duda. El popover dice el código que recibe, el motivo y el número de apariciones y de ficheros. Pulsar fuera, o Esc, lo cierra. Cualquier decisión es por valor.
- **Teclado** (solo en esta pantalla, y no mientras se escribe, se analiza o se escribe en disco): **O** oculta y **D** deja como está la duda actual (o el valor del popover abierto), **→** pasa a la siguiente duda sin decidir y **Esc** cierra el popover.
- **Se puede continuar con dudas pendientes.** Las que no se decidan quedan sin sustituir, igual que en la CLI, y el informe las lista. El pie indica cuántas quedan. No se obliga a decidirlas todas, porque con cientos de lugares del NER eso lleva a aceptarlas a ciegas.
- **Añadir a mano** (tablero 7A): el usuario **selecciona texto en «Your document»**, arrastrando o pulsando una palabra, y se abre un popover anclado a la selección con el contenido del diálogo de siempre; el usuario no elige ninguna regla. No hay botón «Add a value by hand…» ni modo de selección.
  - La categoría se elige con un **selector con buscador integrado**. Busca por nombre y por ejemplos (DNI, IBAN, email…) sin distinguir mayúsculas ni acentos. Primero aparecen las sugeridas (persona, lugar, organización). Se maneja con el teclado (↑ ↓, Enter, Esc). El popover muestra el alcance («4 occurrences in 3 files»), el código que recibirá («Becomes [PERSON_04] in every file») y el botón «Add as <categoría>».
  - Con una lista de términos elegida, el popover añade la casilla **«Always hide it (add to my terms list)»**, desmarcada.
  - **Después de añadir**, un aviso dice «You hid “X” in N places in M documents as CODE» con **«Undo»**. Deshacer saca el valor de la lista de añadidos y deja de ocultarlo; si se había marcado la casilla, también retira el alta de la lista de términos que aún no se ha escrito. El valor aparece en la barra lateral como «+ X · added by you» mientras no se deshaga. El aviso desaparece al tomar otra decisión o cambiar de documento.
  - La detección se añade a **todas las apariciones del valor en todos los ficheros** de la ejecución, solo con palabras completas («Ana» no coincide dentro de «Mariana»). La búsqueda vive en `core` (issue #29), no en la interfaz, y funciona en dos pasos:
    1. `find_occurrences(value, category, &[Analysis])` busca sin modificar nada. Con `occurrences()` y `files()` el popover muestra el alcance.
    2. Al confirmar, `Occurrences::add_to(&mut [Analysis])` añade las detecciones. Si los análisis ya no son los mismos con los que se buscó (por ejemplo, porque se ha vuelto a analizar), devuelve `StaleOccurrences` sin añadir nada. En ese caso la interfaz repite la búsqueda y vuelve a pedir confirmación.
  - Las detecciones añadidas a mano tienen `rule_id: "manual"` y confianza `High`, así que se sustituyen. Se pueden deshacer como cualquier otra: el valor queda en el texto, dejado como está, y se puede volver a ocultar pulsándolo.
  - **Normalización**: el código sale de la categoría, así que solo los secretos se comparan tal cual. Un nombre de usuario o un email añadidos a mano usan la normalización por defecto (sin distinguir mayúsculas, acentos, espacios ni guiones), no la comparación de su propia regla. Se aceptó así para mantener la API simple.
  - Una selección vacía, o sin letras ni dígitos, devuelve `EmptyValue`, de modo que la interfaz no ofrece la acción «Añadir».
  - Si una dudosa (`Low`) se solapa con una detección añadida a mano, se descarta, para que nunca la tape.
- **Lista de términos** (solo si se ha elegido una en el paso 2):
  - Las detecciones de la lista se ocultan de entrada y su popover dice «from your terms list»; las conservadas por la lista se dejan como están y dicen «in your keep list». Las dos se pueden cambiar como cualquier otra, solo para esta ejecución, y las conservadas no cuentan como dudas.
  - El popover de la duda ofrece **«Always leave as is»**, que añade el valor a conservar, y el de añadir a mano, la casilla **«Always hide it (add to my terms list)»**.
  - Estas altas no se escriben al momento: se escriben en el paso 4, al guardar, añadiendo líneas al final del fichero (o creándolo), de forma atómica. Si una línea ya existe, no se repite. Si un valor va a proteger y ya está en conservar, o al revés, se cambia de sección en vez de duplicarlo.
  - Deshacer una detección de la lista no la quita del fichero. Para quitarla, se edita el fichero.

### Vocabulario y privacidad

- **Vocabulario para el usuario**: la interfaz no habla de «mapa» ni de «tokens». El mapa es el **«Archivo de recuperación»** y su contraseña, la **«Contraseña del archivo de recuperación»**; los tokens son **códigos**. Los errores del mapa se muestran con ese vocabulario y traducidos. La CLI y el informe no cambian.
- Para revisar hay que ver los valores detectados, así que la vista de revisión **sí los muestra**. Es la única excepción a la regla de no mostrar valores, y no se extiende a logs, errores, panics ni al informe.
- Los valores **solo están en memoria**: no se guardan en disco (ni caché, ni sesión guardada, ni recientes) y se descartan al guardar o al cerrar la ventana. La pantalla Done ya no muestra ninguno. La única excepción es la lista de términos, y solo con los valores que el usuario ha pedido añadir (ver «Lista de términos»).
- La lista de términos se llama **«Your terms list»**, y sus dos partes, **«Always protect»** y **«Always leave as is»**.

### Idioma de la interfaz

- La interfaz está en **castellano y catalán**. El usuario elige el idioma en el menú de la cabecera, que muestra los nombres en su propio idioma («Español», «Català») sin más texto. El cambio se aplica al momento.
- **La elección se guarda** y se usa en los siguientes arranques. La primera vez, sin elección guardada, se usa el idioma del sistema si es uno de los soportados; si no, castellano.
- La preferencia se guarda en `gui-preferences.json`, dentro del directorio de configuración del usuario: `~/Library/Application Support/nemo/` en macOS, `%APPDATA%\nemo\` en Windows y `$XDG_CONFIG_HOME/nemo/` (o `~/.config/nemo/`) en Linux. Solo contiene el idioma: nunca rutas, valores ni nada de los documentos. Se escribe de forma atómica. Si el fichero no se puede leer o está dañado, se ignora y se usa el idioma del sistema. Si no se puede escribir, el idioma cambia igual durante la sesión.
- Los textos se escriben **en inglés** con `@tr("...")`, como el resto del programa (ver «Idioma»). Cada traducción es un fichero gettext (`lang/<código>/LC_MESSAGES/nemo-gui.po`). `slint_build` los incluye dentro del ejecutable con `with_bundled_translations()`, y se seleccionan con `select_bundled_translation()`. No hace falta ningún fichero ni librería externa.
- Añadir un idioma consiste en añadir otro `.po` y su entrada en el menú.

### Icono de la aplicación

Es el logo de la cabecera (cuadrado oscuro con una «N» blanca). Se dibuja con `crates/gui/assets/make-icons.swift`, que genera `icon.png`, `icon-macos.png`, `nemo.ico` y `nemo.icns`.
- Con la aplicación abierta, en Windows y Linux es el icono de la ventana y de la barra de tareas. En macOS se pone en el Dock al arrancar, porque macOS ignora el icono de la ventana.
- En Windows, `nemo-gui.exe` lleva además `nemo.ico` incrustado, que es el que muestran el Explorador y los accesos directos.
- `nemo.icns` es el icono de `Nemo.app` en macOS (ver «Instalador»). `icon.png` queda listo para el `.desktop` de Linux, que todavía no se publica.

### Instalador

- **Qué se publica**: cada release de GitHub incluye, junto a los archivos de la CLI, `nemo-gui-aarch64-apple-darwin.dmg`, solo para macOS Apple Silicon. Al abrirlo muestra `Nemo.app` y un acceso directo a `Applications` para arrastrarla. Windows queda pendiente y se especificará aparte; de momento la interfaz solo se publica para macOS.
- **El paquete `Nemo.app`** contiene:
  - `Contents/MacOS/nemo-gui`: el ejecutable de `nemo-gui`, compilado en modo release para `aarch64-apple-darwin`;
  - `Contents/Resources/nemo.icns`;
  - `Contents/Info.plist`, con el nombre `Nemo`, el identificador `io.github.xavi1312.nemo`, la versión de `[workspace.package]` en `CFBundleShortVersionString` y `CFBundleVersion`, y `LSMinimumSystemVersion` 11.0, la mínima del target `aarch64-apple-darwin`.

  No hace falta nada más: los procesos hijos (PDF y redacción) vuelven a lanzar el propio ejecutable con `current_exe`, que dentro del paquete es `Contents/MacOS/nemo-gui`.
- **Sin firma de Apple** (decisión del autor, de momento): no hay firma Developer ID ni notarización, así que no hace falta cuenta de Apple Developer. El paquete solo lleva una firma *ad hoc* (`codesign --force --sign - Nemo.app`), que no requiere cuenta. Apple Silicon solo ejecuta código firmado, y la firma ad hoc del paquete entero sella también `Info.plist` y los recursos. La consecuencia: la primera vez que se abre, macOS bloquea la aplicación y el usuario tiene que permitirla en Ajustes del Sistema → Privacidad y seguridad → «Abrir igualmente». El README lo explica.
- **Integridad**: el `.dmg` lleva su `.sha256` y su `.minisig`, igual que los demás archivos. Se firma con minisign antes de que `host` publique la release, para que no haya ninguna release publicada con el `.dmg` sin firma. Los procesos existentes no cambian: `nemo update` solo descarga `nemo-cli-<target>`, y el `installers-regex` de `publish-winget.yml` solo acepta el `.zip` de Windows.
- **Construcción**: el paquete y el `.dmg` los crea un script del repositorio, `tools/package-macos-gui.sh`. El script compila `nemo-gui`, monta `Nemo.app`, lo firma ad hoc y crea el `.dmg` con `hdiutil`. Solo usa herramientas que ya vienen con macOS y Xcode, sin dependencias nuevas. Un job propio de `release.yml` lo ejecuta en un runner macOS ARM (`macos-15`, el mismo que usa `cargo-dist`), y el mismo script sirve para probarlo en local. `crates/gui/Cargo.toml` sigue con `dist = false`, porque `cargo-dist` no genera paquetes `.app`.
- **Paquete de actualización**: el mismo script crea también `nemo-gui-aarch64-apple-darwin.app.tar.xz`, el mismo `Nemo.app` empaquetado con `tar` (sin metadatos de macOS: `COPYFILE_DISABLE=1`), con su `.sha256`. `sign-release.yml` lo firma igual que el `.dmg`. Es lo que descarga la propia interfaz para actualizarse (ver «Actualizar desde la interfaz»).
- **Actualizaciones**: la interfaz se actualiza sola (ver «Actualizar desde la interfaz»). También se puede descargar el `.dmg` nuevo y arrastrar `Nemo.app` encima de la anterior. Los modelos de NER y OCR no se tocan.
- **Firma de los archivos de la interfaz**: el comentario de confianza de su firma minisign es `nemo-gui <tag> <archivo>` (el de la CLI sigue siendo `nemo-cli <tag> <archivo>`).

### Actualizar desde la interfaz

Diseño de referencia: el lienzo «Nemo · Update notice» (tableros 1 a 5). Solo en macOS y solo para una copia instalada como `Nemo.app` (el ejecutable está en `<algo>.app/Contents/MacOS/nemo-gui`). En otros sistemas, en una copia sin paquete (por ejemplo, `cargo run`) o sin la feature `updater`, la interfaz nunca comprueba versiones y el apartado «Updates» explica por qué no se puede actualizar desde ella.

- **Comprobación**:
  - Al abrirse, si la preferencia **«Check for updates when Nemo opens»** está activada (lo está por defecto) y la última comprobación tiene más de 24 horas, la interfaz pide a GitHub la última release (`nemo_host::net::latest_release`) en segundo plano. La petición solo lleva el agente de usuario `nemo/<versión>`: nunca se envía nada de los documentos ni del sistema.
  - Hay versión nueva si la release es SemVer mayor que la instalada (la misma comparación que `nemo update`) y tiene el paquete `nemo-gui-aarch64-apple-darwin.app.tar.xz` y su `.minisig`. Si no los tiene, se trata como si no hubiera versión nueva.
  - Si la comprobación falla (sin conexión, GitHub no responde, respuesta inesperada), no se muestra nada y no se guarda la fecha, para volver a intentarlo en el próximo arranque.
  - «Check now» (en Preferences) comprueba en el acto, aunque la preferencia esté desactivada y aunque no hayan pasado 24 horas. Si falla, sí se muestra el error.
- **Aviso en la cabecera** (tablero 1): un botón redondo naranja de 26 px con una flecha de descarga blanca, justo antes de «Recover data». Solo aparece cuando hay una versión nueva, mientras se descarga o cuando ya está instalada a falta de reiniciar. Su etiqueta accesible y su ayuda emergente son «Nemo {versión} is available».
- **Panel** (al pulsar el aviso, anclado debajo de él):
  - **Disponible** (tablero 2): «A new version of Nemo is available», «Nemo {nueva} · you have {actual}», hasta tres novedades sacadas de las notas de la release (las líneas de lista, sin formato Markdown) con el enlace «See what's new», que abre la página de la release en el navegador, y la nota «Downloaded from GitHub ({tamaño} MB) and installed for you. Your documents, your terms list and the models are not touched.». Botones **«Later»** (cierra el panel; el aviso sigue) y **«Download and install»**.
  - **Descargando** (tablero 3): «Updating to Nemo {nueva}», «You can keep working while it downloads.», una fila «Downloading» con «{descargados} of {total} MB» a la derecha y la barra de progreso debajo. Al llegar al total la fila pasa a «Installing…», sin megas, la barra queda indeterminada y desaparece «Cancel» (la instalación dura segundos); al terminar, el panel pasa a «Lista». No hay lista de pasos: se leían como opciones. **«Cancel»** detiene la descarga y borra lo descargado. Mientras se descarga se puede seguir usando Nemo con normalidad.
  - **Lista** (tablero 4): «Nemo {nueva} is ready», «Restart Nemo to use it.» y la nota «If you are reviewing documents, the review in progress will be lost: finish and save before restarting. If you choose Later, the new version opens the next time you start Nemo.». Botones **«Later»** y **«Restart now»**, desactivado mientras se analiza, se guarda, se recupera o se instala un modelo.
  - **Error**: el mensaje y **«Try again»** (salvo en el último caso). Los mensajes no hablan de firmas ni de detalles técnicos:
    - descarga fallida: «Nemo couldn't download the update. Check your connection and try again.»;
    - firma inválida o paquete que no supera las comprobaciones: «The download is damaged or isn't from Nemo. Nothing was installed.»;
    - sin permiso para escribir junto a `Nemo.app`: «Nemo can't replace itself in this folder. Download the .dmg and drag Nemo to Applications.», con el botón **«Download the .dmg»**, que abre la página de la release en el navegador;
    - disco lleno: «There isn't enough free space to update Nemo. Free up some space and try again.»;
    - cualquier otro fallo antes del cambio de aplicación (otros errores de disco, un ejecutable sin clave de firma): «Nemo couldn't install the update. Your current version is unchanged; try again later.»;
    - el cambio falló y no se pudo deshacer, así que `Nemo.app` ya no está en su carpeta (la copia anterior queda en la carpeta oculta): «Nemo couldn't finish the update and Nemo.app is no longer in its folder. Download the .dmg and drag Nemo to Applications.», solo con **«Download the .dmg»**, porque reintentar no puede funcionar.
- **Instalación** (`nemo_host`, sin código de interfaz):
  1. Se comprueba que se puede escribir en la carpeta que contiene `Nemo.app`; si no, error de permisos sin descargar nada.
  2. Se descargan la firma (en memoria) y el paquete (a un fichero temporal en una carpeta oculta `.nemo-update-<pid>` junto a `Nemo.app`, para que el cambio final sea un `rename` en el mismo volumen), con los límites de tamaño y la cancelación de las descargas de modelos.
  3. Se verifica la firma con `minisign.pub` (la clave incrustada en el ejecutable) y el comentario de confianza exacto `nemo-gui <tag> nemo-gui-aarch64-apple-darwin.app.tar.xz`.
  4. Se descomprime con límites (tamaño total, número de entradas): solo se aceptan ficheros y carpetas bajo `Nemo.app/`. Una ruta absoluta, con `..`, un enlace simbólico o físico, o cualquier otra cosa fuera de `Nemo.app/` rechaza el paquete entero. Se conservan los permisos de ejecución. El resultado debe contener `Nemo.app/Contents/MacOS/nemo-gui` y `Nemo.app/Contents/Info.plist`.
  5. Se cambia la aplicación: el `Nemo.app` actual se renombra dentro de la carpeta temporal, el nuevo ocupa su sitio y la carpeta temporal se borra. Si el segundo paso falla, se deshace el primero. La copia en ejecución sigue funcionando hasta que se reinicia. En cualquier error se borra la carpeta temporal y la aplicación instalada queda intacta, salvo si no se pudo deshacer el cambio: entonces la carpeta temporal se conserva porque guarda la copia anterior.
  6. Si Nemo se cierra o se cuelga a mitad de una actualización, su carpeta `.nemo-update-<pid>` queda huérfana. Al arrancar desde `Nemo.app`, y antes de cada instalación, se borran las carpetas `.nemo-update-<número>` junto a `Nemo.app` que no son de este proceso, son carpetas (no enlaces) y llevan una hora sin cambios (ni ellas ni lo que contienen, dos niveles hacia dentro). Así otra copia de Nemo que esté descargando conserva la suya.
  - Lo que descarga la propia aplicación no lleva el atributo de cuarentena, así que macOS no vuelve a pedir «Abrir igualmente».
- **Reiniciar**: «Restart now» abre la copia nueva con `open -n <ruta de Nemo.app>` y cierra la actual.
- **Preferences › Updates** (tablero 5): la versión instalada, la etiqueta «Nemo {nueva} available» con el punto naranja cuando la hay, la casilla «Check for updates when Nemo opens» con la explicación «At most once a day, Nemo asks GitHub for the latest version. Only that question is sent, never anything from your documents.», «Last checked: {fecha}» (o «Never checked»), «Check now» y, si hay versión nueva, «Update to {nueva}», que abre el panel del aviso.
- **Preferencias guardadas**: `gui-preferences.json` guarda, además del idioma, `check_updates` (booleano, `true` si falta) y `last_update_check` (segundos Unix de la última comprobación correcta). Guardar una preferencia nunca borra las demás.


## Requisitos no funcionales

- Multiplataforma: Windows, macOS y Linux. Se compila un ejecutable para cada uno.
- Rutas: compatibles con Windows (separador `\`, tildes y espacios, más de 260 caracteres) y con sistemas de ficheros que no distinguen mayúsculas. Si dos ficheros de salida coinciden sin tener en cuenta las mayúsculas, se añade un sufijo.
- Sin telemetría. Sin red, salvo `update`, `model install`, `model status --check`, la instalación de modelos desde la interfaz gráfica y la comprobación y descarga de actualizaciones de la interfaz gráfica. Nunca se escribe fuera de `--output` y `--map`, salvo en el directorio del modelo, y solo con `nemo model install`, `nemo model remove` o la instalación desde la interfaz gráfica; en el fichero de preferencias de la interfaz gráfica (`gui-preferences.json`), que solo guarda el idioma, si se buscan actualizaciones al abrirla y la fecha de la última comprobación (ver «Idioma de la interfaz» y «Actualizar desde la interfaz»); al lado de `Nemo.app`, solo al instalar una actualización de la interfaz; y en la lista de términos, solo desde la interfaz gráfica y solo cuando el usuario lo pide (ver «Lista de términos»).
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
- Tests de la lista de términos:
  - cada error de formato da su número de línea y su mensaje no contiene el valor;
  - un término a proteger se sustituye en todos los ficheros, solo como palabra completa, y comparte token con la detección automática del mismo valor;
  - un término a conservar descarta una detección que queda dentro, pero no una más larga que lo contiene, ni una de la lista ni una añadida a mano;
  - ningún valor de la lista aparece en `report.md`;
  - una lista dentro de un directorio de entrada se omite al recorrerlo.
- Tests de la salida en el formato original:
  - ningún valor de las fixtures aparece en **ninguna** parte del fichero de salida: todas las entradas del zip en docx y odt, y todos los objetos del PDF, descomprimidos;
  - un valor repartido entre varios *runs* se sustituye entero;
  - los comentarios, el texto eliminado con control de cambios, los metadatos y las imágenes (con su texto alternativo) desaparecen de la salida y el informe los cuenta;
  - una imagen quitada deja un hueco en blanco del mismo tamaño;
  - un PDF con alguna página escaneada sale en Markdown y el informe lo indica;
  - el resto del documento queda igual que en el original (mismas partes y mismos estilos, salvo lo sustituido y lo quitado);
  - se rechaza una salida que es el mismo fichero que una entrada: misma ruta, ruta que solo cambia en mayúsculas y enlace simbólico, también con `--force`;
  - el original queda idéntico byte a byte después de la ejecución.
- Test de red: comprobar que `process` y `revert` no abren ninguna conexión. Basta con que el código de red solo exista en el módulo de red (`update` y `model`) y que una feature de Cargo permita compilar sin él.
- Test de actualización: un binario con una firma inválida debe rechazarse. En la interfaz, un paquete de actualización con una firma inválida, con rutas fuera de `Nemo.app` o con enlaces se rechaza sin tocar la aplicación instalada.
- CI en GitHub Actions con una matriz `ubuntu-latest`, `macos-latest` y `windows-latest`: `cargo fmt --check`, `cargo clippy -D warnings` y `cargo test`.

## Ideas para el futuro

**No forman parte del alcance actual. No hay que implementarlas ni preparar código específico para ellas.** Se listan solo para tenerlas en cuenta en el diseño general:

- **Cabeceras de tabla como etiquetas**: en CSV y xlsx, usar la cabecera de la columna (`nombre`, `paciente`, `titular`…) como etiqueta de sus celdas, para que «Ana Zorbaldo» en la columna `nombre` sume los puntos de una etiqueta.
- **Reversión exacta**: guardar en el mapa todas las formas originales de cada valor (por ejemplo, con tokens de variante como `[PERSON_01.2]`) para que `revert` devuelva el texto exacto.
- **Generalización (`--generalize`)**, desactivada por defecto:
  - en texto libre: edades a rangos, municipios a comarca o provincia, fechas a mes o año;
  - en tablas: k-anonimato;
  - configuración por columnas con `--columns rules.toml`.
- **Revisión con un LLM local** (por ejemplo, vía Ollama) como segunda pasada para buscar datos personales que se hayan escapado. Nunca con un LLM remoto.
- **Versión propia para los diccionarios**, que se puedan actualizar sin cambiar de versión del ejecutable (el modelo NER ya la tiene).
- **Traducción de los mensajes y del informe** (castellano, catalán) con un sistema de i18n. Por defecto, en inglés.