use crate::{
    mutation::with_file_mutation_queue,
    text::{MAX_TOOL_RESULT_BYTES, MAX_TOOL_RESULT_LINES, is_binary, truncate_text},
};
use bt_core::{
    ApprovalRequirement, BelltowerError, PortableHash, Result, ToolContext, ToolDisplayGroup,
    ToolExecutionMode, ToolExecutor, ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope,
    ToolRiskClass, ToolSpec,
};
use camino::{Utf8Path, Utf8PathBuf};
use ignore::WalkBuilder;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::future::Future;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Component;
use std::pin::Pin;

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<ToolResultEnvelope>> + Send + 'a>>;

pub struct ReadTool;
pub struct WriteTool;
pub struct EditTool;
pub struct ListTool;
pub struct SearchTool;

impl ToolExecutor for ReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read".to_owned(),
            description: "Read text with optional line ranges, or attach a PNG, JPEG, GIF, or WebP to the model. To inspect a PDF figure, render its page to PNG first.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer"},
                    "end_line": {"type": "integer"}
                }
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["file".to_owned(), "read".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move { run_blocking_io(move || read_file(arguments, context)).await })
    }
}

fn open_regular_file(project_root: &Utf8Path, path: &Utf8Path) -> io::Result<fs::File> {
    // Resolve internal symlinks, then open relative to the workspace even if a
    // directory is replaced between canonicalization and open.
    let root = project_root.canonicalize_utf8()?;
    let target = path.canonicalize_utf8()?;
    let relative = target
        .strip_prefix(&root)
        .map_err(|_| io::Error::other("Path escapes the project root"))?;
    let dir = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    if relative.as_str().is_empty() || !dir.metadata(relative)?.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    let file = dir.open(relative)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    Ok(file)
}

fn read_file(arguments: Value, context: ToolContext) -> Result<ToolResultEnvelope> {
    let path = required_string(&arguments, "path")?;
    let call_id = context.call_id;
    let start_line = arguments.get("start_line").and_then(Value::as_u64);
    let end_line = arguments.get("end_line").and_then(Value::as_u64);
    let resolved = resolve_within_root(&context.project_root, &path)?;
    let file = match open_regular_file(&context.project_root, &resolved) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(tool_result(
                call_id,
                "read",
                true,
                json!({
                    "path": resolved, "exists": false, "error": error.to_string(),
                }),
            ));
        }
        file => file?,
    };
    let mut source = BufReader::new(file);
    let header = source.fill_buf()?;
    let image_type = bt_core::ImageInput::media_type_for(header);
    let pdf = header.starts_with(b"%PDF-");
    let binary = image_type.is_some() || pdf || is_binary(header);
    let limit = if image_type.is_some() {
        bt_core::MAX_IMAGE_BYTES
    } else if binary {
        0
    } else {
        // One extra byte distinguishes an exact fit from a truncated read.
        MAX_TOOL_RESULT_BYTES + 1
    };
    let mut bytes = Vec::new();
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut line = 1u64;
    let first = start_line.unwrap_or(1);
    let last = end_line.unwrap_or(u64::MAX);
    loop {
        if context
            .cancellation
            .as_ref()
            .is_some_and(bt_core::CancellationSignal::is_cancelled)
        {
            return Ok(crate::cancelled_tool_result("read", call_id));
        }
        let chunk = source.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let count = chunk.len();
        hasher.update(chunk);
        size += count as u64;
        if binary || (start_line.is_none() && end_line.is_none()) {
            bytes.extend_from_slice(&chunk[..count.min(limit - bytes.len())]);
        } else if line <= last && bytes.len() < limit {
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                if line >= first {
                    bytes.extend_from_slice(&part[..part.len().min(limit - bytes.len())]);
                }
                if part.ends_with(b"\n") {
                    line += 1;
                }
                if line > last || bytes.len() == limit {
                    break;
                }
            }
        }
        source.consume(count);
    }
    let hash = PortableHash::from_sha256_hex(format!("{:x}", hasher.finalize()));
    let mut output = if binary {
        json!({"path": resolved, "binary": true, "size_bytes": size})
    } else {
        let text = String::from_utf8_lossy(&bytes);
        let excerpt = &text[..text.floor_char_boundary(MAX_TOOL_RESULT_BYTES)];
        let content = truncate_text(excerpt, MAX_TOOL_RESULT_LINES, MAX_TOOL_RESULT_BYTES);
        let mut output = json!({"path": resolved, "binary": false, "content": content});
        if content.as_str() != text.as_ref() {
            output["truncated"] = json!(true);
        }
        output
    };
    output["content_hash"] = json!(hash);
    let mut result = tool_result(call_id, "read", false, output);
    if image_type.is_some() {
        if start_line.is_some() || end_line.is_some() {
            result.is_error = true;
            result.output["error"] =
                json!("Images have no line ranges. Read the file without start_line or end_line.");
        } else if size > bt_core::MAX_IMAGE_BYTES as u64 {
            result.is_error = true;
            result.output["error"] = json!(
                "Image exceeds 1 MiB. Crop it or render a smaller copy, then read that file."
            );
        } else {
            match bt_core::ImageInput::from_bytes(&bytes) {
                Ok(image) => result.images.push(image),
                Err(error) => {
                    result.is_error = true;
                    result.output["error"] = json!(error.to_string());
                }
            }
        }
    } else if pdf {
        result.output["hint"] = json!(
            "For text, use pdftotext. For a figure, render the selected page with pdftoppm -png and read the PNG."
        );
    }
    Ok(result)
}

impl ToolExecutor for WriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write".to_owned(),
            description: "Create a file or replace its entire contents. Read an existing file first. If it changes, reread it before retrying.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["path", "content"],
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "create_parent": {"type": "boolean"}
                }
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Moderate,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["file".to_owned(), "write".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::FirstUsePerSession
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let path = required_string(&arguments, "path")?;
            let content = required_string(&arguments, "content")?;
            let call_id = context.call_id;
            let create_parent = arguments
                .get("create_parent")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let resolved = resolve_within_root(&context.project_root, &path)?;
            with_file_mutation_queue(&resolved, async {
                let conflict = if let Some(expected) = &context.expected_file_hash {
                    let replaced = replace_observed_file(
                        &context.project_root, &resolved, expected, content.as_bytes(),
                    )?;
                    (!replaced).then_some(("file_changed", "The file changed since your last read or write."))
                } else {
                    let created = create_file(&resolved, content.as_bytes(), create_parent)?;
                    (!created).then_some(("file_not_read", "The file already exists."))
                };
                if let Some((code, reason)) = conflict {
                    let root = context.project_root.canonicalize_utf8()?;
                    let read_path = resolved.strip_prefix(&root).unwrap_or(&resolved);
                    let read_args = json!({"path": read_path});
                    let message = format!("{reason} Call `read` with {read_args}, then base your next write on its current contents.");
                    return Ok(tool_result(call_id, "write", true, json!({
                        "path": read_path, "error": { "code": code, "message": message },
                    })));
                }
                Ok(tool_result(call_id, "write", false, json!({
                    "path": resolved, "written": true, "content_hash": content_hash(content.as_bytes()),
                })))
            })
            .await
        })
    }
}

/// A false result is a version conflict. I/O failures keep their original error.
fn replace_observed_file(
    project_root: &Utf8Path,
    path: &Utf8Path,
    expected: &PortableHash,
    content: &[u8],
) -> Result<bool> {
    // Replace the target so a symlink used to reach it remains a symlink.
    let target = match path.canonicalize_utf8() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        target => target?,
    };
    if !target.starts_with(project_root.canonicalize_utf8()?) {
        return Err(BelltowerError::InvalidState(format!(
            "path `{path}` escapes the project root"
        )));
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&target)?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    if PortableHash::from_sha256_hex(format!("{:x}", digest.finalize())) != *expected {
        return Ok(false);
    }
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("missing file parent"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content)?;
    temp.as_file()
        .set_permissions(file.metadata()?.permissions())?;
    temp.persist(target).map_err(|e| e.error)?;
    Ok(true)
}

fn create_file(path: &Utf8Path, content: &[u8], create_parent: bool) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing file parent"))?;
    if create_parent {
        fs::create_dir_all(parent)?;
    }
    let mut staging = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staging.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = staging.tempfile_in(parent)?;
    temp.write_all(content)?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(true),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.error),
    }
}

impl ToolExecutor for EditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit".to_owned(),
            description: "Apply an exact string replacement in a file.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["path", "search", "replace"],
                "properties": {
                    "path": {"type": "string"},
                    "search": {"type": "string"},
                    "replace": {"type": "string"},
                }
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Moderate,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["file".to_owned(), "edit".to_owned(), "replace".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::FirstUsePerSession
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let path = required_string(&arguments, "path")?;
            let search = required_string(&arguments, "search")?;
            let replace = required_string(&arguments, "replace")?;
            let call_id = context.call_id;
            let resolved = resolve_within_root(&context.project_root, &path)?;
            let output = with_file_mutation_queue(&resolved, async {
                let content = fs::read_to_string(&resolved)?;
                let matches = content.matches(&search).count();
                if matches != 1 {
                    return Err(BelltowerError::InvalidState(format!(
                        "edit requires exactly one match, found {matches}. Use `read` on this file, then retry `edit` with a unique `search` string from its current contents."
                    )));
                }
                let updated = content.replacen(&search, &replace, 1);
                fs::write(&resolved, updated)?;
                Ok::<_, BelltowerError>(json!({"path": resolved.to_string(), "edited": true}))
            })
            .await?;
            Ok(tool_result(call_id, "edit", false, output))
        })
    }
}

impl ToolExecutor for ListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list".to_owned(),
            description: "List files and directories under the project root.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": [],
                "properties": {
                    "path": {"type": "string"},
                    "max_entries": {"type": "integer"}
                }
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["files".to_owned(), "directory".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned();
            let call_id = context.call_id;
            let max_entries = arguments
                .get("max_entries")
                .and_then(Value::as_u64)
                .unwrap_or(200) as usize;
            let resolved = resolve_within_root(&context.project_root, &path)?;
            let mut builder = WalkBuilder::new(&resolved);
            builder.hidden(false).git_ignore(true).max_depth(Some(3));
            let entries = builder
                .build()
                .filter_map(std::result::Result::ok)
                .take(max_entries)
                .map(|entry| {
                    json!({
                        "path": entry.path().display().to_string(),
                        "is_dir": entry.file_type().is_some_and(|ft| ft.is_dir()),
                    })
                })
                .collect::<Vec<_>>();
            Ok(tool_result(
                call_id,
                "list",
                false,
                json!({"entries": entries}),
            ))
        })
    }
}

impl ToolExecutor for SearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search".to_owned(),
            description: "Search file contents or paths with a regex.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": {"type": "string"},
                    "mode": {"type": "string", "enum": ["content", "path"]},
                    "path": {"type": "string"},
                    "max_matches": {"type": "integer"}
                }
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec![
                    "search".to_owned(),
                    "regex".to_owned(),
                    "ripgrep".to_owned(),
                ],
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let query = required_string(&arguments, "query")?;
            let call_id = context.call_id;
            let base = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned();
            let max_matches = arguments
                .get("max_matches")
                .and_then(Value::as_u64)
                .unwrap_or(100) as usize;
            let mode = arguments
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("content")
                .to_owned();
            let resolved = resolve_within_root(&context.project_root, &base)?;
            let regex = Regex::new(&query)
                .map_err(|error| BelltowerError::InvalidState(error.to_string()))?;
            let project_root = context.project_root;
            let cancellation = context.cancellation;
            let search_mode = mode.clone();
            let matches = run_blocking_io(move || {
                search_matches_in_tree(
                    &project_root,
                    &resolved,
                    &regex,
                    &search_mode,
                    max_matches,
                    cancellation.as_ref(),
                )
            })
            .await?;
            Ok(tool_result(
                call_id,
                "search",
                false,
                json!({"mode": mode, "matches": matches}),
            ))
        })
    }
}

async fn run_blocking_io<T: Send + 'static, F>(operation: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| BelltowerError::Tool(format!("filesystem worker failed: {error}")))?
}

fn resolve_within_root(project_root: &Utf8Path, input: &str) -> Result<Utf8PathBuf> {
    let canonical_root = project_root.canonicalize_utf8()?;
    let resolved = workspace_path(project_root, &canonical_root, input)?;
    let existing = nearest_existing_ancestor(&resolved)?;
    let canonical_existing = existing.canonicalize_utf8()?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err(BelltowerError::InvalidState(format!(
            "path `{input}` escapes the project root"
        )));
    }

    Ok(resolved)
}

pub(super) fn workspace_path(
    project_root: &Utf8Path,
    canonical_root: &Utf8Path,
    input: &str,
) -> Result<Utf8PathBuf> {
    let requested = Utf8Path::new(input);
    let relative = if requested.is_absolute() {
        // Native reads and listings return absolute paths inside the workspace.
        requested
            .strip_prefix(canonical_root)
            .or_else(|_| requested.strip_prefix(project_root))
            .map_err(|_| {
                BelltowerError::InvalidState(format!("path `{input}` escapes the project root"))
            })?
    } else {
        requested
    };
    let root_depth = canonical_root.components().count();
    let mut resolved = canonical_root.to_owned();
    for component in relative.as_std_path().components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => resolved.push(
                part.to_str()
                    .expect("file tool arguments are expected to be valid UTF-8"),
            ),
            Component::ParentDir => {
                if resolved.components().count() <= root_depth {
                    return Err(BelltowerError::InvalidState(format!(
                        "path `{input}` escapes the project root"
                    )));
                }
                resolved.pop();
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(BelltowerError::InvalidState(format!(
                    "path `{input}` escapes the project root"
                )));
            }
        }
    }

    Ok(resolved)
}

fn nearest_existing_ancestor(path: &Utf8Path) -> Result<Utf8PathBuf> {
    let mut current = path.to_owned();
    loop {
        if current.exists() {
            return Ok(current);
        }
        if !current.pop() {
            return Err(BelltowerError::InvalidState(format!(
                "path `{}` is not reachable from the project root",
                path
            )));
        }
    }
}

fn required_string(arguments: &Value, key: &str) -> Result<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| BelltowerError::InvalidState(format!("missing string argument `{key}`")))
}

fn content_hash(bytes: &[u8]) -> PortableHash {
    PortableHash::from_sha256_hex(format!("{:x}", Sha256::digest(bytes)))
}

fn tool_result(
    call_id: bt_core::ToolCallId,
    tool_name: &str,
    is_error: bool,
    output: Value,
) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id,
        tool_name: tool_name.to_owned(),
        is_error,
        output,
        duration_ms: None,
    }
}

fn search_matches_in_tree(
    project_root: &Utf8Path,
    resolved: &Utf8Path,
    regex: &Regex,
    mode: &str,
    max_matches: usize,
    cancellation: Option<&bt_core::CancellationSignal>,
) -> Result<Vec<Value>> {
    ensure_search_not_cancelled(cancellation)?;
    if max_matches == 0 {
        return Ok(Vec::new());
    }

    let mut builder = WalkBuilder::new(resolved);
    builder.hidden(false).git_ignore(true);
    if resolved.is_file() {
        builder.max_depth(Some(1));
    }
    let mut matches = Vec::new();
    'outer: for entry in builder.build().filter_map(std::result::Result::ok) {
        ensure_search_not_cancelled(cancellation)?;
        let path = Utf8PathBuf::from_path_buf(entry.path().to_path_buf())
            .unwrap_or_else(|_| project_root.join("non-utf8"));
        match mode {
            "content" => {
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                if is_binary_file(&path)? {
                    continue;
                }
                let file = match fs::File::open(&path) {
                    Ok(file) => file,
                    Err(_) => continue,
                };
                let reader = BufReader::new(file);
                for (index, line) in reader.lines().enumerate() {
                    ensure_search_not_cancelled(cancellation)?;
                    let Ok(line) = line else {
                        break;
                    };
                    if regex.is_match(&line) {
                        matches.push(json!({
                            "path": path.to_string(),
                            "line": index + 1,
                            "content": truncate_text(&line, 1, 500),
                        }));
                        if matches.len() >= max_matches {
                            break 'outer;
                        }
                    }
                }
            }
            "path" => {
                if regex.is_match(path.as_str()) {
                    matches.push(json!({
                        "path": path.to_string(),
                        "is_dir": entry.file_type().is_some_and(|ft| ft.is_dir()),
                    }));
                    if matches.len() >= max_matches {
                        break 'outer;
                    }
                }
            }
            other => {
                return Err(BelltowerError::InvalidState(format!(
                    "unsupported search mode `{other}`"
                )));
            }
        }
    }
    Ok(matches)
}

fn ensure_search_not_cancelled(cancellation: Option<&bt_core::CancellationSignal>) -> Result<()> {
    if cancellation.is_some_and(bt_core::CancellationSignal::is_cancelled) {
        return Err(BelltowerError::Tool(
            "filesystem search cancelled".to_owned(),
        ));
    }
    Ok(())
}

fn is_binary_file(path: &Utf8Path) -> Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut sample = [0u8; 1024];
    let read = file.read(&mut sample)?;
    Ok(is_binary(&sample[..read]))
}

#[cfg(test)]
mod tests {
    use super::{EditTool, ReadTool, SearchTool, WriteTool, run_blocking_io};
    use bt_core::{CancellationSignal, ToolContext, traits::ToolExecutor};
    use serde_json::json;
    use std::sync::mpsc;
    use std::time::Duration;
    use tempfile::TempDir;

    #[tokio::test]
    async fn read_retains_pixels_only_for_bounded_rasters_and_fingerprints_the_entire_file() {
        let dir = TempDir::new().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap();
        let gif = include_bytes!("../../../fixtures/images/pixel.gif").to_vec();
        let mut large = gif.clone();
        large.resize(bt_core::MAX_IMAGE_BYTES + 77, 2);
        for (name, bytes) in [
            ("small.gif", gif),
            ("large.gif", large),
            ("truncated.gif", b"GIF89a\x01\0\x01\0".to_vec()),
            ("paper.pdf", b"%PDF-1.7 ASCII stream".to_vec()),
        ] {
            std::fs::write(dir.path().join(name), &bytes).unwrap();
            let result = ReadTool
                .execute(
                    json!({"path":name}),
                    ToolContext::new(root.clone(), bt_core::ToolCallId::new("test-call")),
                )
                .await
                .unwrap();
            assert_eq!(result.output["binary"], true);
            assert_eq!(result.output["size_bytes"], bytes.len());
            assert_eq!(
                result.output["content_hash"],
                json!(super::content_hash(&bytes))
            );
            assert!(result.output.get("content").is_none());
            if name == "small.gif" {
                assert_eq!(result.images[0].decode().unwrap(), bytes);
            } else {
                assert!(result.images.is_empty());
            }
            assert_eq!(
                result.is_error,
                matches!(name, "large.gif" | "truncated.gif")
            );
        }
    }

    #[tokio::test]
    async fn read_bounds_large_text_and_hashes_bytes_outside_the_excerpt() {
        let dir = TempDir::new().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap();
        let ctx = ToolContext::new(root.clone(), bt_core::ToolCallId::new("read"));
        let mut data = vec![b'a'; 2 * 1024 * 1024];
        data.extend_from_slice(b"\r\nlate\r\nlast");
        std::fs::write(root.join("data"), &data).unwrap();
        let read = ReadTool
            .execute(json!({"path":"data"}), ctx.clone())
            .await
            .unwrap();
        assert_eq!(read.output["truncated"], true);
        assert_eq!(
            read.output["content"].as_str().unwrap().len(),
            super::MAX_TOOL_RESULT_BYTES
        );
        let late = ReadTool
            .execute(
                json!({"path":"data","start_line":2,"end_line":2}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert_eq!(late.output["content"], "late\r\n");
        assert_eq!(
            late.output["content_hash"],
            json!(super::content_hash(&data))
        );
        assert_eq!(read.output["content_hash"], late.output["content_hash"]);
        data[0] = 0;
        std::fs::write(root.join("data"), &data).unwrap();
        let binary = ReadTool
            .execute(json!({"path":"data","start_line":2}), ctx.clone())
            .await
            .unwrap();
        assert_eq!(binary.output["binary"], true);
        assert_eq!(
            binary.output["content_hash"],
            json!(super::content_hash(&data))
        );
        assert!(
            ReadTool
                .execute(json!({"path":"."}), ctx.clone())
                .await
                .is_err()
        );
        let cancel = CancellationSignal::new();
        cancel.cancel();
        let stopped = ReadTool
            .execute(json!({"path":"data"}), ctx.with_cancellation(cancel))
            .await
            .unwrap();
        assert_eq!(stopped.output["cancelled"], true);
    }

    #[tokio::test]
    async fn read_write_and_edit_tools_work() {
        let dir = TempDir::new().expect("tempdir");
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 path");
        let context = ToolContext::new(root, bt_core::ToolCallId::new("test-call"));

        let write = WriteTool;
        write
            .execute(
                json!({"path": "hello.txt", "content": "hello world"}),
                context.clone(),
            )
            .await
            .expect("write");

        let edit = EditTool;
        edit.execute(
            json!({"path": "hello.txt", "search": "world", "replace": "belltower"}),
            context.clone(),
        )
        .await
        .expect("edit");

        let read = ReadTool;
        let result = read
            .execute(json!({"path": "hello.txt"}), context)
            .await
            .expect("read");
        let content = result
            .output
            .get("content")
            .and_then(|value| value.as_str())
            .expect("content");
        assert!(content.contains("belltower"));
    }

    #[tokio::test]
    async fn write_checks_the_full_file_even_after_a_ranged_read() {
        let dir = TempDir::new().unwrap();
        let root = camino::Utf8Path::from_path(dir.path()).unwrap();
        let path = root.join("settings");
        std::fs::write(&path, b"a\r\nb \r\n").unwrap();
        let ctx = ToolContext::new(root.to_owned(), bt_core::ToolCallId::new("test-call"));
        let read = ReadTool
            .execute(json!({"path": "./settings", "end_line": 1}), ctx.clone())
            .await
            .unwrap();
        let hash = "sha256:ee21b5d0aee856ce0eb71097610b00feefd4184f66ba2ab05f878a3f87e45612";
        assert_eq!(read.output["content"], "a\r\n");
        let full = ReadTool
            .execute(json!({"path": read.output["path"]}), ctx.clone())
            .await
            .unwrap();
        assert_eq!(full.output["content"], "a\r\nb \r\n");
        assert_eq!(read.output["content_hash"], hash);
        let args =
            json!({"path": read.output["path"], "content": "updated", "expected_hash": hash});
        let unread = WriteTool.execute(args.clone(), ctx.clone()).await.unwrap();
        assert_eq!(unread.output["error"]["code"], "file_not_read");

        let mut versions = crate::FileVersions::default();
        versions.observe(&read);
        let mut observed = ctx.clone();
        observed.expected_file_hash = versions.for_write(root, &args);
        std::fs::write(&path, b"a\r\nb!\r\n").unwrap();
        let stale = WriteTool
            .execute(args.clone(), observed.clone())
            .await
            .unwrap();
        assert_eq!(stale.output["error"]["code"], "file_changed");
        assert!(
            stale.output["error"]["message"]
                .as_str()
                .unwrap()
                .contains(r#"{"path":"settings"}"#)
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"a\r\nb!\r\n");

        std::fs::remove_file(&path).unwrap();
        let deleted = WriteTool.execute(args.clone(), observed).await.unwrap();
        assert_eq!(deleted.output["error"]["code"], "file_changed");
        assert!(!path.exists());
        let missing = ReadTool
            .execute(json!({"path": "settings"}), ctx.clone())
            .await
            .unwrap();
        versions.observe(&missing);
        assert!(versions.for_write(root, &args).is_none());
        let created = WriteTool.execute(args, ctx).await.unwrap();
        assert!(!created.is_error);
        assert_eq!(std::fs::read(&path).unwrap(), b"updated");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_one_writer_can_claim_an_absent_path_or_the_same_version() {
        let dir = TempDir::new().unwrap();
        let root = camino::Utf8Path::from_path(dir.path()).unwrap();
        let mut context = ToolContext::new(root.to_owned(), bt_core::ToolCallId::new("test-call"));
        for expected_error in ["file_not_read", "file_changed"] {
            let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let mut writers = tokio::task::JoinSet::new();
            for name in ["first", "second"] {
                let mut ctx = context.clone();
                ctx.call_id = bt_core::ToolCallId::new(name);
                let start = start.clone();
                let content = format!("{expected_error}:{name}");
                writers.spawn(async move {
                    start.wait().await;
                    let result = WriteTool
                        .execute(json!({"path": "shared", "content": content}), ctx)
                        .await
                        .unwrap();
                    (content, result)
                });
            }
            let mut outcomes = writers.join_all().await;
            outcomes.sort_by_key(|(_, result)| result.is_error);
            let [(winner, written), (_, conflict)] = outcomes.as_slice() else {
                panic!("two writers")
            };
            assert!(!written.is_error);
            assert!(conflict.is_error);
            assert_eq!(conflict.output["error"]["code"], expected_error);
            assert_eq!(
                std::fs::read_to_string(root.join("shared")).unwrap(),
                *winner
            );
            context.expected_file_hash =
                Some(serde_json::from_value(written.output["content_hash"].clone()).unwrap());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replacing_through_a_symlink_preserves_the_link_and_executable_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = TempDir::new().unwrap();
        let root = camino::Utf8Path::from_path(dir.path()).unwrap();
        let file = root.join("program");
        std::fs::write(&file, "before").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
        symlink(&file, root.join("alias")).unwrap();
        let mut context = ToolContext::new(root.to_owned(), bt_core::ToolCallId::new("test-call"));
        let read = ReadTool
            .execute(json!({"path": "alias"}), context.clone())
            .await
            .unwrap();
        context.expected_file_hash =
            Some(serde_json::from_value(read.output["content_hash"].clone()).unwrap());
        let write = WriteTool
            .execute(json!({"path": "alias", "content": "after"}), context)
            .await
            .unwrap();
        assert!(!write.is_error);
        assert!(root.join("alias").is_symlink());
        assert_eq!(std::fs::read(&file).unwrap(), b"after");
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }

    #[tokio::test]
    async fn edit_preserves_current_contents_when_the_target_is_missing_or_ambiguous() {
        let dir = TempDir::new().expect("tempdir");
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 path");
        let context = ToolContext::new(root, bt_core::ToolCallId::new("test-call"));
        let file = dir.path().join("notes.txt");
        let current = "run A: pending\nrun B: pending\nreviewer: Mira\n";
        std::fs::write(&file, current).expect("write current notes");

        for (search, matches) in [("run A: draft", 0), ("pending", 2)] {
            let error = EditTool
                .execute(
                    json!({"path": "notes.txt", "search": search, "replace": "accepted"}),
                    context.clone(),
                )
                .await
                .expect_err("edit needs a unique target");
            let message = error.to_string();
            assert!(message.contains(&format!("found {matches}")), "{message}");
            assert!(message.contains("Use `read`"), "{message}");
            assert_eq!(std::fs::read_to_string(&file).expect("read notes"), current);
        }
    }

    #[tokio::test]
    async fn write_to_new_nested_path_stays_within_root() {
        let dir = TempDir::new().expect("tempdir");
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 path");
        let context = ToolContext::new(root, bt_core::ToolCallId::new("test-call"));

        let write = WriteTool;
        write
            .execute(
                json!({
                    "path": "nested/dir/note.txt",
                    "content": "safe",
                }),
                context,
            )
            .await
            .expect("write");

        let content =
            std::fs::read_to_string(dir.path().join("nested/dir/note.txt")).expect("nested file");
        assert_eq!(content, "safe");
    }

    #[tokio::test]
    async fn write_rejects_parent_escape_for_missing_path() {
        let dir = TempDir::new().expect("tempdir");
        let base = camino::Utf8Path::from_path(dir.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        for path in [
            camino::Utf8PathBuf::from("../outside.txt"),
            root.join("../outside.txt"),
            base.join("project-other/file"),
        ] {
            let error = WriteTool
                .execute(
                    json!({"path": path, "content": "data"}),
                    ToolContext::new(root.clone(), bt_core::ToolCallId::new("test-call")),
                )
                .await
                .expect_err("outside workspace");
            assert!(error.to_string().contains("escapes the project root"));
        }
        assert!(!base.join("outside.txt").exists());
        assert!(!base.join("project-other").exists());
    }

    #[tokio::test]
    async fn search_tool_finds_matches() {
        let dir = TempDir::new().expect("tempdir");
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 path");
        std::fs::write(root.join("a.txt"), "alpha\nbeta\n").expect("write file");
        let context = ToolContext::new(root, bt_core::ToolCallId::new("test-call"));
        let search = SearchTool;
        let result = search
            .execute(json!({"query": "alp.*"}), context)
            .await
            .expect("search");
        let matches = result
            .output
            .get("matches")
            .and_then(|value| value.as_array())
            .expect("matches");
        assert_eq!(matches.len(), 1);
    }

    #[tokio::test]
    async fn search_tool_supports_path_mode_natively() {
        let dir = TempDir::new().expect("tempdir");
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 path");
        std::fs::create_dir_all(root.join("src")).expect("src dir");
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("write file");
        let context = ToolContext::new(root, bt_core::ToolCallId::new("test-call"));
        let search = SearchTool;
        let result = search
            .execute(json!({"query": "main\\.rs$", "mode": "path"}), context)
            .await
            .expect("search");
        let matches = result
            .output
            .get("matches")
            .and_then(|value| value.as_array())
            .expect("matches");
        assert_eq!(matches.len(), 1);
        let path = matches[0]["path"].as_str().expect("path string");
        assert!(path.ends_with("src/main.rs"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn held_search_worker_does_not_block_immediate_cancellation() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let cancellation = CancellationSignal::new();
        let task_cancellation = cancellation.clone();
        let search = tokio::spawn(async move {
            tokio::select! {
                biased;
                () = wait_for_cancellation(&task_cancellation) => true,
                result = run_blocking_io(move || {
                    started_tx.send(()).expect("announce held search");
                    release_rx.recv().expect("release held search");
                    Ok(())
                }) => {
                    result.expect("held search worker");
                    false
                },
            }
        });

        tokio::time::timeout(Duration::from_secs(1), started_rx)
            .await
            .expect("blocking search must yield the async runtime")
            .expect("held search started");
        cancellation.cancel();
        let cancellation_won = tokio::time::timeout(Duration::from_millis(250), search)
            .await
            .expect("immediate cancellation must not wait for the search worker")
            .expect("search task");
        release_tx.send(()).expect("release background search");

        assert!(cancellation_won);
    }

    async fn wait_for_cancellation(cancellation: &CancellationSignal) {
        while !cancellation.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
