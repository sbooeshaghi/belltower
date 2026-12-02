//! Open a complete file or build a bounded ZIP using the workspace directory capability.
use crate::{CONTAINER_ROOT, WORKER, Workspace, files::validate};
use camino::Utf8Path;
use cap_std::{ambient_authority, fs::Dir};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    process::Stdio,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 32_768;
fn too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "Workspace download is too large",
    )
}

pub fn write_download(
    root: &Utf8Path,
    path: &str,
    folder: bool,
    out: impl Write,
) -> io::Result<()> {
    validate(path, false)?;
    let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let mut parts = path.split('/').peekable();
    let mut out = io::BufWriter::new(out);
    while let Some(name) = parts.next() {
        let kind = dir.symlink_metadata(name)?.file_type();
        if kind.is_dir() && (parts.peek().is_some() || folder) {
            dir = dir.open_dir(name)?;
        } else if kind.is_file() && parts.peek().is_none() && !folder {
            let file = dir.open(name)?;
            if file.metadata()?.len() > MAX_BYTES
                || io::copy(&mut file.take(MAX_BYTES + 1), &mut out)? > MAX_BYTES
            {
                return Err(too_large());
            }
            return out.flush();
        } else {
            return Err(io::ErrorKind::NotFound.into());
        }
    }
    let mut archive = ZipWriter::new_stream(&mut out);
    archive_dir(&dir, "", &mut archive, &mut (MAX_BYTES, MAX_ENTRIES), 0)?;
    archive.finish()?;
    out.flush()
}

fn archive_dir<W: Write + Seek>(
    dir: &Dir,
    prefix: &str,
    zip: &mut ZipWriter<W>,
    budget: &mut (u64, usize),
    depth: usize,
) -> io::Result<()> {
    if depth > 64 {
        return Err(too_large());
    }
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        if name.starts_with(".bt-upload-") {
            continue;
        }
        validate(&name, false)?;
        let kind = entry.file_type()?;
        if !kind.is_file() && !kind.is_dir() {
            continue;
        }
        budget.1 = budget.1.checked_sub(1).ok_or_else(too_large)?;
        let path = format!("{prefix}{name}");
        if kind.is_dir() {
            let path = format!("{path}/");
            zip.add_directory(&path, options)?;
            archive_dir(&dir.open_dir(name)?, &path, zip, budget, depth + 1)?;
        } else {
            let file = dir.open(name)?;
            if !file.metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if file.metadata()?.len() > budget.0 {
                return Err(too_large());
            }
            zip.start_file(path, options)?;
            let size = io::copy(&mut file.take(budget.0 + 1), zip)?;
            budget.0 = budget.0.checked_sub(size).ok_or_else(too_large)?;
        }
    }
    Ok(())
}

impl Workspace {
    pub async fn download_file(
        &self,
        root: &Utf8Path,
        path: &str,
        folder: bool,
    ) -> io::Result<File> {
        validate(path, false)?;
        match self {
            Self::Local => {
                let (root, path) = (root.to_owned(), path.to_owned());
                tokio::task::spawn_blocking(move || {
                    let mut file = tempfile::tempfile()?;
                    write_download(&root, &path, folder, &mut file)?;
                    file.rewind()?;
                    Ok(file)
                })
                .await?
            }
            Self::Container(container) => {
                let mut file = tempfile::tempfile()?;
                let status = tokio::process::Command::new("docker")
                    .args([
                        "exec",
                        "--workdir",
                        CONTAINER_ROOT,
                        &container.id,
                        WORKER,
                        if folder {
                            "download-folder"
                        } else {
                            "download-file"
                        },
                        path,
                    ])
                    .stdin(Stdio::null())
                    .stdout(file.try_clone()?)
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .status()
                    .await?;
                match status.code() {
                    Some(0) => {
                        file.rewind()?;
                        Ok(file)
                    }
                    Some(3) => Err(io::ErrorKind::NotFound.into()),
                    Some(4) => Err(too_large()),
                    _ => Err(io::Error::other("Workspace download failed")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downloads_complete_files_and_nested_folders_with_regular_entries_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("study/empty")).unwrap();
        let bytes = vec![0xad; crate::FILE_LIMIT + 5];
        std::fs::write(dir.path().join("study/result"), &bytes).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", dir.path().join("study/link")).unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let mut file = Vec::new();
        write_download(root, "study/result", false, &mut file).unwrap();
        assert_eq!(file, bytes);
        let mut data = Vec::new();
        write_download(root, "study", true, &mut data).unwrap();
        let mut zip = zip::ZipArchive::new(io::Cursor::new(data)).unwrap();
        assert_eq!(zip.len(), 2);
        assert!(zip.by_name("empty/").unwrap().is_dir());
        let mut readback = Vec::new();
        zip.by_name("result")
            .unwrap()
            .read_to_end(&mut readback)
            .unwrap();
        assert_eq!(readback, bytes);
        assert!(write_download(root, "../outside", false, Vec::new()).is_err());
    }
}
