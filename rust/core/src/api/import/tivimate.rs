//! TiviMate backups are refused, not read: their 5.3.3 container and 6.0 format v2 are encrypted, and 5.2 is an encrypted
//! ZIP. Reading any needs AES-CTR and ZIP support this build doesn't depend on, so preview only recognises the kind and
//! says what to export instead. The markers follow the third-party TiviMate backup editor (`backup_formats.py`); TiviMate
//! publishes no format, so this is a hint, never proof of validity.

use super::Preview;

const REFUSED: &str = "TiviMate encrypted backups can't be read; export an M3U or Xtream login instead";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TiviMateKind {
    V1_5_3_3,
    Zip52,
    V2_6_0,
    Unknown,
}

/// Which container the bytes look like. Markers are hints only; a short or damaged file is `Unknown`.
pub(super) fn identify_tivimate(bytes: &[u8]) -> TiviMateKind {
    if bytes.len() < 70 {
        return TiviMateKind::Unknown;
    }
    if bytes[0] == 1 && u32::from_be_bytes([bytes[17], bytes[18], bytes[19], bytes[20]]) == 100_000 {
        return TiviMateKind::V1_5_3_3;
    }
    if bytes[0] == 2 {
        return TiviMateKind::V2_6_0;
    }
    if bytes.starts_with(b"PK\x03\x04") && zipped_encrypted_database(bytes) {
        return TiviMateKind::Zip52;
    }
    TiviMateKind::Unknown
}

/// Whether the ZIP's `TvPlayer.db` entry is encrypted (flag bit 0) with WinZip AES (method 99), as 5.2's is.
fn zipped_encrypted_database(bytes: &[u8]) -> bool {
    let Some(end) = eocd(bytes) else { return false };
    let entries = u16::from_le_bytes([bytes[end + 10], bytes[end + 11]]) as usize;
    let cd_size = u32::from_le_bytes([bytes[end + 12], bytes[end + 13], bytes[end + 14], bytes[end + 15]]) as usize;
    let cd_at = u32::from_le_bytes([bytes[end + 16], bytes[end + 17], bytes[end + 18], bytes[end + 19]]) as usize;
    if cd_at.checked_add(cd_size).is_none_or(|e| e > bytes.len()) {
        return false;
    }
    let mut at = cd_at;
    for _ in 0..entries {
        if at > bytes.len() || bytes.len() - at < 46 || &bytes[at..at + 4] != b"PK\x01\x02" {
            return false;
        }
        let flag = u16::from_le_bytes([bytes[at + 8], bytes[at + 9]]);
        let method = u16::from_le_bytes([bytes[at + 10], bytes[at + 11]]);
        let name_len = u16::from_le_bytes([bytes[at + 28], bytes[at + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[at + 30], bytes[at + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[at + 32], bytes[at + 33]]) as usize;
        let next = match at.checked_add(46 + name_len + extra_len + comment_len) {
            Some(n) if n <= bytes.len() => n,
            _ => return false,
        };
        if &bytes[at + 46..at + 46 + name_len] == b"TvPlayer.db" && flag & 1 != 0 && method == 99 {
            return true;
        }
        at = next;
    }
    false
}

fn eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let first = bytes.len().saturating_sub(22 + u16::MAX as usize);
    (first..=bytes.len() - 22).rev().find(|&at| {
        &bytes[at..at + 4] == b"PK\x05\x06"
            && at + 22 + u16::from_le_bytes([bytes[at + 20], bytes[at + 21]]) as usize == bytes.len()
    })
}

/// Always refuses every kind with the same words, without touching disk, the network or a Core.
pub(in crate::api) fn tivimate_preview(bytes: &[u8]) -> Result<Preview, String> {
    let _ = identify_tivimate(bytes);
    Err(REFUSED.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v1() -> Vec<u8> {
        let mut b = vec![0u8; 80];
        b[0] = 1;
        b[17..21].copy_from_slice(&100_000u32.to_be_bytes());
        b
    }

    fn v2() -> Vec<u8> {
        let mut b = vec![0u8; 80];
        b[0] = 2;
        b
    }

    /// A small ZIP with one entry: enough of a container for the central directory the identifier reads.
    fn zip_with(entry: &str, flag: u16, method: u16) -> Vec<u8> {
        let name = entry.as_bytes();
        let mut out = vec![0u8; 30];
        out[..4].copy_from_slice(b"PK\x03\x04");
        let cd_at = out.len() as u32;
        out.extend_from_slice(b"PK\x01\x02");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flag.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0u8; 8]);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);
        let cd_size = out.len() as u32 - cd_at;
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_at.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn tivimate_backup_formats_are_told_apart() {
        assert_eq!(identify_tivimate(&v1()), TiviMateKind::V1_5_3_3);
        assert_eq!(identify_tivimate(&v2()), TiviMateKind::V2_6_0);
        assert_eq!(identify_tivimate(&zip_with("TvPlayer.db", 1, 99)), TiviMateKind::Zip52);
        let mut wrong = v1();
        wrong[17..21].copy_from_slice(&99_999u32.to_be_bytes());
        assert_eq!(identify_tivimate(&wrong), TiviMateKind::Unknown);
        assert_eq!(identify_tivimate(&v1()[..69]), TiviMateKind::Unknown);
        assert_eq!(identify_tivimate(&zip_with("TvPlayer.db", 0, 99)), TiviMateKind::Unknown, "not encrypted");
        assert_eq!(identify_tivimate(&zip_with("TvPlayer.db", 1, 8)), TiviMateKind::Unknown, "not WinZip AES");
        assert_eq!(identify_tivimate(&zip_with("Other.db", 1, 99)), TiviMateKind::Unknown);
        assert_eq!(identify_tivimate(b""), TiviMateKind::Unknown);
        assert_eq!(identify_tivimate(b"not a backup at all, just enough bytes to be longer than seventy bytes here"), TiviMateKind::Unknown);
    }

    #[test]
    fn every_tivimate_backup_is_refused_with_the_same_words() {
        let fixtures = [v1(), zip_with("TvPlayer.db", 1, 99), v2(), b"unknown bytes".to_vec()];
        let kinds = [TiviMateKind::V1_5_3_3, TiviMateKind::Zip52, TiviMateKind::V2_6_0, TiviMateKind::Unknown];
        for (bytes, kind) in fixtures.iter().zip(kinds) {
            assert_eq!(identify_tivimate(bytes), kind);
            match tivimate_preview(bytes) {
                Ok(_) => panic!("{kind:?} was not refused"),
                Err(e) => assert_eq!(e, "TiviMate encrypted backups can't be read; export an M3U or Xtream login instead"),
            }
        }
    }
}
