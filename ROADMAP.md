# Nemo roadmap

Features we want to add over time. This file is not a specification: each item is **specified with the maintainer first** (scope, decisions) and only then implemented. Once an item is specified, its behaviour goes into the specification (`SPEC.md` and the area files in `docs/spec/`).

Source: gap analysis against Ocultia and Anonimizar.app (2026-12-11).

## Wanted

| Item | Notes |
|---|---|
| ZIP output for batch runs | Directory processing already exists. |
| Personal term lists with toggleable groups | Extends `--terms`. |
| Sharing term lists | Link or encrypted file. |
| Group variants of one person in the review step | GUI. |
| Local history of processed files | Metadata only, never content. |
| AEPD masking modes (additional provision 7) | For publishing administrative documents. |
| Strip file metadata from outputs | |
| Custom detectors | User-defined rules. |
| Extra categories: dates, amounts, aliases, internal codes | Today only date of birth is detected. |

## Specified

- Layout-preserving output in the original format (`.docx`, `.odt`, `.pdf`), including `.odt` input: see «Salida en el formato original» in `SPEC.md`. Delivery 1 (infrastructure + `.docx`) merged in #44; delivery 2 (`.odt`) merged in #50; delivery 3 (`.pdf`: black bars, and Markdown for the PDFs Nemo cannot black out safely) on `feat/keep-format-pdf`.

## Rejected

- Highlighted output (bold in Markdown, yellow in Word).
- Legacy `.doc` support. Only `.docx` (and `.odt`).

## Out of scope for now

- DMS integrations (enterprise-style custom work).
