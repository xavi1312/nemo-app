//! Checks shared by `nemo update` and the model installs for signed release
//! packages: minisign signatures and bounded decompression.
//!
//! Nothing here opens a network connection, so installing a package from a
//! file works in builds without the `updater` feature.

use std::io::{Read, Write};

/// Largest signature file accepted.
pub const MAX_SIGNATURE_BYTES: u64 = 8 * 1024;

/// Public key that signs release packages (models and the GUI update): the
/// release key built into nemo. `None` when the build embedded none.
///
/// Debug builds (the test suite) accept another key from
/// `NEMO_TEST_RELEASE_PUBLIC_KEY`, so the tests can sign fake packages.
/// Release builds compile this out and always use the built-in key.
pub(crate) fn release_public_key() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Some(key) = std::env::var_os("NEMO_TEST_RELEASE_PUBLIC_KEY") {
        return Some(key.to_string_lossy().into_owned());
    }
    let key = env!("NEMO_RELEASE_PUBLIC_KEY");
    (!key.is_empty()).then(|| key.to_owned())
}

/// Why a signature was refused. Callers turn it into their own message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureError {
    /// The public key built into nemo cannot be decoded.
    InvalidKey,
    /// The signature file is not a minisign signature.
    Malformed,
    /// The data does not match the signature (tampered or another key).
    Mismatch,
    /// The signature is valid but its trusted comment names another package.
    OtherRelease,
    /// The signed data could not be read.
    Unreadable,
}

/// Checks `data` against a minisign signature made with `public_key_base64`
/// whose trusted comment must be exactly `expected_comment`.
///
/// The trusted comment binds a signature to one release and one file, so a
/// validly signed older package cannot be passed off as another one.
pub fn verify_signature(
    data: &[u8],
    signature: &str,
    public_key_base64: &str,
    expected_comment: &str,
) -> Result<(), SignatureError> {
    verify_signature_reader(data, signature, public_key_base64, expected_comment)
}

/// Like [`verify_signature`], reading the signed data from `reader` so a
/// large package never has to be held in memory. Only prehashed signatures
/// (the minisign default) are accepted.
pub fn verify_signature_reader(
    mut reader: impl Read,
    signature: &str,
    public_key_base64: &str,
    expected_comment: &str,
) -> Result<(), SignatureError> {
    let key = minisign_verify::PublicKey::from_base64(public_key_base64)
        .map_err(|_| SignatureError::InvalidKey)?;
    let signature =
        minisign_verify::Signature::decode(signature).map_err(|_| SignatureError::Malformed)?;
    let mut verifier = key
        .verify_stream(&signature)
        .map_err(|_| SignatureError::Mismatch)?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => verifier.update(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(SignatureError::Unreadable),
        }
    }
    verifier.finalize().map_err(|_| SignatureError::Mismatch)?;
    // The trusted comment is covered by the signature verified above.
    if signature.trusted_comment() != expected_comment {
        return Err(SignatureError::OtherRelease);
    }
    Ok(())
}

/// A writer that refuses to grow past a limit (a guard against
/// decompression bombs).
pub struct LimitedWriter<W> {
    inner: W,
    written: u64,
    limit: u64,
    exceeded: bool,
}

impl<W> LimitedWriter<W> {
    pub fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            written: 0,
            limit,
            exceeded: false,
        }
    }

    /// Whether a write was refused because it would pass the limit.
    pub fn exceeded(&self) -> bool {
        self.exceeded
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written + buf.len() as u64 > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("decompressed data is too large"));
        }
        let written = self.inner.write(buf)?;
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const COMMENT: &str = "nemo-ner-model model-ner-v1 nemo-ner-1.tar.xz";

    fn sign(keys: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
        minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            Cursor::new(data),
            Some(comment),
            None,
        )
        .expect("signs")
        .into_string()
    }

    #[test]
    fn each_refusal_has_its_own_reason() {
        let keys = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let key = keys.pk.to_base64();
        let data = b"package";
        let good = sign(&keys, data, COMMENT);
        assert_eq!(verify_signature(data, &good, &key, COMMENT), Ok(()));
        assert_eq!(
            verify_signature(b"package!", &good, &key, COMMENT),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(
            verify_signature(
                data,
                &good,
                &key,
                "nemo-ner-model model-ner-v2 nemo-ner-2.tar.xz"
            ),
            Err(SignatureError::OtherRelease)
        );
        assert_eq!(
            verify_signature(data, "not a signature", &key, COMMENT),
            Err(SignatureError::Malformed)
        );
        assert_eq!(
            verify_signature(data, &good, "not a key", COMMENT),
            Err(SignatureError::InvalidKey)
        );
    }

    #[test]
    fn a_read_error_is_reported_as_unreadable() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk error"))
            }
        }
        let keys = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let signature = sign(&keys, b"package", COMMENT);
        assert_eq!(
            verify_signature_reader(Failing, &signature, &keys.pk.to_base64(), COMMENT),
            Err(SignatureError::Unreadable)
        );
    }

    #[test]
    fn decompression_is_bounded() {
        let mut writer = LimitedWriter::new(Vec::new(), 4);
        assert!(writer.write_all(b"1234").is_ok());
        assert!(!writer.exceeded());
        assert!(writer.write_all(b"5").is_err());
        assert!(writer.exceeded());
        assert_eq!(writer.into_inner(), b"1234");
    }
}
