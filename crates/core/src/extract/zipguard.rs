//! Zip reading with limits against zip bombs (DOCX, ODT and XLSX are zips).

use std::io::{Cursor, Read};

use zip::ZipArchive;
use zip::result::ZipError;

use super::ExtractError;

/// First bytes of an OLE compound file: password-protected Office documents
/// (and legacy .doc/.xls files) use this container instead of a zip.
const OLE_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

pub(crate) struct ZipLimits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

/// Limits from the spec: 2,000 entries, 60 MB per entry, 150 MB in total.
pub(crate) const LIMITS: ZipLimits = ZipLimits {
    max_entries: 2_000,
    max_entry_bytes: 60 * 1024 * 1024,
    max_total_bytes: 150 * 1024 * 1024,
};

/// An opened zip that tracks how much it has decompressed.
pub(crate) struct GuardedZip<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    limits: &'a ZipLimits,
    format: &'static str,
    total: u64,
}

impl<'a> GuardedZip<'a> {
    pub(crate) fn open(
        bytes: &'a [u8],
        format: &'static str,
        limits: &'a ZipLimits,
    ) -> Result<Self, ExtractError> {
        if bytes.starts_with(OLE_MAGIC) {
            return Err(ExtractError::Encrypted);
        }
        let archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|_| ExtractError::Corrupt { format })?;
        if archive.len() > limits.max_entries {
            return Err(ExtractError::TooLarge {
                limit: "maximum number of zip entries",
            });
        }
        Ok(Self {
            archive,
            limits,
            format,
            total: 0,
        })
    }

    /// Names of every entry, in archive order.
    pub(crate) fn names(&self) -> Vec<String> {
        self.archive
            .file_names()
            .filter_map(|name| name.ok().map(|n| n.into_owned()))
            .collect()
    }

    /// Decompresses an entry, or returns `None` if it does not exist. The real
    /// decompressed size is counted, never the size declared in the header.
    pub(crate) fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, ExtractError> {
        let format = self.format;
        let entry = match self.archive.by_name(name) {
            Ok(entry) => entry,
            Err(ZipError::FileNotFound) => return Ok(None),
            Err(_) => return Err(ExtractError::Corrupt { format }),
        };
        let mut data = Vec::new();
        entry
            .take(self.limits.max_entry_bytes + 1)
            .read_to_end(&mut data)
            .map_err(|_| ExtractError::Corrupt { format })?;
        let len = data.len() as u64;
        if len > self.limits.max_entry_bytes {
            return Err(ExtractError::TooLarge {
                limit: "maximum size of a zip entry",
            });
        }
        self.total += len;
        if self.total > self.limits.max_total_bytes {
            return Err(ExtractError::TooLarge {
                limit: "maximum uncompressed size",
            });
        }
        Ok(Some(data))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn zip(files: &[(&str, usize)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, size) in files {
            zip.start_file(*name, SimpleFileOptions::default())
                .expect("start");
            zip.write_all(&vec![b'x'; *size]).expect("write");
        }
        zip.finish().expect("finish").into_inner()
    }

    const TINY: ZipLimits = ZipLimits {
        max_entries: 3,
        max_entry_bytes: 10,
        max_total_bytes: 15,
    };

    #[test]
    fn reads_entries_within_limits() {
        let bytes = zip(&[("a", 10), ("b", 5)]);
        let mut guarded = GuardedZip::open(&bytes, "docx", &TINY).expect("opens");
        assert_eq!(guarded.read("a").expect("reads").map(|d| d.len()), Some(10));
        assert_eq!(guarded.read("missing").expect("reads"), None);
        assert_eq!(guarded.read("b").expect("reads").map(|d| d.len()), Some(5));
    }

    #[test]
    fn rejects_too_many_entries() {
        let bytes = zip(&[("a", 1), ("b", 1), ("c", 1), ("d", 1)]);
        assert!(matches!(
            GuardedZip::open(&bytes, "docx", &TINY),
            Err(ExtractError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_an_oversized_entry() {
        let bytes = zip(&[("a", 11)]);
        let mut guarded = GuardedZip::open(&bytes, "docx", &TINY).expect("opens");
        assert!(matches!(
            guarded.read("a"),
            Err(ExtractError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_too_much_in_total() {
        let bytes = zip(&[("a", 10), ("b", 10)]);
        let mut guarded = GuardedZip::open(&bytes, "docx", &TINY).expect("opens");
        assert!(guarded.read("a").is_ok());
        assert!(matches!(
            guarded.read("b"),
            Err(ExtractError::TooLarge { .. })
        ));
    }
}
