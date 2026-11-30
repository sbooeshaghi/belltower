#![forbid(unsafe_code)]

mod checks;
mod model;
mod recovery;
mod report;
mod review;
mod runner;
mod storage;
pub use model::*;
pub use report::report;
pub use review::{compare, grade, inspect, review};
pub use runner::{RunOptions, recover, recover_started, run};
pub use storage::{read_json, write_new};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(test)]
mod tests;
