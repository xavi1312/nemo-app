# Detección

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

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
| `health` | historia clínica / NHC / CIP, códigos CIE-10, texto tras «diagnóstico:», «tratamiento:», etc. (también las formas catalanas «diagnòstic», «al·lèrgia», «anamnesi») | — |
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
- **Apellidos con guion y espacios Unicode**: una palabra con guion cuyas partes son todas apellidos («Pérez-Gómez») puntúa como apellido (+2), sin añadir entradas con guion al diccionario. Los espacios horizontales Unicode (espacio de no separación U+00A0, U+202F, etc.) cuentan como espacios entre palabras y tras un tratamiento («Sr. Pérez»); el texto no se normaliza, así que las posiciones no cambian.
- **Diccionario de nombres**: se construye a partir de las estadísticas públicas de nombres y apellidos del INE (licencia CC BY 4.0), citando la fuente en un `README` junto a los datos. No se usa Idescat: sus datos salen del mismo Padrón y solo añadirían nombres muy raros. Formato: ficheros de texto UTF-8, una entrada por línea, ya normalizada (minúsculas, sin acentos): `data/given_names.txt`, `data/surnames.txt` y `data/common_words.txt` (lista de exclusión, escrita a mano). Las dos primeras las genera la herramienta `tools/dictgen` a partir de los Excel del INE, que no se guardan en el repositorio: parte los nombres compuestos en palabras, quita las partículas y conserva las palabras que llevan al menos 1.000 personas (unos 2.000 nombres y 4.400 apellidos).
- **Limitación conocida**: con el diccionario del INE, algunos topónimos suman nombre y apellido y se sustituyen como persona («Puerto Rico», «Camino Real»). Se acepta: sacar esas palabras del diccionario dejaría sin sustituir apellidos frecuentes como «Río» o «Sierra». Ante la duda, sustituir de más es preferible a filtrar un dato.
- **Etiquetas de salud** (`diagnóstico:`, `tratamiento:`…): se sustituye el texto desde la etiqueta hasta el final de la línea.
- Cada regla tiene la protección de que el crate `regex` siempre tarda un tiempo lineal. Solo se usa `fancy-regex` donde sea imprescindible, y nunca con patrones que proporcione el usuario.
