# Interfaz gráfica

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

Es un crate `gui` (Slint) que usa la misma API de `core` que la CLI y nunca depende de `cli`. Su razón de ser es el paso que la CLI no tiene: **revisar las detecciones entre `analyze` y `apply`**.

## Alcance

- **v1**: el flujo principal (elegir entradas → opciones → analizar → revisar → aplicar → resultado) y el estado de los modelos NER y OCR, solo de lectura.
- **v2**: `revert` y la instalación de los modelos desde la interfaz.
- **v3**: el rediseño de este apartado (dirección C): un asistente de cuatro pasos, la carpeta de salida elegida justo antes de escribir, pantallas propias para Modelos y Recuperar, y la interfaz en castellano y catalán con el idioma guardado.
- **v4**: la lista de términos (ver «Lista de términos»): elegirla al proteger y ampliarla desde la revisión.
- **v5**: la revisión del tablero 6C con la alta a mano del 7A (ver «Revisión»): un documento cada vez con sus dudas, el texto original y el que verá la IA en paralelo, y un icono de preferencias en la cabecera.
- **v6**: actualizar la propia interfaz en macOS (ver «Actualizar desde la interfaz»): un aviso naranja en la cabecera cuando hay una versión nueva, y la descarga y la instalación desde la propia aplicación.
- **v7**: Recover data como segundo modo (tablero *1 · Dos modos* del lienzo de Recuperar, ver «Recover data»): un interruptor «Protect documents | Recover data» en la cabecera y la pantalla como una columna guiada de tres pasos.
- La instalación de modelos sigue la regla de siempre: el código de red vive solo en el módulo de red (`nemo_host::net`), detrás de la feature `updater`, que la interfaz activa por defecto. Sin ella, la interfaz no contiene código de red y solo instala desde un paquete descargado a mano.

## Diseño de referencia

**Diseño de referencia**: la **fila C** del lienzo, pantallas *C1 · Documents* a *C9 · Recover results*: <https://claude.ai/artifact/5bUzYT1cmEBtpE6nxbhQmC>.
- Las filas A (barra lateral) y B (asistente de un valor cada vez) quedan en el lienzo solo como comparación. La C junta el marco guiado de la B con la revisión de la A.
- El lienzo muestra la estructura y el comportamiento. Sus textos en inglés son los que llevan los `@tr()`, y los datos que aparecen son inventados.
- **Aspecto**: fondo neutro cálido, superficies blancas y un único color de acento (verde azulado) para las acciones. El color solo distingue **categorías de datos** (persona, identidad, contacto, lugar, salud…), nunca decora. Los tokens (colores, tipografía, radios, espacios) viven en `theme.slint`. No se incluye ninguna fuente: se usa la del sistema, y una monoespaciada para los códigos.
- **Jerarquía del texto**: cuatro tamaños. 28 px en negrita para el título de la pantalla, uno por pantalla; 18 px en seminegrita para el título de un bloque (opciones, el paso abierto y secciones); 14 px para lo que se lee o se pulsa, incluidos los avisos; y 12 px para los datos secundarios. El texto de los documentos en la revisión va aparte, a 15 px. El título de cada pantalla y la línea que lo explica se alinean a la izquierda, con el contenido.
- **Esquinas según la función**: 4 px en los controles (botones, campos y filas), 8 px en los paneles (tarjetas, menús, ventanas flotantes e iconos con fondo) y 2 px en los dos textos de la revisión. Los interruptores, las píldoras y los círculos son redondos.

## Marco

- No hay barra lateral. Una **cabecera** fija con:
  - a la izquierda, el logo y, junto a él, el **interruptor de modo** «**Protect documents** | **Recover data**», con el modo actual marcado. Proteger y recuperar son las dos tareas de Nemo y están al mismo nivel. Cambiar de modo no pierde nada: el asistente vuelve al paso en el que estaba y Recover data conserva lo que se había rellenado;
  - en el centro, el progreso del asistente como **texto**, sin círculos: los pasos hechos como **«✓ Documents»**, el actual como **«3 · Review»** en el color de acento y en negrita, y los siguientes («4 · Save») en gris. En la pantalla final todos están hechos;
  - a la derecha, el **aviso de actualización** (un botón redondo naranja, solo cuando hay una versión nueva; ver «Actualizar desde la interfaz»), el **menú de idioma** (globo y el nombre del idioma actual) y, en el extremo, un **botón de preferencias solo con icono** (controles deslizantes), con la etiqueta accesible «Preferences». Abre la pantalla **Preferences** (el apartado «Updates» y, debajo, los modelos, que siguen igual), y se muestra activo mientras está abierta.
- En **Recover data**, el progreso es el de sus tres pasos («✓ Texts · 2 · Recovery file · 3 · Where to save»), con las mismas reglas; con los resultados en pantalla, todos están hechos. En **Preferences** no hay progreso y ningún modo del interruptor está marcado: se vuelve con el interruptor, sin perder nada.
- No se puede cambiar de pantalla desde la cabecera mientras se analiza, se escribe, se recupera o se instala un modelo.
- Cada paso tiene una sola tarea, un título que es una pregunta, y un pie con «Back» a la izquierda y la acción principal a la derecha.

## Asistente: cuatro pasos y Hecho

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
   Mientras se guarda, cerrar la ventana no hace nada: el guardado termina (copias, archivo de recuperación e informe) y solo después se puede cerrar, para no dejar salidas con códigos sin su archivo de recuperación.
   - Encima de la carpeta, un selector con los dos modos de salida (ver «Salida en el formato original»):
     - **«For an AI»**, seleccionado por defecto, con el subtítulo «Markdown text, the format AI tools read best.»
     - **«Same as the original»**, con el subtítulo «Word, OpenDocument and PDF keep their layout. Images are removed, and values in PDFs are blacked out.»
   - Con una sola entrada en el modo «Same as the original», el fichero que se puede elegir tiene la extensión del original.
   - En modo seudonimizar con «Same as the original», si hay PDF, «Worth a look first» lo avisa: «{n} PDF file can't be undone: values are blacked out.» / «{n} PDF files can't be undone: values are blacked out.»
   - El análisis se hace con un plan provisional. Al guardar, la ruta de salida se valida y se vuelve a planificar con ella. Se comprueba también que el archivo de recuperación no quede dentro de la salida. Si algo falla, el error se muestra en esta pantalla y la revisión sigue intacta.
   - Si falla la escritura, se vuelve a Documents con el error, como en la v2.
5. **Done**: cabecera de éxito con el destino y «Open report» y «Open folder». Siguientes pasos: **«When the AI answers, put the names back»** (abre Recover data) y **«Protect more documents»**, con el subtítulo «Start again with other files or folders» (vuelve a Documents vacío; si se seudonimizaba, el archivo de recuperación sigue elegido para mantener los mismos códigos). Debajo va la tabla de ficheros con su estado y número de sustituciones, y un pie que recuerda que Nemo reduce el riesgo pero no garantiza la anonimización. Esta pantalla ya no muestra ningún valor.

## Models

- Es el apartado de modelos de la pantalla **Preferences**, debajo de «Updates» (ver «Actualizar desde la interfaz»). Cada modelo (NER: «Names, organisations and places»; OCR: «Scanned pages and images») muestra su estado y para qué sirve, la casilla **«Use when analysing»** (marcada solo si está instalado) y sus acciones:
  - «Install» descarga el paquete más reciente, con progreso y cancelación;
  - «Check for update» o «Update» si ya está instalado;
  - «Install from file…» instala un paquete `nemo-<kind>-<N>.tar.xz` con su `.minisig` al lado.
- La comprobación de la firma, el desempaquetado y el bloqueo son los de `nemo model install` (`nemo_host::models`). Mientras se instala no se puede analizar.
- Una nota explica cómo instalar sin internet en ese ordenador.
- **OCR**: con el modelo instalado y la casilla marcada, las páginas escaneadas y las imágenes se leen como en `process`. Sin él, los PDF escaneados quedan pendientes de OCR y las imágenes se omiten. Un modelo dañado detiene el análisis con un mensaje que pide reinstalarlo, nunca se ignora en silencio.

## Recover data

**Diseño de referencia**: tablero *1 · Dos modos* del lienzo de Recuperar: <https://claude.ai/artifact/XRk4NV3tr6t3t2Pny3ZfWa>. Los demás tableros quedan solo como comparación.

- Es una sola pantalla con las mismas reglas que `revert` (la lógica es compartida, en `nemo_host::revert`): una **columna guiada** de tres pasos, en tarjetas numeradas:
  1. **Texts with codes**: textos `.md`, `.markdown` o `.txt` (ficheros o carpetas, también arrastrándolos). Lo que no se puede recuperar se marca antes de empezar.
  2. **Recovery file**: el archivo de recuperación y su contraseña.
  3. **Where to save**: junto a cada texto como `<name>.reverted.md`, o en una carpeta vacía o nueva. Nunca se sobrescribe un fichero.
- Solo el paso actual está abierto. «Continue» pasa al siguiente cuando el paso está completo (al menos un texto que se pueda recuperar; un archivo y una contraseña). Un paso hecho se resume en una línea («2 texts · answer.md, summary.txt»; el nombre del archivo de recuperación; dónde se guarda) con «Change», que lo vuelve a abrir. Los pasos siguientes se ven atenuados con su resumen. Arrastrar textos a la ventana los añade aunque el paso 1 esté cerrado.
- El pie tiene siempre la acción principal, «Recover N texts», activa en cuanto hay textos, archivo y contraseña, esté abierto el paso que esté.
- Si al recuperar falla el archivo de recuperación (contraseña incorrecta, no encontrado, dañado, de una versión más nueva, en uso o sin acceso), se vuelve a abrir el paso 2 con el error.
- Al terminar, la misma pantalla muestra el resumen («2 of 4 texts recovered») y una fila por texto: recuperado; recuperado con códigos que no están en el archivo de recuperación (con los primeros, que son códigos y no valores); u omitido, con el motivo y qué hacer. «Recover more texts» vuelve al formulario, en el paso 1.
- La contraseña se borra del formulario después de usarla.

## Revisión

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
  - Si después el usuario oculta o deshace ese mismo valor, la alta pendiente en «Always leave as is» se retira y Guardar no la escribe. Añadir a mano un valor que antes se dejó tal cual anula esa decisión: queda oculto en todas partes, el aviso es cierto y la barra lateral lo lista como añadido a mano; deshacer la alta devuelve la decisión anterior.
  - Estas altas no se escriben al momento: se escriben en el paso 4, al guardar, añadiendo líneas al final del fichero (o creándolo), de forma atómica. Si una línea ya existe, no se repite. Si un valor va a proteger y ya está en conservar, o al revés, se cambia de sección en vez de duplicarlo.
  - Deshacer una detección de la lista no la quita del fichero. Para quitarla, se edita el fichero.

## Vocabulario y privacidad

- **Vocabulario para el usuario**: la interfaz no habla de «mapa» ni de «tokens». El mapa es el **«Archivo de recuperación»** y su contraseña, la **«Contraseña del archivo de recuperación»**; los tokens son **códigos**. Los errores del mapa se muestran con ese vocabulario y traducidos. La CLI y el informe no cambian.
- Para revisar hay que ver los valores detectados, así que la vista de revisión **sí los muestra**. Es la única excepción a la regla de no mostrar valores, y no se extiende a logs, errores, panics ni al informe.
- Los valores **solo están en memoria**: no se guardan en disco (ni caché, ni sesión guardada, ni recientes) y se descartan al guardar o al cerrar la ventana. La pantalla Done ya no muestra ninguno. La única excepción es la lista de términos, y solo con los valores que el usuario ha pedido añadir (ver «Lista de términos»).
- La lista de términos se llama **«Your terms list»**, y sus dos partes, **«Always protect»** y **«Always leave as is»**.

## Idioma de la interfaz

- La interfaz está en **castellano y catalán**. El usuario elige el idioma en el menú de la cabecera, que muestra los nombres en su propio idioma («Español», «Català») sin más texto. El cambio se aplica al momento.
- **La elección se guarda** y se usa en los siguientes arranques. La primera vez, sin elección guardada, se usa el idioma del sistema si es uno de los soportados; si no, castellano.
- La preferencia se guarda en `gui-preferences.json`, dentro del directorio de configuración del usuario: `~/Library/Application Support/nemo/` en macOS, `%APPDATA%\nemo\` en Windows y `$XDG_CONFIG_HOME/nemo/` (o `~/.config/nemo/`) en Linux. Solo contiene el idioma: nunca rutas, valores ni nada de los documentos. Se escribe de forma atómica. Si el fichero no se puede leer o está dañado, se ignora y se usa el idioma del sistema. Si no se puede escribir, el idioma cambia igual durante la sesión.
- Los textos se escriben **en inglés** con `@tr("...")`, como el resto del programa (ver «Idioma»). Cada traducción es un fichero gettext (`lang/<código>/LC_MESSAGES/nemo-gui.po`). `slint_build` los incluye dentro del ejecutable con `with_bundled_translations()`, y se seleccionan con `select_bundled_translation()`. No hace falta ningún fichero ni librería externa.
- Añadir un idioma consiste en añadir otro `.po` y su entrada en el menú.

## Icono de la aplicación

Es el logo de la cabecera (cuadrado oscuro con una «N» blanca). Se dibuja con `crates/gui/assets/make-icons.swift`, que genera `icon.png`, `icon-macos.png`, `nemo.ico` y `nemo.icns`.
- Con la aplicación abierta, en Windows y Linux es el icono de la ventana y de la barra de tareas. En macOS se pone en el Dock al arrancar, porque macOS ignora el icono de la ventana.
- En Windows, `nemo-gui.exe` lleva además `nemo.ico` incrustado, que es el que muestran el Explorador y los accesos directos.
- `nemo.icns` es el icono de `Nemo.app` en macOS (ver «Instalador»). `icon.png` queda listo para el `.desktop` de Linux, que todavía no se publica.

## Instalador

- **Qué se publica**: cada release de GitHub incluye, junto a los archivos de la CLI, `nemo-gui-aarch64-apple-darwin.dmg` para macOS Apple Silicon y `nemo-gui-x86_64-pc-windows-msvc-setup.exe` para Windows x86_64 (ver «Instalador de Windows»). Al abrir el `.dmg` muestra `Nemo.app` y un acceso directo a `Applications` para arrastrarla.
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

## Instalador de Windows

- **Formato**: un instalador de [Inno Setup](https://jrsoftware.org/isinfo.php) 6, `nemo-gui-x86_64-pc-windows-msvc-setup.exe`, con su `.sha256` y su `.minisig` como los demás archivos. El comentario de confianza de la firma es `nemo-gui <tag> nemo-gui-x86_64-pc-windows-msvc-setup.exe`.
- **Instalación por usuario, sin permisos de administrador** (`PrivilegesRequired=lowest`): se instala en `%LOCALAPPDATA%\Programs\Nemo` y crea el acceso «Nemo» en el menú Inicio. El acceso en el escritorio es opcional y viene desmarcado. Al terminar ofrece abrir Nemo. Solo para Windows 10 o posterior en x64.
- **Qué instala**: `nemo-gui.exe` (compilado en modo release para `x86_64-pc-windows-msvc`, con las features por defecto, que ya lleva `nemo.ico` incrustado) y las DLL del runtime de Visual C++ (`Microsoft.VC143.CRT`) junto a él. El ejecutable usa el runtime dinámico de MSVC por `ort` (ver «Plataformas» del NER); llevar las DLL en la carpeta de la aplicación, como permite Microsoft, evita que el usuario tenga que instalar nada más. Los procesos hijos vuelven a lanzar `nemo-gui.exe` con `current_exe`, así que no hace falta nada más.
- **Idiomas del asistente**: inglés, castellano y catalán, los que trae Inno Setup. Se elige según el idioma del sistema.
- **Identidad**: un `AppId` fijo, para que una versión nueva se instale encima de la anterior y para que haya una sola entrada en «Aplicaciones instaladas», con el nombre `Nemo`, la versión de `[workspace.package]` y el editor `Nemo`. Si Nemo está abierto al instalar, el instalador pide cerrarlo.
- **Desinstalación**: desde «Aplicaciones instaladas» o el menú Inicio. Borra solo lo que instaló. Nunca toca las preferencias (`%APPDATA%\nemo\`), la lista de términos ni los modelos (`%LOCALAPPDATA%\nemo\models\`).
- **Sin firma de código** (como en macOS, de momento): Windows SmartScreen avisa la primera vez («Windows protegió su PC») y hay que pulsar «Más información» → «Ejecutar de todas formas». El README lo explica.
- **Construcción**: el script `tools/nemo-gui.iss` describe el instalador y `tools/package-windows-gui.ps1` compila `nemo-gui`, copia las DLL del runtime desde la instalación de Visual Studio (con `vswhere`), ejecuta `ISCC` y escribe el `.sha256`. El workflow `package-gui-windows.yml` lo ejecuta en `windows-2022` desde `release.yml`, antes de `sign-release.yml`, y también en los pull requests que cambian estos ficheros, porque CI no compila la interfaz para Windows. Si el runner no tiene Inno Setup, lo instala con Chocolatey.
- **Actualizaciones**: la interfaz no se actualiza sola en Windows (ver «Actualizar desde la interfaz»): se descarga el instalador nuevo y se ejecuta encima. `winget` sigue publicando solo la CLI (el `installers-regex` solo acepta el `.zip`).

## Actualizar desde la interfaz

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
