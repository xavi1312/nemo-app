# Name detection data

Plain UTF-8 text, one normalized entry per line (lowercase, no accents).
Lines starting with `#` and blank lines are ignored.

| File | Content |
|---|---|
| `given_names.txt` | Given names |
| `surnames.txt` | Surnames |
| `common_words.txt` | Exclusion list: capitalized words that are never names on their own |

## Source

**Provisional.** These lists are a small hand-written seed of very common
Spanish and Catalan names and words, enough to build and test the detector.

They will be replaced by lists built from the public name and surname
statistics of INE (Spain) and Idescat (Catalonia), citing both sources here,
once their reuse terms have been confirmed (see `SPEC.md`).
