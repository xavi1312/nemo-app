# Ideas para el futuro

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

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
