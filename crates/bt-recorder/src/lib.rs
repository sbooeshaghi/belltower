#![forbid(unsafe_code)]
//! Observational recording over Belltower's canonical store and bundles.
mod adapters;
mod capture;
mod checkout;
mod contract;
mod lineage;
mod native;
mod package;
mod portable;
mod redact;
mod task;
mod task_package;
mod task_view;
mod view;
mod web;
pub use adapters::{Entry, Timeline, timeline};
pub use capture::{Capture, Format, Receipt, Recorder, Source};
pub use checkout::ForkReport;
pub use contract::{
    CaptureHealth, ContentScope, Lifecycle, Origin, SessionDocument, TaskDocument, TaskFormat,
    TraceEvent, task_schema,
};
pub use package::FileDigest;
pub use package::{Verification, verify};
pub use portable::{
    ArchiveFormat, ArchiveManifest, ArchiveUsage, archive_schema, archive_usage, fork_archive,
    ingest, inspect, pack_native_evidence, pack_native_task, pull_archive, push_archive,
};
pub use task::{Task, TaskMember, TaskReceipt};
pub use view::render;
pub use web::{hosted_viewer, serve, serve_workspace};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) const SOURCE: &str = "belltower.recorder.source";
pub(crate) const RANGE: &str = "belltower.recorder.range";
pub(crate) const VERSION: u32 = 1;
pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(bytes))
}
