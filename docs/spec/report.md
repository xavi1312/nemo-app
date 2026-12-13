# Informe

> Parte de la especificación de Nemo. Índice, invariantes y tabla de áreas en [`SPEC.md`](../../SPEC.md).

El informe sirve para que el usuario sepa qué se ha hecho, qué tiene que revisar y qué ha fallado, **sin que el propio informe contenga datos personales**. Puede acabar subido al LLM junto con el resto de la salida, así que nunca incluye valores detectados ni rutas de usuario completas.

## Secciones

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

## Ejemplo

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
