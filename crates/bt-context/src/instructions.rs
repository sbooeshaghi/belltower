use bt_core::{InstructionDocument, Result};
use camino::{Utf8Path, Utf8PathBuf};
use std::fs;

pub fn load_markdown_dir(path: &Utf8Path) -> Result<Vec<InstructionDocument>> {
    if !path.exists() {
        return Ok(Vec::new());
    }

    let mut entries = fs::read_dir(path)?
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let path = Utf8PathBuf::from_path_buf(entry.path()).ok()?;
            if path.extension() == Some("md") {
                Some(path)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    entries.sort();

    entries
        .into_iter()
        .map(|path| {
            let body = fs::read_to_string(&path)?;
            let title = path
                .file_stem()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| "instruction".to_owned());
            Ok(InstructionDocument {
                source: path.to_string(),
                title,
                body,
            })
        })
        .collect()
}
