# CLI

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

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

## Entrada y salida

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

## Otras reglas

- `--pseudonymize` exige `--map`. El mapa **no puede** estar dentro de `--output`.
- La contraseña del mapa se pide de forma interactiva, sin mostrarla en pantalla. Como alternativa, se lee de la variable de entorno `NEMO_PASSWORD`, nunca de un argumento.
- Si el mapa ya existe, se carga y se amplía, para mantener los tokens entre ejecuciones.
- `revert` sustituye los tokens por los valores originales y avisa de los tokens que no encuentre en el mapa. Igual que `process`, acepta ficheros sueltos o directorios. Si no se indica `--output`, escribe `<name>.reverted.md` al lado del original, sin sobrescribirlo nunca.
- Códigos de salida:
  - `0`: todo correcto;
  - `1`: error que impide la ejecución (argumentos, permisos, contraseña);
  - `2`: completado, pero con ficheros fallidos o pendientes de OCR;
  - `130`: cancelado por el usuario (Ctrl+C).

## Terminal

Al acabar, la CLI muestra solo el resumen (ficheros y detecciones por categoría), el número de detecciones dudosas y la ruta del informe. Con `--verbose`, muestra también el progreso de cada fichero, igualmente sin mostrar ningún valor.

## Decisiones de la CLI

- **Códigos de salida**: un argumento incorrecto también sale con `1` (no con el `2` que usa `clap` por defecto, que aquí significa «completado con problemas»). Los ficheros omitidos por formato no soportado no cuentan como problema: solo los fallidos y los pendientes de OCR dan `2`.
- **PDF en un proceso aparte**: cada PDF se extrae con `nemo extract-worker <ruta>` (subcomando oculto). Si el OCR está activo, el hijo recibe también la ruta del modelo de OCR, dibuja y lee él mismo las páginas sin texto y envía una línea de progreso por cada página leída. Si el proceso hijo revienta, pasa más de 5 minutos sin terminar ni enviar progreso, o produce más de 64 MiB de texto, se detiene y el fichero se registra como fallido; el límite de texto evita que el proceso padre se quede sin memoria con un PDF que se infla a un texto enorme. No se fija un límite duro de memoria en el hijo (no es portable entre sistemas). El hijo descarta su stderr y silencia sus *panics*. Con `--keep-format`, la reescritura de cada PDF (tachar y guardar) también se hace en un proceso hijo, con los mismos límites; el hijo escribe el PDF en un temporal junto a la salida y el padre lo renombra.
- **Panics**: la CLI instala un *panic hook* que solo dice que ha habido un error interno, sin el mensaje, que podría citar contenido del documento. No se instala ningún logger.
- **Ctrl+C**: el primero cancela entre ficheros (o entre páginas de un PDF, o entre ventanas del NER), termina de escribir el fichero en curso si ya estaba escribiéndose (si aún estaba en la extracción o la detección, se descarta sin escribir nada) y sale con `130` sin escribir informe. Un segundo Ctrl+C sale en el acto con `130`; como las salidas se escriben de forma atómica, no queda ninguna a medias (como mucho, un fichero temporal oculto). En modo seudonimizar, en cambio, el segundo Ctrl+C no sale: avisa y espera a guardar el mapa, porque sin él las salidas ya escritas no se podrían revertir, y con un mapa existente una ejecución posterior reutilizaría esos números de token para otros valores. Si el proceso muere de forma abrupta (por ejemplo, con `kill -9`), el mapa no se guarda: es una limitación conocida.
- **Errores de escritura**: si no se puede escribir la salida de un fichero (disco lleno, permisos, un fichero que ocupa el lugar de una carpeta), ese fichero se registra como fallido y se sigue con los demás. Los ficheros temporales usan un nombre corto (`.nemo-<pid>-<n>.tmp`) para no superar el límite de longitud de nombre aunque la salida tenga un nombre muy largo.
- **El informe nunca sustituye una entrada**: si la ruta del informe coincide con un fichero de entrada, se rechaza la ejecución, también con `--force`.
- **Informe**: la fecha se escribe en UTC. La cabecera indica las opciones usadas (`--force`, `--verbose`) y las entradas tal como se pasaron, relativas al directorio de trabajo. En «Errores» también se avisa de las páginas o hojas que no se pudieron leer.
- **Progreso**: en una terminal se muestra una barra en stderr; con `--verbose`, una línea por fichero con el número de sustituciones y de dudosas. Los nombres de los ficheros sí aparecen (igual que en el informe), nunca los valores detectados.
