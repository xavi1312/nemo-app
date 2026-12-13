# API del núcleo

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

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
