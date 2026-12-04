//! A session image is identified by the bytes it contains. Inline data is used
//! only to carry an attachment into the journal or out to a model adapter.
use crate::{BelltowerError, PortableHash, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageInput {
    pub hash: PortableHash,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

impl ImageInput {
    pub fn media_type_for(bytes: &[u8]) -> Option<&'static str> {
        image::guess_format(bytes)
            .ok()
            .filter(|format| {
                matches!(
                    format,
                    image::ImageFormat::Png
                        | image::ImageFormat::Jpeg
                        | image::ImageFormat::Gif
                        | image::ImageFormat::WebP
                )
            })
            .map(|format| format.to_mime_type())
    }

    fn check_raster(bytes: &[u8], media_type: &str) -> Result<()> {
        let format = image::ImageFormat::from_mime_type(media_type)
            .ok_or_else(|| BelltowerError::Protocol("Unsupported image type".into()))?;
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map(|_| ()).map_err(|error| {
            BelltowerError::Protocol(format!("Cannot decode {media_type}: {error}"))
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let media_type = Self::media_type_for(bytes).ok_or_else(|| {
            BelltowerError::Protocol("Expected a PNG, JPEG, GIF, or WebP image".into())
        })?;
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(BelltowerError::Protocol(
                "Image exceeds 1 MiB. Crop or resize it before attaching it.".into(),
            ));
        }
        Self::check_raster(bytes, media_type)?;
        Ok(Self {
            hash: PortableHash::from_sha256_hex(format!("{:x}", Sha256::digest(bytes))),
            media_type: media_type.into(),
            data: Some(STANDARD.encode(bytes)),
        })
    }

    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_IMAGE_BYTES
            || Self::media_type_for(bytes) != Some(self.media_type.as_str())
            || format!("{:x}", Sha256::digest(bytes)) != self.hash.sha256_hex()
        {
            return Err(BelltowerError::Protocol(
                "Image bytes do not match their SHA-256, media type, or size limit".into(),
            ));
        }
        Ok(())
    }

    pub fn decode(&self) -> Result<Vec<u8>> {
        let data = self
            .data
            .as_deref()
            .ok_or_else(|| BelltowerError::InvalidState("Missing image bytes".into()))?;
        if data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(BelltowerError::Protocol("Image exceeds 1 MiB".into()));
        }
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| BelltowerError::Protocol("Invalid base64 image data".into()))?;
        self.verify(&bytes)?;
        Self::check_raster(&bytes, &self.media_type)?;
        Ok(bytes)
    }

    pub fn hydrate(&mut self, bytes: &[u8]) -> Result<()> {
        self.verify(bytes)?;
        self.data = Some(STANDARD.encode(bytes));
        Ok(())
    }

    pub fn data_url(&self) -> Option<String> {
        self.data
            .as_ref()
            .map(|data| format!("data:{};base64,{data}", self.media_type))
    }

    pub fn stream_name(&self) -> String {
        format!("image/{}", self.hash)
    }

    pub fn label(&self) -> String {
        format!("[{} {}]", self.media_type, self.hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_is_checked_before_materializing_or_submitting_an_image() {
        let bytes = include_bytes!("../../../fixtures/images/pixel.gif");
        assert!(ImageInput::from_bytes(b"GIF89a\x01\0\x01\0").is_err());
        let original = ImageInput::from_bytes(bytes).unwrap();
        let mut image = original.clone();
        image.data = None;
        assert!(image.decode().is_err());
        assert!(image.hydrate(b"GIF89a different").is_err());
        image.hydrate(bytes).unwrap();
        assert_eq!(image, original);
        image.media_type = "image/png".into();
        assert!(image.decode().is_err());
        let mut large = bytes.to_vec();
        large.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(ImageInput::from_bytes(&large).is_err());
        assert!(ImageInput::from_bytes(b"<svg/>").is_err());
    }
}
