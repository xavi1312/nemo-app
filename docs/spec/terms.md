# Lista de términos

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

## Objetivo y alcance

Ningún detector conoce los datos propios de cada usuario: nombres de clientes, de proyectos, códigos internos o productos que no están en el diccionario del INE ni los reconoce el NER. Tampoco sabe qué detecciones son falsos positivos en su caso (el nombre de la propia empresa, o topónimos como «Camino Real» que se sustituyen como persona, ver «Detección»).

La **lista de términos** es un fichero de texto del usuario con dos tipos de entradas:
- **Proteger**: valores que se sustituyen siempre, con la categoría que diga el usuario.
- **Conservar**: valores que nunca se sustituyen por una detección automática.

Nemo la lee en cada ejecución, así que lo que se añade una vez sirve para todas las siguientes. Funciona igual en los dos modos (anonimizar y seudonimizar).

## Formato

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

## Funcionamiento

Los términos se aplican después de `analyze` y antes de revisar y de `apply`, sobre todos los análisis de la ejecución a la vez:

- **Proteger**: cada término se busca igual que un dato añadido a mano (ver «API del núcleo»): todas sus apariciones en todos los ficheros, solo palabras completas y con la normalización de la sustitución (los secretos, tal cual). Cada aparición se añade como `Hit` con `rule_id: "terms"`, la categoría del término y `confidence: High`. Su tipo de token sale de la categoría, igual que en las manuales (`[PERSON_01]`, `[ORG_01]`, `[ID_01]`…), y comparte token con las detecciones automáticas del mismo valor.
- **Conservar**: se descarta cada detección automática cuyo tramo quede **entero** dentro de una aparición de un término a conservar (palabras completas, misma normalización). Una detección más larga que lo contiene no se descarta: con `keep: Camino Real`, la persona «Camino Real» se descarta, pero la dirección «Calle Camino Real 5» se sigue sustituyendo.
- **Ante la duda, se sustituye**: conservar nunca descarta una detección de la lista ni una añadida a mano. Si un término a proteger aparece dentro de uno a conservar (`organization: Zafiro` y `keep: Proyecto Zafiro`), «Zafiro» se sustituye igualmente.
- Los solapamientos se resuelven después con las reglas de siempre (ver «Detección»): una dudosa (`Low`) nunca tapa una detección de la lista.
- Un término a proteger que no aparece en ningún fichero no es un error; solo cuenta en el informe.

## API del núcleo

- `TermList::parse(&str) -> Result<TermList, TermListError>` valida el texto. `core` no lee el fichero: lo lee `host`, que es quien comprueba el tamaño y la ruta.
- `TermList::apply_to(&mut [Analysis]) -> TermStats` añade las detecciones de proteger y descarta las de conservar. `TermStats` solo tiene recuentos: términos encontrados y no encontrados, apariciones sustituidas y detecciones conservadas.
- `TermListError` indica la línea y el motivo, nunca el valor.
- Las detecciones descartadas por conservar no desaparecen del `Analysis`: quedan marcadas con el motivo `in keep list`, para que la interfaz gráfica pueda mostrarlas y deshacerlas.

## CLI

- `nemo process … --terms <FILE>`. Es opcional y no se puede repetir.
- La lista se carga y se valida **antes** de procesar nada, igual que el mapa, para que un error falle en el acto (código `1`).
- **Ubicación**: no puede estar dentro de `--output` ni coincidir con una entrada, una salida, el informe o el mapa. Si está dentro de un directorio de entrada, se omite al recorrerlo, para que no acabe procesada como un documento más.
- Nemo nunca escribe la lista desde la CLI: la edita el usuario.

## Informe

- En la cabecera, la línea `Terms list: used`, **sin su ruta**, igual que el mapa.
- En el resumen, una tabla `Terms list` solo con recuentos: términos de la lista encontrados y no encontrados, apariciones sustituidas por la lista y detecciones conservadas por la lista. Nunca los valores. La terminal muestra los mismos recuentos en una línea.
- En el detalle por fichero, las detecciones de la lista cuentan en su categoría, como las demás.

## Privacidad

- La lista contiene valores en claro, así que es la única excepción a la regla de no guardar valores en disco. Por eso Nemo nunca la crea ni la escribe por su cuenta: la ruta la elige el usuario y, desde la interfaz gráfica, solo se escribe cuando el usuario lo pide (ver «Revisión»).
- Nunca se cifra: tiene que poder editarse a mano. Si el usuario necesita protegerla, la guarda donde guarde el resto de los documentos sensibles.
- Ni los logs, ni los errores, ni el informe muestran sus valores.
