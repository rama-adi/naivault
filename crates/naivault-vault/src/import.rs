//! Importing NovelAI PNGs and getting them back out.

use crate::error::StoreError;
use crate::images::PreparedImage;
use crate::metadata::{CommentMetadata, ImageInput};
use crate::png;
use crate::thumbnail::{self, THUMBNAIL_MAX_BYTES, THUMBNAIL_MAX_EDGE};
use crate::vault::{Result, Vault};

/// Whether an exported PNG carries its NovelAI metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithMetadata {
    Yes,
    No,
}

impl Vault {
    /// Reads a NovelAI PNG and makes everything an insert needs (metadata,
    /// thumbnail, compressed payloads) without holding the vault for the
    /// expensive part. `created_at` defaults to now.
    pub fn prepare_png(&self, png_bytes: &[u8], created_at: Option<i64>) -> Result<PreparedImage> {
        let parsed = png::parse(png_bytes)?;
        let metadata = png::novelai_metadata_json(&parsed).ok_or_else(|| {
            StoreError::InvalidImage(
                "PNG does not contain a NovelAI Comment or description JSON field".into(),
            )
        })?;
        let thumbnail = thumbnail::generate(png_bytes, THUMBNAIL_MAX_EDGE, THUMBNAIL_MAX_BYTES)?;
        self.prepare_image(ImageInput {
            id: None,
            metadata_comment_json: &metadata,
            image_type: "image/png",
            image_bytes: png_bytes,
            thumbnail_bytes: &thumbnail,
            created_at,
        })
    }

    /// Imports a NovelAI PNG as stored, metadata and all; returns its id.
    pub fn import_png(&mut self, png_bytes: &[u8], created_at: Option<i64>) -> Result<String> {
        let prepared = self.prepare_png(png_bytes, created_at)?;
        self.insert_prepared(prepared)
    }

    /// An image's NovelAI metadata, parsed.
    pub fn metadata(&self, image_id: &str) -> Result<Option<CommentMetadata>> {
        self.load_image_metadata_json(image_id)?
            .map(|json| serde_json::from_str(&json).map_err(StoreError::from))
            .transpose()
    }

    /// The image as a file: with its NovelAI metadata (the file's own, or
    /// the stored JSON as a `Comment` chunk if the file has none), or with
    /// the file's NovelAI metadata removed.
    /// Images that are not PNG, or not readable as one, come back as stored.
    pub fn export_image(
        &self,
        image_id: &str,
        with_metadata: WithMetadata,
    ) -> Result<(String, Vec<u8>)> {
        let (kind, mut bytes, _) = self.load_full_image_bytes(image_id)?;
        // By signature: older vaults record the type as `png`.
        if !png::is_png(&bytes) {
            return Ok((kind, bytes));
        }
        match with_metadata {
            WithMetadata::Yes => {
                if let Some(json) = self.load_image_metadata_json(image_id)? {
                    let _ = png::attach_metadata_in_place(&mut bytes, &json);
                }
                Ok((kind, bytes))
            }
            WithMetadata::No => {
                let in_file = png::parse(&bytes)
                    .ok()
                    .and_then(|parsed| png::novelai_metadata_json(&parsed));
                if let Some(json) = in_file
                    && let Ok(stripped) = png::strip_metadata(&bytes, &json)
                {
                    return Ok((kind, stripped));
                }
                Ok((kind, bytes))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LockMode, Vault};

    fn novelai_png(comment: &str, side: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(side, side, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 5) as u8, 90, 255])
        });
        let mut plain = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut plain),
                image::ImageFormat::Png,
            )
            .unwrap();
        png::attach_metadata(&plain, comment).unwrap()
    }

    const COMMENT: &str = r#"{"prompt":"1girl, blue hair","uc":"lowres","steps":28,"v4_prompt":{"caption":{"base_caption":"1girl, blue hair","char_captions":[{"char_caption":"smile"}]}}}"#;

    #[test]
    fn imports_and_exports_novelai_pngs() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path().join("i.nvlhd"), LockMode::Open, None).unwrap();
        let file = novelai_png(COMMENT, 600);
        let parsed = png::parse(&file).unwrap();
        assert_eq!((parsed.width, parsed.height), (600, 600));
        assert_eq!(
            png::novelai_metadata_json(&parsed).as_deref(),
            Some(COMMENT)
        );

        let id = vault.import_png(&file, Some(1234)).unwrap();
        let thumb = vault.load_thumbnail(&id).unwrap().unwrap();
        let thumb = png::parse(&thumb).unwrap();
        assert_eq!((thumb.width, thumb.height), (384, 384));
        let metadata = vault.metadata(&id).unwrap().unwrap();
        assert_eq!(metadata.prompt.as_deref(), Some("1girl, blue hair"));
        let tags = vault
            .load_image_captions(&id)
            .unwrap()
            .into_iter()
            .map(|c| (c.caption_type, c.text))
            .collect::<Vec<_>>();
        assert!(tags.contains(&("generic".into(), "blue hair".into())));
        assert!(tags.contains(&("chara".into(), "smile".into())));
        assert!(tags.contains(&("undesired".into(), "lowres".into())));

        let (kind, with) = vault.export_image(&id, WithMetadata::Yes).unwrap();
        assert_eq!(kind, "image/png");
        assert_eq!(with, file);
        let (_, without) = vault.export_image(&id, WithMetadata::No).unwrap();
        let stripped = png::parse(&without).unwrap();
        assert!(png::novelai_metadata_json(&stripped).is_none());
        assert_eq!((stripped.width, stripped.height), (600, 600));
        image::load_from_memory(&without).unwrap();
        // Re-attaching gives a PNG with the metadata again.
        let back = png::attach_metadata(&without, COMMENT).unwrap();
        assert_eq!(
            png::novelai_metadata_json(&png::parse(&back).unwrap()).as_deref(),
            Some(COMMENT)
        );

        assert!(vault.import_png(b"not a png", None).is_err());
        let plain = png::strip_metadata(&file, COMMENT).unwrap();
        assert!(matches!(
            vault.import_png(&plain, None),
            Err(StoreError::InvalidImage(_))
        ));
    }

    #[test]
    fn reads_compressed_text_chunks() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(COMMENT.as_bytes()).unwrap();
        let compressed = z.finish().unwrap();
        let base = png::strip_metadata(&novelai_png(COMMENT, 8), COMMENT).unwrap();
        // iTXt, compressed, empty language and translated keyword.
        let mut data = b"Comment\0\x01\x00\0\0".to_vec();
        data.extend_from_slice(&compressed);
        let mut itxt = Vec::new();
        itxt.extend_from_slice(&(data.len() as u32).to_be_bytes());
        itxt.extend_from_slice(b"iTXt");
        itxt.extend_from_slice(&data);
        let mut crc = flate2::Crc::new();
        crc.update(b"iTXt");
        crc.update(&data);
        itxt.extend_from_slice(&crc.sum().to_be_bytes());
        let end = base.len() - 12;
        let file = [&base[..end], &itxt, &base[end..]].concat();
        assert_eq!(
            png::novelai_metadata_json(&png::parse(&file).unwrap()).as_deref(),
            Some(COMMENT)
        );
    }
}
