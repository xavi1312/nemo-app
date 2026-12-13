# Sustitución, mapa y revert

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

## Tokens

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
