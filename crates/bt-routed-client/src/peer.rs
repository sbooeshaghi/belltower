use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::uri::PathAndQuery;
use rustls::pki_types::CertificateDer;
use sha2::{Digest, Sha256};
use std::io;

pub const MAX_BODY: usize = 32 << 20;

pub fn pinned_certificate(pin: &str, encoded: &str) -> io::Result<CertificateDer<'static>> {
    let bad = || io::Error::other("The workspace certificate does not match the invitation.");
    if encoded.len() > 12_000 || pin.len() != 64 {
        return Err(bad());
    }
    let der = STANDARD.decode(encoded).map_err(|_| bad())?;
    if format!("{:x}", Sha256::digest(&der)) != pin {
        return Err(bad());
    }
    Ok(CertificateDer::from(der))
}

pub fn destination(method: &str, path: &str, size: usize) -> io::Result<PathAndQuery> {
    if !matches!(method, "GET" | "POST") {
        return Err(io::Error::other("Invalid workspace method."));
    }
    if size > MAX_BODY {
        return Err(io::Error::other("Workspace request exceeds 32 MiB."));
    }
    if !path.starts_with('/') || path.starts_with("//") || path.contains(['\\', '#']) {
        return Err(io::Error::other("Invalid workspace path."));
    }
    path.parse().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_the_exact_der_bytes_from_the_invitation() {
        let der = b"workspace certificate bytes";
        let pin = format!("{:x}", Sha256::digest(der));
        assert_eq!(
            pinned_certificate(&pin, &STANDARD.encode(der))
                .unwrap()
                .as_ref(),
            der
        );
        assert!(pinned_certificate(&pin, &STANDARD.encode(b"different host")).is_err());
        assert!(pinned_certificate(&pin, "invalid base64!").is_err());
        assert!(pinned_certificate(&pin, &"A".repeat(12_001)).is_err());
    }

    #[test]
    fn allows_only_workspace_requests() {
        assert!(destination("POST", "/routed/session", MAX_BODY).is_ok());
        assert!(destination("GET", "/api/files?path=%2Fresults", 0).is_ok());
        for path in [
            "//other.host/path",
            "/\\other.host",
            "https://other.host/",
            "*",
            "/#invite",
            "/a\r\nb",
        ] {
            assert!(destination("GET", path, 0).is_err(), "{path}");
        }
        assert!(destination("POST", "/", MAX_BODY + 1).is_err());
        assert!(destination("CONNECT", "/", 0).is_err());
    }
}
