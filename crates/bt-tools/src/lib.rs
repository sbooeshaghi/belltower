#![forbid(unsafe_code)]

mod catalogue;
mod file_versions;
mod filesystem;
mod mutation;
mod registry;
mod shell;
mod text;
mod web;

pub use catalogue::CatalogueTool;
pub use file_versions::FileVersions;
pub use filesystem::{EditTool, ListTool, ReadTool, SearchTool, WriteTool};
pub use mutation::with_file_mutation_queue;
pub use registry::{BuiltInToolRegistry, cancelled_tool_result, wait_for_cancellation};
pub use shell::ShellTool;
pub use text::{MAX_TOOL_RESULT_BYTES, MAX_TOOL_RESULT_LINES, truncate_text};
pub use web::{
    DownloadedFile, WebCredentials, WebFetchTool, WebSearchCredential, WebSearchTool,
    download_https, effective_web_search_backend, is_blocked_ip, test_search_credential,
};
