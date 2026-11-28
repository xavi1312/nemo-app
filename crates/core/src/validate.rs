//! Checksum validators for Spanish identifiers and financial numbers.
//!
//! Every validator accepts the raw matched text: separators (spaces, hyphens,
//! dots and slashes) are ignored and letters are compared case-insensitively.

const DNI_LETTERS: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";
const CIF_CONTROL_LETTERS: &[u8; 10] = b"JABCDEFGHI";

/// Removes separators and uppercases the remaining characters. Returns `None`
/// for non-ASCII input, so callers can slice by byte offsets safely.
fn compact_ascii(raw: &str) -> Option<String> {
    raw.is_ascii().then(|| compact(raw))
}

/// Removes separators and uppercases the remaining characters.
fn compact(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, ' ' | '-' | '.' | '/'))
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn dni_letter(number: u32) -> u8 {
    DNI_LETTERS[(number % 23) as usize]
}

/// Spanish DNI: 8 digits followed by a control letter.
pub fn is_valid_dni(raw: &str) -> bool {
    let Some(s) = compact_ascii(raw) else {
        return false;
    };
    if s.len() != 9 {
        return false;
    }
    let (digits, letter) = s.split_at(8);
    if !all_digits(digits) {
        return false;
    }
    match digits.parse::<u32>() {
        Ok(n) => letter.as_bytes()[0] == dni_letter(n),
        Err(_) => false,
    }
}

/// Spanish NIE: X, Y or Z, 7 digits and a control letter.
pub fn is_valid_nie(raw: &str) -> bool {
    let Some(s) = compact_ascii(raw) else {
        return false;
    };
    if s.len() != 9 {
        return false;
    }
    let prefix = match s.as_bytes()[0] {
        b'X' => '0',
        b'Y' => '1',
        b'Z' => '2',
        _ => return false,
    };
    let digits = &s[1..8];
    if !all_digits(digits) {
        return false;
    }
    let number = format!("{prefix}{digits}");
    match number.parse::<u32>() {
        Ok(n) => s.as_bytes()[8] == dni_letter(n),
        Err(_) => false,
    }
}

/// Spanish CIF: organization letter, 7 digits and a control digit or letter.
pub fn is_valid_cif(raw: &str) -> bool {
    let Some(s) = compact_ascii(raw) else {
        return false;
    };
    if s.len() != 9 {
        return false;
    }
    let bytes = s.as_bytes();
    let kind = bytes[0];
    if !b"ABCDEFGHJNPQRSUVW".contains(&kind) {
        return false;
    }
    let digits = &s[1..8];
    if !all_digits(digits) {
        return false;
    }

    let mut sum = 0u32;
    for (i, b) in digits.bytes().enumerate() {
        let d = u32::from(b - b'0');
        if i % 2 == 0 {
            // Odd positions (1st, 3rd, 5th, 7th): double and add its digits.
            let doubled = d * 2;
            sum += doubled / 10 + doubled % 10;
        } else {
            sum += d;
        }
    }
    let control_digit = (10 - sum % 10) % 10;
    let control_letter = CIF_CONTROL_LETTERS[control_digit as usize];
    let digit_char = b'0' + control_digit as u8;

    let control = bytes[8];
    match kind {
        // These organization types always use a letter.
        b'N' | b'P' | b'Q' | b'R' | b'S' | b'W' => control == control_letter,
        // These organization types always use a digit.
        b'A' | b'B' | b'E' | b'H' => control == digit_char,
        _ => control == digit_char || control == control_letter,
    }
}

/// Spanish social security number (NSS): 2-digit province, 8-digit number
/// and 2 control digits (module 97).
pub fn is_valid_nss(raw: &str) -> bool {
    let s = compact(raw);
    if s.len() != 12 || !all_digits(&s) {
        return false;
    }
    let (Ok(province), Ok(number), Ok(control)) = (
        s[0..2].parse::<u64>(),
        s[2..10].parse::<u64>(),
        s[10..12].parse::<u64>(),
    ) else {
        return false;
    };
    let base = if number < 10_000_000 {
        number + province * 10_000_000
    } else {
        province * 100_000_000 + number
    };
    base % 97 == control
}

/// Registry length of the IBAN for common countries, or `None` if unknown.
pub(crate) fn iban_length(country: &str) -> Option<usize> {
    let len = match country {
        "NO" => 15,
        "BE" => 16,
        "DK" | "FI" | "NL" => 18,
        "AT" | "LU" => 20,
        "CH" => 21,
        "DE" | "GB" | "IE" => 22,
        "AD" | "ES" | "SE" => 24,
        "PT" => 25,
        "FR" | "GR" | "IT" => 27,
        "PL" => 28,
        _ => return None,
    };
    Some(len)
}

/// IBAN of any country (module 97). Common countries must match their registry
/// length; the rest only need 15 to 34 characters.
pub fn is_valid_iban(raw: &str) -> bool {
    let s = compact(raw);
    if !(15..=34).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_alphabetic()
        || !bytes[1].is_ascii_alphabetic()
        || !bytes[2].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
    {
        return false;
    }
    if iban_length(&s[..2]).is_some_and(|len| s.len() != len) {
        return false;
    }

    let rearranged = s[4..].bytes().chain(s[..4].bytes());
    let mut remainder = 0u32;
    for b in rearranged {
        let value = if b.is_ascii_digit() {
            u32::from(b - b'0')
        } else {
            u32::from(b - b'A') + 10
        };
        remainder = if value >= 10 {
            (remainder * 100 + value) % 97
        } else {
            (remainder * 10 + value) % 97
        };
    }
    remainder == 1
}

/// Payment card number: 13 to 19 digits that pass the Luhn checksum.
/// Card numbers never start with 0, which also rules out all-zero strings.
pub fn is_valid_luhn(raw: &str) -> bool {
    let s = compact(raw);
    if !(13..=19).contains(&s.len()) || !all_digits(&s) || s.starts_with('0') {
        return false;
    }
    let sum: u32 = s
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| {
            let d = u32::from(b - b'0');
            if i % 2 == 1 {
                let doubled = d * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    // All values below are invented: they pass the checksum but belong to no one.

    #[test]
    fn dni_accepts_valid_control_letter() {
        assert!(is_valid_dni("12345678Z"));
        assert!(is_valid_dni("00000000T"));
        assert!(is_valid_dni("87654321-x"));
        assert!(is_valid_dni("87654321 X"));
    }

    #[test]
    fn dni_rejects_wrong_letter_or_shape() {
        assert!(!is_valid_dni("12345678A"));
        assert!(!is_valid_dni("1234567Z"));
        assert!(!is_valid_dni("123456789Z"));
        assert!(!is_valid_dni("1234567AZ"));
        assert!(!is_valid_dni(""));
    }

    #[test]
    fn nie_accepts_valid_control_letter() {
        assert!(is_valid_nie("X1234567L"));
        assert!(is_valid_nie("Y0000000Z"));
        assert!(is_valid_nie("x-1234567-l"));
    }

    #[test]
    fn nie_rejects_wrong_letter_or_prefix() {
        assert!(!is_valid_nie("X1234567A"));
        assert!(!is_valid_nie("A1234567L"));
        assert!(!is_valid_nie("X123456L"));
    }

    #[test]
    fn cif_accepts_digit_and_letter_controls() {
        assert!(is_valid_cif("B12345674"));
        assert!(is_valid_cif("Q1234567D"));
        // Types that accept both forms.
        assert!(is_valid_cif("G12345674"));
        assert!(is_valid_cif("G1234567D"));
        assert!(is_valid_cif("b-1234567-4"));
    }

    #[test]
    fn cif_rejects_wrong_control_or_type() {
        assert!(!is_valid_cif("B12345675"));
        // B companies never use a letter control.
        assert!(!is_valid_cif("B1234567D"));
        // Q organizations never use a digit control.
        assert!(!is_valid_cif("Q12345674"));
        // I is not an organization letter.
        assert!(!is_valid_cif("I12345674"));
    }

    #[test]
    fn nss_accepts_valid_control_digits() {
        assert!(is_valid_nss("281234567840"));
        assert!(is_valid_nss("28/12345678/40"));
        // Numbers below 10,000,000 include the province in the checksum.
        assert!(is_valid_nss("08 01234567 74"));
    }

    #[test]
    fn nss_rejects_wrong_control_or_length() {
        assert!(!is_valid_nss("281234567841"));
        assert!(!is_valid_nss("2812345678"));
        assert!(!is_valid_nss("28123456784A"));
    }

    #[test]
    fn iban_accepts_valid_checksum() {
        assert!(is_valid_iban("ES8200000000000000000000"));
        assert!(is_valid_iban("ES82 0000 0000 0000 0000 0000"));
        assert!(is_valid_iban("GB82WEST12345698765432"));
        assert!(is_valid_iban("gb82 west 1234 5698 7654 32"));
    }

    #[test]
    fn iban_rejects_wrong_checksum_or_length() {
        assert!(!is_valid_iban("ES8300000000000000000000"));
        // Spanish IBANs have exactly 24 characters.
        assert!(!is_valid_iban("ES820000000000000000000"));
        assert!(!is_valid_iban("GB82WEST1234569876543!"));
        assert!(!is_valid_iban("1282WEST12345698765432"));
        // Known countries must match their registry length (GB is 22).
        assert!(!is_valid_iban("GB82WEST1234569876543"));
    }

    #[test]
    fn identity_validators_reject_non_ascii_without_panicking() {
        // 9 bytes whose last character is multi-byte.
        assert!(!is_valid_dni("1234567é"));
        assert!(!is_valid_nie("X123456é"));
        assert!(!is_valid_cif("B123456é"));
        assert!(!is_valid_nss("2812345678é"));
        assert!(!is_valid_iban("ES820000000000000000000é"));
    }

    #[test]
    fn luhn_accepts_valid_card_numbers() {
        assert!(is_valid_luhn("4111111111111111"));
        assert!(is_valid_luhn("5555 5555 5555 4444"));
        assert!(is_valid_luhn("4111-1111-1111-1111"));
    }

    #[test]
    fn luhn_rejects_wrong_checksum_or_length() {
        assert!(!is_valid_luhn("4111111111111112"));
        assert!(!is_valid_luhn("411111111111"));
        assert!(!is_valid_luhn("41111111111111111111"));
        // Card numbers never start with 0; this also rules out all zeros.
        assert!(!is_valid_luhn("0000000000000000"));
        assert!(!is_valid_luhn("0000 0000 0000 0000"));
    }
}
