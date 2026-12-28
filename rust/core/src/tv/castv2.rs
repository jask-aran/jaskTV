//! Talks with a Chromecast: JSON in small envelopes, over TLS that nobody vouches for (each has a certificate of its own).
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub(crate) const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub(crate) const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub(crate) const MEDIA: &str = "urn:x-cast:com.google.cast.media";
const ME: &str = "sender-jasktv";
/// Larger than anything one says.
const MOST: usize = 1 << 20;

#[derive(Debug, PartialEq)]
pub(crate) struct Said {
    pub from: String,
    pub about: String,
    pub what: Value,
}

fn number(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// An envelope and its length: version 0, who, whom, what about, and that it holds text.
pub(crate) fn seal(from: &str, to: &str, about: &str, text: &str) -> Vec<u8> {
    let mut b = vec![0x08, 0];
    for (tag, s) in [(0x12, from), (0x1A, to), (0x22, about)] {
        b.push(tag);
        number(&mut b, s.len() as u64);
        b.extend_from_slice(s.as_bytes());
    }
    b.extend_from_slice(&[0x28, 0, 0x32]);
    number(&mut b, text.len() as u64);
    b.extend_from_slice(text.as_bytes());
    [&(b.len() as u32).to_be_bytes()[..], &b].concat()
}

pub(crate) fn unseal(mut b: &[u8]) -> Option<Said> {
    fn take(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = *b.first()?;
            *b = &b[1..];
            v |= ((x & 0x7F) as u64) << (7 * i);
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let (mut from, mut about, mut text) = (String::new(), String::new(), String::new());
    while !b.is_empty() {
        let tag = take(&mut b)?;
        if tag & 7 == 0 {
            take(&mut b)?;
            continue;
        }
        if tag & 7 != 2 {
            return None;
        }
        let n = usize::try_from(take(&mut b)?).ok()?;
        let v = b.get(..n)?;
        b = &b[n..];
        let to = match tag >> 3 { 2 => &mut from, 4 => &mut about, 6 => &mut text, _ => continue };
        *to = String::from_utf8_lossy(v).into_owned();
    }
    Some(Said { from, about, what: serde_json::from_str(&text).unwrap_or(Value::Null) })
}

/// Any certificate will do: what matters is said in the open on the home network anyway, and there is nothing to check it by.
/// Nor is the signature looked at, which would prove nothing about a certificate that anybody could have made: some
/// receivers have ones of the first version, which can’t be read here.
#[derive(Debug)]
struct Anybody(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for Anybody {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub(crate) struct Line {
    tls: StreamOwned<ClientConnection, TcpStream>,
    came: Vec<u8>,
    pub here: IpAddr,
    heard: Instant,
    pinged: Instant,
}

/// One that says nothing for so long is gone.
const SILENT: Duration = Duration::from_secs(20);

impl Line {
    pub fn open(at: SocketAddr) -> std::io::Result<Line> {
        let bad = |e: rustls::Error| std::io::Error::new(ErrorKind::InvalidData, e);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(bad)?
            .dangerous().with_custom_certificate_verifier(Arc::new(Anybody(provider))).with_no_client_auth();
        let tcp = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(Duration::from_secs(5)))?;
        tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
        let here = tcp.local_addr()?.ip();
        let mut tls = StreamOwned::new(ClientConnection::new(Arc::new(config), ServerName::from(at.ip())).map_err(bad)?, tcp);
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock)?;
        }
        tls.sock.set_read_timeout(Some(Duration::from_millis(100)))?;
        Ok(Line { tls, came: vec![], here, heard: Instant::now(), pinged: Instant::now() })
    }

    pub fn say(&mut self, to: &str, about: &str, what: &Value) -> std::io::Result<()> {
        self.tls.write_all(&seal(ME, to, about, &what.to_string()))?;
        self.tls.flush()
    }

    /// The next thing it says within `most`. Questions whether anybody is still here are answered along the way.
    pub fn hear(&mut self, most: Duration) -> std::io::Result<Option<Said>> {
        let until = Instant::now() + most;
        loop {
            while let Some(n) = self.came.get(..4).map(|n| u32::from_be_bytes(n.try_into().unwrap()) as usize) {
                if n > MOST {
                    return Err(ErrorKind::InvalidData.into());
                }
                let Some(said) = self.came.get(4..4 + n).map(unseal) else { break };
                self.came.drain(..4 + n);
                let Some(said) = said else { continue };
                if said.about == HEARTBEAT {
                    if said.what["type"] == "PING" {
                        let to = said.from.clone();
                        self.say(&to, HEARTBEAT, &serde_json::json!({ "type": "PONG" }))?;
                    }
                    continue;
                }
                return Ok(Some(said));
            }
            if self.heard.elapsed() > SILENT {
                return Err(ErrorKind::TimedOut.into());
            }
            if self.pinged.elapsed() > Duration::from_secs(5) {
                self.pinged = Instant::now();
                self.say("receiver-0", HEARTBEAT, &serde_json::json!({ "type": "PING" }))?;
            }
            let mut b = [0; 16 << 10];
            match self.tls.read(&mut b) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.heard = Instant::now();
                    self.came.extend_from_slice(&b[..n]);
                    continue;
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= until {
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_comes_back() {
        let long = "x".repeat(300);
        let b = seal("me", "you", MEDIA, &serde_json::json!({ "type": long }).to_string());
        assert_eq!(u32::from_be_bytes(b[..4].try_into().unwrap()) as usize, b.len() - 4);
        assert_eq!(unseal(&b[4..]).unwrap(), Said { from: "me".into(), about: MEDIA.into(), what: serde_json::json!({ "type": long }) });
        assert!(unseal(&b[4..40]).is_none(), "cut off");
    }

    /// Asks one how it is, and nothing more: JASKTV_TRY_RECEIVER=<ip>:8009.
    #[test]
    #[ignore = "needs a Chromecast"]
    fn a_real_one_answers() {
        let at = std::env::var("JASKTV_TRY_RECEIVER").unwrap().parse().unwrap();
        let mut line = Line::open(at).unwrap();
        line.say("receiver-0", CONNECTION, &serde_json::json!({ "type": "CONNECT" })).unwrap();
        line.say("receiver-0", RECEIVER, &serde_json::json!({ "type": "GET_STATUS", "requestId": 1 })).unwrap();
        let said = (0..10).find_map(|_| line.hear(Duration::from_millis(500)).unwrap().filter(|s| s.what["type"] == "RECEIVER_STATUS")).expect("an answer");
        println!("{}", said.what["status"]["applications"][0]["displayName"]);
    }
}
