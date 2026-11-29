//! The token map on disk, for pseudonymize mode: JSON encrypted with `age`
//! and a passphrase (scrypt).
//!
//! The file is written atomically. Nothing in it is readable without the
//! passphrase: values, token kinds and categories are all inside the
//! encrypted payload.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::iter;
use std::path::Path;

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::run::{RunError, write_atomically};
use crate::substitute::{MapEntry, TokenMap};

/// Identifies the JSON payload.
const FORMAT: &str = "nemo-map";
/// Version of the payload layout.
const VERSION: u32 = 1;

/// A map read from disk, with the date it was first created.
#[derive(Debug, Clone)]
pub struct LoadedMap {
    pub map: TokenMap,
    pub created: String,
}

/// Why a map could not be read or written. Never includes map content.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    #[error("map file not found")]
    NotFound,
    #[error("wrong password for the map")]
    WrongPassword,
    #[error("the map file is damaged or is not a nemo map")]
    Corrupt,
    #[error("the map was written by a newer version of nemo (format {0})")]
    UnsupportedVersion(u32),
    #[error("cannot encrypt the map")]
    Encrypt,
    #[error("cannot access the map file ({kind})")]
    Io { kind: io::ErrorKind },
}

#[derive(Serialize, Deserialize)]
struct Payload {
    format: String,
    version: u32,
    created: String,
    updated: String,
    entries: BTreeMap<String, MapEntry>,
}

/// Encrypts `map` with `passphrase` and writes it to `path`.
pub fn save_map(
    path: &Path,
    map: &TokenMap,
    passphrase: &SecretString,
    created: &str,
    updated: &str,
) -> Result<(), MapError> {
    let payload = Payload {
        format: FORMAT.to_owned(),
        version: VERSION,
        created: created.to_owned(),
        updated: updated.to_owned(),
        entries: map
            .iter()
            .map(|(token, entry)| (token.to_owned(), entry.clone()))
            .collect(),
    };
    let json = serde_json::to_vec(&payload).map_err(|_| MapError::Encrypt)?;

    let encryptor = age::Encryptor::with_user_passphrase(passphrase.clone());
    let mut encrypted = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut encrypted)
        .map_err(|_| MapError::Encrypt)?;
    writer.write_all(&json).map_err(|_| MapError::Encrypt)?;
    writer.finish().map_err(|_| MapError::Encrypt)?;

    write_atomically(path, &encrypted).map_err(|err| match err {
        RunError::Write { kind, .. } => MapError::Io { kind },
        RunError::Cancelled => MapError::Io {
            kind: io::ErrorKind::Interrupted,
        },
    })
}

/// Reads and decrypts the map at `path`.
pub fn load_map(path: &Path, passphrase: &SecretString) -> Result<LoadedMap, MapError> {
    let encrypted = std::fs::read(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => MapError::NotFound,
        kind => MapError::Io { kind },
    })?;
    let decryptor = age::Decryptor::new_buffered(&encrypted[..]).map_err(|_| MapError::Corrupt)?;
    let identity = age::scrypt::Identity::new(passphrase.clone());
    let mut reader = decryptor
        .decrypt(iter::once(&identity as &dyn age::Identity))
        .map_err(|err| match err {
            age::DecryptError::DecryptionFailed | age::DecryptError::NoMatchingKeys => {
                MapError::WrongPassword
            }
            _ => MapError::Corrupt,
        })?;
    let mut json = Vec::new();
    reader
        .read_to_end(&mut json)
        .map_err(|_| MapError::Corrupt)?;

    let payload: Payload = serde_json::from_slice(&json).map_err(|_| MapError::Corrupt)?;
    if payload.format != FORMAT {
        return Err(MapError::Corrupt);
    }
    if payload.version > VERSION {
        return Err(MapError::UnsupportedVersion(payload.version));
    }
    Ok(LoadedMap {
        map: TokenMap::from_entries(payload.entries),
        created: payload.created,
    })
}
