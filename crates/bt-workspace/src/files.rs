//! Bounded browser transfers operate on the same files as project tools.
use super::{Container, Workspace};
use camino::Utf8Path;
use cap_std::{ambient_authority, fs::Dir};
use std::{
    fs::File,
    io::{self, Read, Write},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncWriteExt;

pub const FILE_LIMIT: usize = 8 * 1024 * 1024;

pub struct FilePreview {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub etag: String,
}

fn file_etag(metadata: &std::fs::Metadata) -> io::Result<String> {
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!(
            "W/\"{}-{}-{modified}-{}-{}\"",
            metadata.ino(),
            metadata.len(),
            metadata.ctime(),
            metadata.ctime_nsec()
        ))
    }
    #[cfg(not(unix))]
    Ok(format!("W/\"{}-{modified}\"", metadata.len()))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected a relative workspace file name",
    )
}

pub(super) fn validate(path: &str, upload: bool) -> io::Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| p.is_empty() || matches!(p, "." | ".."))
        || path.split('/').any(|p| p.len() > 255)
    {
        return Err(invalid());
    }
    if upload && path.split('/').any(|part| part.starts_with('.')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Hidden directories and files are reserved. Choose a visible workspace path such as paper.pdf.",
        ));
    }
    Ok(())
}

impl Workspace {
    /// Entries ending in a slash are directories. The final extra item signals another page.
    pub async fn directory(
        &self,
        root: &Utf8Path,
        path: &str,
        after: &str,
    ) -> io::Result<(Vec<String>, bool)> {
        self.directory_page(root, path, after, false).await
    }

    pub async fn project_folders(
        &self,
        path: &str,
        after: &str,
    ) -> io::Result<(Vec<String>, bool)> {
        let base = match self {
            Self::ModelOnly => return Err(Self::unavailable()),
            Self::Local => {
                std::env::var("BELLTOWER_PROJECT_BASE").map_err(|_| io::ErrorKind::NotFound)?
            }
            Self::Container(_) => super::CONTAINER_ROOT.to_owned(),
        };
        self.directory_page(Utf8Path::new(&base), path, after, true)
            .await
    }

    async fn directory_page(
        &self,
        root: &Utf8Path,
        path: &str,
        after: &str,
        folders_only: bool,
    ) -> io::Result<(Vec<String>, bool)> {
        const PAGE: usize = 100;
        if !path.is_empty() {
            validate(path, false)?;
        }
        let mut names: Vec<String> = match self {
            Self::ModelOnly => return Err(Self::unavailable()),
            Self::Local => {
                let (root, path, after) = (root.to_owned(), path.to_owned(), after.to_owned());
                tokio::task::spawn_blocking(move || -> io::Result<Vec<String>> {
                    let root = Dir::open_ambient_dir(root, ambient_authority())?;
                    let dir = if path.is_empty() {
                        root
                    } else {
                        root.open_dir(path)?
                    };
                    let mut names = std::collections::BTreeSet::new();
                    for entry in dir.entries()? {
                        let entry = entry?;
                        let Ok(mut name) = entry.file_name().into_string() else {
                            continue;
                        };
                        if name.starts_with(".bt-upload-") || name.chars().any(char::is_control) {
                            continue;
                        }
                        let ty = entry.file_type()?;
                        if ty.is_dir() {
                            name.push('/');
                        } else if folders_only || !ty.is_file() {
                            continue;
                        }
                        if name > after {
                            names.insert(name);
                            if names.len() > PAGE + 1 {
                                names.pop_last();
                            }
                        }
                    }
                    Ok(names.into_iter().collect())
                })
                .await??
            }
            Self::Container(c) => serde_json::from_slice(
                &c.file_transfer(
                    root,
                    if folders_only { "folders" } else { "list" },
                    path,
                    None,
                    PAGE + 1,
                    after,
                )
                .await?,
            )?,
        };
        let more = names.len() > PAGE;
        names.truncate(PAGE);
        Ok((names, more))
    }

    pub async fn preview_file(
        &self,
        root: &Utf8Path,
        path: &str,
        known_etag: &str,
    ) -> io::Result<FilePreview> {
        validate(path, false)?;
        match self {
            Self::ModelOnly => Err(Self::unavailable()),
            Self::Local => {
                let (root, path, known_etag) =
                    (root.to_owned(), path.to_owned(), known_etag.to_owned());
                tokio::task::spawn_blocking(move || {
                    let dir = Dir::open_ambient_dir(root, ambient_authority())?;
                    if !dir.metadata(&path)?.is_file() {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "Expected a regular file",
                        ));
                    }
                    let file: File = dir.open(path)?.into_std();
                    let meta = file.metadata()?;
                    let size = meta.len();
                    let etag = file_etag(&meta)?;
                    let mut bytes = Vec::new();
                    if etag != known_etag {
                        file.take(FILE_LIMIT as u64).read_to_end(&mut bytes)?;
                    }
                    Ok(FilePreview { size, bytes, etag })
                })
                .await?
            }
            Self::Container(c) => {
                let data = c
                    .file_transfer(root, "read", path, None, FILE_LIMIT, known_etag)
                    .await?;
                let (header, bytes) = data
                    .split_at_checked(8)
                    .ok_or_else(|| io::Error::other("Incomplete file response"))?;
                let separator = bytes
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or_else(|| io::Error::other("Missing file revision"))?;
                let etag = std::str::from_utf8(&bytes[..separator])
                    .map_err(io::Error::other)?
                    .to_owned();
                Ok(FilePreview {
                    etag,
                    size: u64::from_be_bytes(header.try_into().unwrap()),
                    bytes: bytes[separator + 1..].to_vec(),
                })
            }
        }
    }

    /// Reject invalid or unbounded input before recording an upload intent.
    pub fn validate_upload(name: &str, size: usize) -> io::Result<()> {
        validate(name, true)?;
        if size > FILE_LIMIT {
            return Err(invalid());
        }
        Ok(())
    }

    pub async fn create_file(&self, root: &Utf8Path, name: &str, bytes: Vec<u8>) -> io::Result<()> {
        Self::validate_upload(name, bytes.len())?;
        match self {
            Self::ModelOnly => Err(Self::unavailable()),
            Self::Local => {
                let (root, name) = (root.to_owned(), name.to_owned());
                tokio::task::spawn_blocking(move || {
                    let mut staging = tempfile::Builder::new()
                        .prefix(".bt-upload-")
                        .tempfile_in(&root)?;
                    staging.write_all(&bytes)?;
                    let dir = Dir::open_ambient_dir(&root, ambient_authority())?;
                    let (parent, base) = name.rsplit_once('/').unwrap_or((".", &name));
                    let target = dir.open_dir(parent)?;
                    dir.hard_link(staging.path().file_name().unwrap(), &target, base)?;
                    Ok(())
                })
                .await?
            }
            Self::Container(c) => {
                let expected = bytes.len();
                c.file_transfer(root, "create", name, Some(bytes), expected, "")
                    .await?;
                Ok(())
            }
        }
    }
}

impl Container {
    pub(super) async fn file_transfer(
        &self,
        root: &Utf8Path,
        operation: &str,
        path: &str,
        bytes: Option<Vec<u8>>,
        limit: usize,
        after: &str,
    ) -> io::Result<Vec<u8>> {
        let mut child = self
            .command(
                root,
                super::PYTHON,
                if operation == "mkdir" {
                    Some(super::WriteAccess::File(4096))
                } else {
                    bytes.as_ref().map(|b| super::WriteAccess::File(b.len()))
                },
            )?
            .args([
                "-I",
                "-c",
                include_str!("workspace_files.py"),
                operation,
                path,
                &limit.to_string(),
                after,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let exchange = async move {
            let sent = if let Some(bytes) = bytes {
                stdin.write_all(&bytes).await
            } else {
                Ok(())
            };
            drop(stdin);
            let out = child.wait_with_output().await?;
            match out.status.code() {
                Some(0) => sent.map(|_| out.stdout),
                Some(75) => Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    super::storage::FULL,
                )),
                Some(2) => Err(io::ErrorKind::AlreadyExists.into()),
                Some(3) => Err(io::ErrorKind::NotFound.into()),
                _ => Err(io::Error::other("Workspace file transfer failed")),
            }
        };
        tokio::time::timeout(Duration::from_secs(30), exchange).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uploaded_bytes_are_shared_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let bytes = b"a,b\r\n1,2\r\n".to_vec();
        let create = || Workspace::Local.create_file(root, "assay.csv", bytes.clone());
        let (a, b) = tokio::join!(create(), create());
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(
            a.err().or(b.err()).unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            Workspace::Local
                .preview_file(root, "assay.csv", "")
                .await
                .unwrap()
                .bytes,
            bytes
        );
        assert!(
            Workspace::Local
                .create_file(root, "../other.csv", vec![])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn file_revalidation_skips_bytes_and_detects_same_size_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let path = root.join("figure.svg");
        std::fs::write(&path, b"blue").unwrap();
        let first = Workspace::Local
            .preview_file(root, "figure.svg", "")
            .await
            .unwrap();
        let same = Workspace::Local
            .preview_file(root, "figure.svg", &first.etag)
            .await
            .unwrap();
        assert_eq!(same.etag, first.etag);
        assert!(same.bytes.is_empty());
        let staged = root.join("new.svg");
        std::fs::write(&staged, b"gold").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(staged, path).unwrap();
        let changed = Workspace::Local
            .preview_file(root, "figure.svg", &first.etag)
            .await
            .unwrap();
        assert_ne!(changed.etag, first.etag);
        assert_eq!(changed.bytes, b"gold");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_stay_inside_root_and_preview_size_is_bounded() {
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other"), b"external").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
        let path = Utf8Path::from_path(root.path()).unwrap();
        assert!(
            Workspace::Local
                .preview_file(path, "link/other", "")
                .await
                .is_err()
        );
        std::fs::write(root.path().join("large"), vec![9; FILE_LIMIT + 4]).unwrap();
        let preview = Workspace::Local
            .preview_file(path, "large", "")
            .await
            .unwrap();
        assert_eq!(preview.size, FILE_LIMIT as u64 + 4);
        assert_eq!(preview.bytes.len(), FILE_LIMIT);
    }
}
