//! The relay's wire as the host writes it: a 28-byte header in the clear, then the payload sealed with AES-256-GCM. The
//! nonce is 12 bytes (kind, rendition, epoch, the low six bytes of seq); the header is the additional data, so a relay
//! that moved a part to another place would break its seal.
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};

pub(crate) const INIT: u8 = 1;
pub(crate) const PART: u8 = 2;
pub(crate) const STATE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub kind: u8,
    pub rendition: u8,
    pub key: bool,
    pub epoch: u32,
    pub seq: u64,
    pub media_ms: u64,
    pub len_ms: u32,
}

impl Head {
    pub fn bytes(&self) -> [u8; 28] {
        let mut b = [0u8; 28];
        b[0] = self.kind;
        b[1] = self.rendition;
        b[2] = u8::from(self.key);
        b[3] = 1;
        b[4..8].copy_from_slice(&self.epoch.to_be_bytes());
        b[8..16].copy_from_slice(&self.seq.to_be_bytes());
        b[16..24].copy_from_slice(&self.media_ms.to_be_bytes());
        b[24..28].copy_from_slice(&self.len_ms.to_be_bytes());
        b
    }

    pub fn nonce(&self) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[0] = self.kind;
        n[1] = self.rendition;
        n[2..6].copy_from_slice(&self.epoch.to_be_bytes());
        n[6..12].copy_from_slice(&self.seq.to_be_bytes()[2..8]);
        n
    }

    pub fn parse(b: &[u8]) -> Option<Head> {
        if b.len() < 28 || b[3] != 1 {
            return None;
        }
        let u64_at = |i: usize| u64::from_be_bytes(b[i..i + 8].try_into().unwrap_or([0; 8]));
        Some(Head {
            kind: b[0],
            rendition: b[1],
            key: b[2] & 1 == 1,
            epoch: u32::from_be_bytes(b[4..8].try_into().ok()?),
            seq: u64_at(8),
            media_ms: u64_at(16),
            len_ms: u32::from_be_bytes(b[24..28].try_into().ok()?),
        })
    }
}

/// The header and then the sealed payload (which is 16 bytes longer than the plain one).
pub(crate) fn seal(key: &[u8; 32], h: &Head, plain: &[u8]) -> Vec<u8> {
    let head = h.bytes();
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let sealed = cipher.encrypt(Nonce::from_slice(&h.nonce()), Payload { msg: plain, aad: &head }).unwrap_or_default();
    let mut out = Vec::with_capacity(28 + sealed.len());
    out.extend_from_slice(&head);
    out.extend_from_slice(&sealed);
    out
}

/// What the viewer's page does: None when the seal doesn't hold.
#[cfg(test)]
pub(crate) fn open(key: &[u8; 32], msg: &[u8]) -> Option<(Head, Vec<u8>)> {
    let h = Head::parse(msg)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let plain = cipher.decrypt(Nonce::from_slice(&h.nonce()), Payload { msg: &msg[28..], aad: &msg[..28] }).ok()?;
    Some((h, plain))
}

pub(crate) fn from_hex(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seal_round_trips_with_the_designs_nonce_and_header() {
        let key = [7u8; 32];
        let h = Head { kind: PART, rendition: 2, key: true, epoch: 0x0102_0304, seq: 0x1122_3344_5566_7788, media_ms: 12_000, len_ms: 4000 };
        assert_eq!(h.nonce(), [2, 2, 1, 2, 3, 4, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
        let msg = seal(&key, &h, b"picture and sound");
        assert_eq!(msg.len(), 28 + 17 + 16);
        assert_eq!(&msg[..28], &h.bytes());
        assert_eq!(open(&key, &msg), Some((h, b"picture and sound".to_vec())));
        assert!(open(&[8u8; 32], &msg).is_none());
        // The header is authenticated: a part moved to another time doesn't open.
        let mut moved = msg.clone();
        moved[23] ^= 1;
        assert!(open(&key, &moved).is_none());
        let mut flipped = msg;
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert!(open(&key, &flipped).is_none());
    }

    #[test]
    fn hex_keys() {
        assert_eq!(from_hex(&"ab".repeat(32)), Some([0xab; 32]));
        assert!(from_hex("abc").is_none());
    }
}
