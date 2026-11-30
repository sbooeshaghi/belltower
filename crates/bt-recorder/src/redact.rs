//! Sharing transformations never mutate original capture events or blobs.
use crate::{Recorder, Result, Verification, capture::Redaction, digest};
use bt_core::SessionId;
use regex::bytes::Regex;
use std::{fs, path::Path};

fn scrub(bytes: &[u8]) -> Result<(Vec<u8>, usize)> {
    // Match ASCII secrets directly on bytes. Invalid UTF-8 and line endings
    // survive; replacements contain no JSON delimiters or active HTML.
    let rules: [(&str, &[u8]); 4] = [
        (
            r"(?-u)(?:hf_|sk-(?:proj-)?|gh[pousr]_|xox[baprs]-)[A-Za-z0-9_-]{12,}",
            b"[redacted]",
        ),
        (r"(?-u)AKIA[0-9A-Z]{16}", b"[redacted]"),
        (
            r"(?i-u)(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}",
            b"${1}[redacted]",
        ),
        (
            r#"(?i-u)((?:api[_-]?key|access[_-]?token|auth[_-]?token|password|passwd|secret|HF_TOKEN|aws_secret_access_key)[\\"'\s]*[:=][\\"'\s]*)([^\s"'&,}\[\]\\]{4,})"#,
            b"${1}[redacted]",
        ),
    ];
    let mut result = bytes.to_vec();
    let mut count = 0;
    for (pattern, replacement) in rules {
        let regex = Regex::new(pattern)?;
        count += regex.find_iter(&result).count();
        result = regex.replace_all(&result, replacement).into_owned();
    }
    Ok((result, count))
}
impl Recorder {
    pub fn share_redacted(&self, id: SessionId, out: &Path) -> Result<Verification> {
        let original = self.load(id)?;
        let (bytes, replacements) = scrub(&original.bytes)?;
        let temporary = tempfile::tempdir()?;
        let path = temporary.path().join("redacted-session.jsonl");
        fs::write(&path, bytes)?;
        let mut derivative = Recorder::open(&temporary.path().join("derivative.sqlite"))?;
        let receipt = derivative.attach_with_redaction(
            &path,
            original.source.format,
            Some(Redaction {
                source_session: id,
                source_hash: digest(&original.bytes),
                policy: "common-secrets-v1".into(),
                replacements,
            }),
        )?;
        derivative.share(receipt.session_id, out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrubbing_preserves_structure_and_invalid_bytes() {
        let bytes = b"{\"api_key\":\"secret-value-123\",\"message\":\"Bearer abcdefghijklmnop\"}\r\n\xffhf_abcdefghijklmnop\n";
        let (out, count) = scrub(bytes).unwrap();
        assert_eq!(count, 3);
        assert!(out.contains(&0xff));
        assert_eq!(out.iter().filter(|b| **b == b'\n').count(), 2);
        assert!(
            serde_json::from_slice::<serde_json::Value>(out.split(|b| *b == b'\n').next().unwrap())
                .is_ok()
        );
        assert!(!String::from_utf8_lossy(&out).contains("secret-value"));
        let (again, count) = scrub(&out).unwrap();
        assert_eq!(count, 0);
        assert_eq!(again, out);
    }
}
