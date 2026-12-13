# Tests

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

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
