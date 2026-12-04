//! Read original image bytes from the owning session's journal.
use super::*;
use bt_core::BelltowerError;

impl BelltowerRuntime {
    pub fn image_bytes(&self, session: SessionId, hash: &bt_core::PortableHash) -> Result<Vec<u8>> {
        self.store
            .lock()
            .map_err(|_| BelltowerError::InvalidState("store lock poisoned".into()))?
            .load_image_bytes(session, hash)?
            .ok_or_else(|| BelltowerError::NotFound(format!("Image {hash} in session {session}")))
    }

    /// A failed turn must still close its tool call if the tool supplied invalid media.
    pub(super) fn recover_tool_images(
        &self,
        session: SessionId,
        result: &mut ToolResultEnvelope,
    ) -> Result<()> {
        let validation = result.images.iter().try_for_each(|image| {
            if image.data.is_some() {
                image.decode().map(|_| ())
            } else {
                image.verify(&self.image_bytes(session, &image.hash)?)
            }
        });
        match validation {
            Err(error @ (BelltowerError::Protocol(_) | BelltowerError::NotFound(_))) => {
                result.images.clear();
                result.is_error = true;
                result.output = serde_json::json!({"error": error.to_string(), "reported_output": result.output});
                Ok(())
            }
            other => other,
        }
    }
}
