# nemo

[![CI](https://github.com/xavi1312/nemo-app/actions/workflows/ci.yml/badge.svg)](https://github.com/xavi1312/nemo-app/actions/workflows/ci.yml)

**nemo** turns documents into Markdown with the personal data replaced, so
they can be shared with an LLM with as little personal data as possible
(GDPR / Spanish LOPDGDD). Everything runs locally: processing and reverting
documents never open a network connection.

```text
Paciente: Laura Ferzogui Nadal      →  Paciente: [PERSON_01]
DNI: 12345678Z                      →  DNI: [DNI_01]
Teléfono: 612 345 678               →  Teléfono: [PHONE_01]
Diagnóstico: angina estable         →  Diagnóstico: [HEALTH_01]
```

> nemo reduces the risk but does not guarantee anonymization. Always review
> the output and the report before sharing documents.

## What it detects

Spanish and Catalan documents, by validated rules plus a name dictionary:

| Category | Examples |
|---|---|
| identity | DNI, NIE, CIF, NSS (checksums validated), passport, license plate |
| contact | email, phone (Spanish and international), postal address, GPS |
| financial | IBAN (checksum), payment card (Luhn), BIC |
| person | names, by an INE dictionary plus titles (`Sr.`, `Dra.`) and labels (`Paciente:`, `Firmado por`) |
| organization | companies with a legal form (`S.L.`, `S.A.`, `S.C.P.`…) |
| health | medical record numbers, CIP, ICD-10 codes, text after `Diagnóstico:`, `Tratamiento:`… |
| legal | case numbers, NIG, birth dates |
| secret | API keys, JWT, private keys, connection strings, `password=` values |
| technical | IPv4 addresses, user names in paths |

With an installed NER model, names without a title or label, organizations
without a legal form and places are found too; places are always listed for
review instead of being replaced.

Doubtful matches (a name with too little evidence, a DNI with a wrong
control letter) are **not** replaced: they are listed in the report for you
to review.

Input formats: `.txt`, `.md`, `.csv`, `.tsv`, `.json`, `.docx`, `.odt`,
`.xlsx` and `.pdf` (with a text layer; scanned PDFs are reported as needing
OCR).

## Install

macOS (Apple Silicon):

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/xavi1312/nemo-app/releases/latest/download/nemo-cli-installer.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/xavi1312/nemo-app/releases/latest/download/nemo-cli-installer.ps1 | iex"
```

Or download the archive for your system, with its SHA-256 checksum, from the
[latest release](https://github.com/xavi1312/nemo-app/releases/latest):
macOS (Apple Silicon) and Windows (x86_64). Other systems can build from
source.

Requirements: on Windows, the Microsoft Visual C++ Redistributable
(x64), which most systems already have; if Windows says `VCRUNTIME140.dll`
or `MSVCP140.dll` is missing when nemo starts, install it from Microsoft.

To update an installed copy:

```sh
nemo update --check   # only tells whether a new version exists
nemo update           # downloads, verifies and installs it
```

`nemo update` connects to the network only when you run it (the only other
commands that do are `nemo model install` and `nemo model status --check`).
It installs a new version only if its minisign signature matches the public
key built into nemo ([`minisign.pub`](minisign.pub)). It never touches the
NER model.
Copies installed with a package manager are left to that manager. Versions
0.1.x have no `update` command: reinstall them once with the commands above.

### Desktop app (macOS)

The graphical interface is released for macOS (Apple Silicon) and Windows
(x86_64, see «Desktop app (Windows)»). Download
`nemo-gui-aarch64-apple-darwin.dmg` from the
[latest release](https://github.com/xavi1312/nemo-app/releases/latest), open
it and drag **Nemo** onto **Applications**. The `.dmg` comes with its SHA-256
checksum and its minisign signature, which you can check with
[`minisign.pub`](minisign.pub):

```sh
minisign -Vm nemo-gui-aarch64-apple-darwin.dmg -p minisign.pub
```

The app has no Apple Developer ID signature and is not notarized, so macOS
blocks it the first time you open it. To allow it, try to open Nemo once, then
go to **System Settings → Privacy & Security** and click **Open Anyway** next
to the message about Nemo.

When it opens, the app checks whether a new version exists (at most once a
day). It only asks GitHub for the latest version and never sends anything from
your documents. If there is one, an orange button appears in the header, and
you can download and install it from the app. You can turn the check off in
Preferences. Downloading the new `.dmg` and dragging Nemo onto Applications
again still works. Updating never touches the NER and OCR models.

### Desktop app (Windows)

Download `nemo-gui-x86_64-pc-windows-msvc-setup.exe` from the
[latest release](https://github.com/xavi1312/nemo-app/releases/latest) and run
it. It installs Nemo for your user only, without administrator rights, into
`%LOCALAPPDATA%\Programs\Nemo`, adds it to the Start menu and includes
everything it needs (no Visual C++ redistributable to install). It needs
Windows 10 or later. The installer comes with its SHA-256 checksum and its
minisign signature:

```sh
minisign -Vm nemo-gui-x86_64-pc-windows-msvc-setup.exe -p minisign.pub
```

The installer has no code-signing certificate, so Windows SmartScreen may warn
the first time ("Windows protected your PC"): click **More info**, then
**Run anyway**.

On Windows the app does not update itself: to update, download and run the
new installer, which replaces the previous version. Uninstalling (from
Installed apps) leaves your preferences, terms list and models in place.

To build from source (Rust stable):

```sh
cargo install --git https://github.com/xavi1312/nemo-app nemo-cli
```

## Usage

Anonymize a file or a whole directory (the structure is mirrored):

```sh
nemo process --input contract.docx --output ./anon
nemo process --input ./docs --input invoice.pdf --output ./anon
```

Each run writes the Markdown outputs and a `report.md` that lists what was
replaced, what needs review and what failed. The report never contains the
detected values.

### Keep the original format

Markdown is the right format for an AI. When the copies are for a person,
`--keep-format` writes each `.docx` as a `.docx`, each `.odt` as an `.odt` and
each `.pdf` as a `.pdf`, with its layout intact: the file is rewritten in place
and only the replaced values change. Font names are kept as written. Other
formats are still written as Markdown.

```sh
nemo process --input ./docs --output ./anon --keep-format
nemo process --input contract.docx --output contract.anon.docx --keep-format
nemo process --input contract.pdf --output contract.anon.pdf --keep-format
```

Anything Nemo does not analyze is removed from these copies, because it could
hold personal data: document properties (author, company…), comments, tracked
deletions, images (a blank area of the same size stays in their place, so the
layout does not move) and their alternative text, embedded objects and field
codes, and in `.odt` files also the page thumbnail, macros, forms and
settings. The report lists what was removed from each file, never its content.
The original is only read; an output can never be the same file as an input,
not even with `--force`.

**PDF files** get a black bar where each value was, not a code: the glyphs of
the value are removed from the page and a black rectangle of the same size is
drawn in their place, so nothing else on the page moves and the value cannot
be copied from underneath. The bar is **irreversible**. With `--pseudonymize`
the PDF files still get bars, so their values are not in the recovery file and
`revert` cannot put them back; the report counts how many PDF files are in
that case, and the other files of the run are reverted as usual. From a PDF
Nemo also removes its metadata, annotations, form fields, bookmarks, attached
files, images, JavaScript, page thumbnails and the tag structure (so the
output loses its accessibility tags), and an encrypted PDF that Nemo can open
with an empty password comes out unencrypted and without restrictions.

A PDF that Nemo cannot black out safely **comes out as Markdown** instead, and
the report says why: when any page was read with OCR (a scan), when a page has
no text, or when a page has text in a font Nemo cannot split into glyphs, text
drawn with operators Nemo does not read, text inside a reusable drawing
object, a content stream with a compression Nemo cannot read, or text that
does not match what was analyzed. Its name keeps the planned name with the
extension `.md` (`contract.anon.pdf` becomes `contract.anon.md`), under the
usual rules for existing and repeated names (`--force`). Because it is written
as Markdown, it carries codes and goes into the recovery file like any other
Markdown output.

### Named-entity recognition (NER)

When a NER model is installed, `process` also runs it locally to find
people, organizations and places that the rules miss. It never opens a
network connection. Without a model, a single line says how to install one
and the rules run as usual. `--no-ner` turns it off for a run, and the
report header says whether it ran (`NER: on (model 1)`,
`NER: off (no model installed)`, `NER: off (--no-ner)`).

Manage the model with `nemo model`:

```sh
nemo model install                          # download, verify and install the latest model
nemo model install --from nemo-ner-1.tar.xz # install a package downloaded by hand, offline
nemo model status                           # installed version, or "not installed" (offline)
nemo model status --check                   # also ask GitHub whether a newer model exists
nemo model remove                           # delete the installed model
```

The model (~280 MB) is published as its own GitHub release, tagged
`model-ner-v<N>`, with `nemo-ner-<N>.tar.xz` and its `.minisig`. To install
without nemo connecting to the network, download both files from the
[releases page](https://github.com/xavi1312/nemo-app/releases), keep them
side by side with their published names, and pass the package to `--from`.
Either way, the package is installed only if its minisign signature matches
the key built into nemo and every file matches the SHA-256 in its manifest.
It is unpacked into a temporary directory and renamed into place, so a
failed install keeps the previous model. Only one `nemo model` command can
change the model at a time.

The model lives in `nemo/models/ner` inside the user data directory:
`$XDG_DATA_HOME` or `~/.local/share` on Linux, `~/Library/Application Support`
on macOS and `%LOCALAPPDATA%` on Windows. A damaged or incompatible model
stops the run with exit code 1 instead of silently using the rules only.

### Pseudonymize and revert

Keep an encrypted map of the replacements to put the original values back
later, for example into the LLM's answer:

```sh
nemo process --input ./docs --output ./anon --pseudonymize --map ~/secret.map
nemo revert --map ~/secret.map --input answer.md      # writes answer.reverted.md
```

- The map is encrypted with [age](https://age-encryption.org/) and a
  passphrase, asked without echo or read from `NEMO_PASSWORD`. It is never
  taken from a command-line argument.
- The same value keeps its token across runs that share a map.
- The map can never be inside `--output`.

### Your terms list

No detector knows your own clients, projects or internal codes, nor which
detections are false alarms for you. Keep them in a plain text file, one per
line, and pass it with `--terms`:

```text
# my terms
person: Ana Zorbaldo
organization: Proyecto Zafiro
secret: ZX-ALPHA-7
keep: Camino Real
```

```sh
nemo process --input ./docs --output ./anon --terms ~/nemo-terms.txt
```

- `<category>: <value>` is always replaced, with the token of its category.
  Categories: `identity`, `contact`, `financial`, `person`, `organization`,
  `location`, `health`, `legal`, `secret`, `technical`.
- `keep: <value>` is never replaced by an automatic detection. A longer
  detection that contains it (an address around a street name) still is.
- Matches are whole words, ignoring case, accents, spaces and hyphens
  (secrets are compared exactly). Lines starting with `#` are comments.
- A wrong line stops the run with exit code 1, naming the line, never the
  value. At most 1 MiB and 5,000 terms.
- The list holds values in clear text: keep it out of `--output`, where it is
  refused. Inside an input folder it is skipped, not processed. The report
  only shows counts.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Everything was processed |
| 1 | The run could not start (arguments, permissions, password, a damaged NER model) |
| 2 | Completed, but some files failed or need OCR |
| 130 | Cancelled with Ctrl+C |

## Development

The full specification (in Spanish) is in [`SPEC.md`](SPEC.md).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo run -p nemo-cli -- process --input tests/fixtures/input --output /tmp/anon
cargo run -p nemo-gui
```

The workspace has a `core` library (detection, substitution, extraction,
map), a `host` library with what both interfaces share (PDF extraction in a
child process, the Markdown report, the model location and installation, the
map lock, the revert rules, and the download code behind `updater`),
the `nemo` command-line interface and the `nemo-gui` graphical interface.
All test data is invented.

`nemo-gui` (released for macOS Apple Silicon and Windows x86_64, see
«Desktop app (macOS)» and «Desktop app (Windows)») has two tabs. «Protect
documents» is a three-step wizard: prepare the inputs and options, review
the detections value by value (accept uncertain ones, discard false
positives, add missed values by hand), and apply. «Recover original data»
puts the original values back into texts with codes, like `nemo revert`. The
NER and OCR models can be installed from the Prepare screen, by download
(the `updater` feature, on by default) or from a package file. Detected
values stay in memory and are never saved. Its
texts are written in English with Slint `@tr()` and translated to Spanish
in `crates/gui/lang/es/LC_MESSAGES/nemo-gui.po`, which is bundled into the
executable.

## Releases and versioning

nemo follows [Semantic Versioning](https://semver.org/), driven by
[Conventional Commits](https://www.conventionalcommits.org/) with no manual
version picking and no AI involved:

1. Every push to `main` updates a release pull request opened by
   [release-please](https://github.com/googleapis/release-please), with the
   next version (`feat` → minor, `fix` → patch, a breaking change → major;
   minor while below 1.0.0) and the generated `CHANGELOG.md` entry.
2. Merging it tags `vX.Y.Z` and creates a draft GitHub Release.
3. [cargo-dist](https://github.com/axodotdev/cargo-dist) builds the binaries
   for macOS (Apple Silicon) and Windows (x86_64),
   `tools/package-macos-gui.sh` packages the graphical interface as
   `nemo-gui-aarch64-apple-darwin.dmg`, `tools/package-windows-gui.ps1`
   packages it as `nemo-gui-x86_64-pc-windows-msvc-setup.exe` with
   [Inno Setup](https://jrsoftware.org/isinfo.php), a job signs every archive
   and both installers with [minisign](https://jedisct1.github.io/minisign/), and the
   files and signatures are attached and the release is published.

## License

nemo is source-available under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md): you may use, study,
modify and share it for any noncommercial purpose, including personal use,
research, education and use by charities and public institutions.
**Commercial use requires a separate license** from the author; open an
issue to ask.

The name dictionaries are derived from statistics of the Instituto Nacional
de Estadística (INE), reused under CC BY 4.0; see
[`crates/core/data/README.md`](crates/core/data/README.md).
