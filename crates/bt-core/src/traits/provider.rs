use crate::{
    CompletionChunk, CompletionRequest, ConnectionModelOption, ConnectionStatus, ModelEndpoint,
    Result,
};
use futures_core::Stream;
use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type BoxStream<T> = Pin<Box<dyn Stream<Item = T> + Send>>;

/// The concrete target used when selecting model-visible reasoning from durable history.
#[derive(Clone, Debug)]
pub struct ReplayTarget {
    pub connection: crate::ConnectionId,
    pub model: String,
    pub endpoint: Option<String>,
    pub thinking_enabled: bool,
}

/// Number of characters in the reasoning payload selected for one native message.
pub type ReplaySizer = fn(&ReplayTarget, &crate::Message) -> usize;

pub trait Provider: Send + Sync {
    fn provider_id(&self) -> &str;
    fn reasoning_replay_sizer(&self) -> Option<ReplaySizer> {
        None
    }
    fn validate(&self) -> BoxFuture<'_, Result<ConnectionStatus>>;
    fn list_models(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn model_options(&self) -> BoxFuture<'_, Result<Vec<ConnectionModelOption>>> {
        Box::pin(async move {
            Ok(self
                .list_models()
                .await?
                .into_iter()
                .map(ConnectionModelOption::discovered)
                .collect())
        })
    }
    fn model_endpoints<'a>(&'a self, _model: &'a str) -> BoxFuture<'a, Result<Vec<ModelEndpoint>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn stream_completion(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<BoxStream<Result<CompletionChunk>>>>;
}
