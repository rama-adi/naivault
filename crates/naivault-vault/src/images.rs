//! Adding, changing and removing images and categories.

use nvlhd::{Codec, Encoded, NewObject, Tx};

use crate::compression::Algorithm;
use crate::error::StoreError;
use crate::metadata::{
    CommentMetadata, ImageInput, extract_base_caption, extract_undesired_content,
    for_each_caption_token, for_each_chara_caption,
};
use crate::vault::{IMAGE_STREAM, METADATA, Result, THUMB_STREAM, Vault};

/// An image with its payloads already compressed: build it with
/// [`Vault::prepare_image`] (no lock needed), insert it with
/// [`Vault::insert_prepared`].
pub struct PreparedImage {
    id: String,
    kind: String,
    created_at: i64,
    metadata_json: String,
    parsed: CommentMetadata,
    image: Encoded,
    thumbnail: Encoded,
}

impl PreparedImage {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Parses the metadata and compresses both payloads with `algorithm`.
    pub fn new(input: ImageInput<'_>, algorithm: Algorithm) -> Result<Self> {
        let parsed: CommentMetadata = serde_json::from_str(input.metadata_comment_json)?;
        Ok(Self {
            id: input
                .id
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::now_v7().to_string()),
            kind: input.image_type.to_owned(),
            created_at: input
                .created_at
                .filter(|value| *value > 0)
                .unwrap_or_else(nvlhd::unix_now),
            metadata_json: input.metadata_comment_json.to_owned(),
            parsed,
            image: algorithm.encode(input.image_bytes)?,
            thumbnail: algorithm.encode(input.thumbnail_bytes)?,
        })
    }
}

/// Indexes an image's caption tokens as tags: the base caption (generic),
/// each character's caption (chara) and undesired content
/// (chara_undesired), and the undesired content (undesired).
pub(crate) fn index_captions(
    tx: &mut Tx<'_>,
    image_id: &str,
    parsed: &CommentMetadata,
) -> Result<()> {
    index_tokens(tx, image_id, extract_base_caption(parsed), "generic", None)?;
    for_each_chara_caption(parsed, |index, captions, undesired| {
        index_tokens(tx, image_id, captions, "chara", Some(index as i64))?;
        if let Some(undesired) = undesired {
            index_tokens(
                tx,
                image_id,
                undesired,
                "chara_undesired",
                Some(index as i64),
            )?;
        }
        Ok::<(), StoreError>(())
    })?;
    index_tokens(
        tx,
        image_id,
        extract_undesired_content(parsed),
        "undesired",
        None,
    )?;
    Ok(())
}

fn index_tokens(
    tx: &mut Tx<'_>,
    image_id: &str,
    caption: &str,
    caption_type: &str,
    chara_idx: Option<i64>,
) -> Result<()> {
    for_each_caption_token(caption, |token| {
        let tag = tx.tag(caption_type, token)?;
        tx.link_tag(image_id, &tag, chara_idx)?;
        Ok(())
    })
}

impl Vault {
    /// Compresses an image for [`Self::insert_prepared`] with the vault's
    /// configured algorithm. Only reads one setting, so callers can run the
    /// expensive part without holding the vault.
    pub fn prepare_image(&self, input: ImageInput<'_>) -> Result<PreparedImage> {
        PreparedImage::new(input, self.configured_compression()?)
    }

    pub fn insert_image(&self, input: ImageInput<'_>) -> Result<String> {
        let prepared = self.prepare_image(input)?;
        self.insert_prepared(prepared)
    }

    /// Inserts a prepared image: payloads, metadata and tags in one
    /// transaction.
    pub fn insert_prepared(&self, image: PreparedImage) -> Result<String> {
        self.insert_prepared_batch(vec![image])
            .map(|mut ids| ids.remove(0))
    }

    /// Inserts several prepared images in one transaction (one commit).
    pub fn insert_prepared_batch(&self, images: Vec<PreparedImage>) -> Result<Vec<String>> {
        Ok(self.c.write(|tx| {
            let mut ids = Vec::with_capacity(images.len());
            for image in &images {
                tx.create_object(NewObject {
                    id: Some(&image.id),
                    kind: &image.kind,
                    created_at: image.created_at,
                })?;
                tx.put_stream(&image.id, IMAGE_STREAM, &image.image)?;
                tx.put_stream(&image.id, THUMB_STREAM, &image.thumbnail)?;
                tx.put_meta(
                    &image.id,
                    METADATA,
                    image.metadata_json.as_bytes(),
                    Codec::Zstd,
                )?;
                index_captions(tx, &image.id, &image.parsed).map_err(into_nvlhd)?;
                ids.push(image.id.clone());
            }
            Ok(ids)
        })?)
    }

    pub fn load_image_metadata_json(&self, image_id: &str) -> Result<Option<String>> {
        self.c
            .meta(image_id, METADATA)?
            .map(|bytes| {
                String::from_utf8(bytes).map_err(|_| StoreError::InvalidMetadata("utf8 decode"))
            })
            .transpose()
    }

    /// Replaces an image's thumbnail; false if the image does not exist.
    pub fn update_thumbnail(&self, image_id: &str, thumbnail_bytes: &[u8]) -> Result<bool> {
        let encoded = self.configured_compression()?.encode(thumbnail_bytes)?;
        Ok(self.c.write(|tx| {
            match tx.put_stream(image_id, THUMB_STREAM, &encoded) {
                Ok(()) => Ok(true),
                Err(nvlhd::Error::NotFound("object")) => Ok(false),
                Err(error) => Err(error),
            }
        })?)
    }

    /// Deletes an image and the tags only it used. False if it was missing.
    pub fn delete_image(&self, image_id: &str) -> Result<bool> {
        Ok(self.c.write(|tx| {
            let Some(tags) = tx.delete_object(image_id)? else {
                return Ok(false);
            };
            for tag in tags {
                tx.delete_tag_if_unlinked(&tag)?;
            }
            Ok(true)
        })?)
    }

    pub fn add_category(&self, title: &str) -> Result<String> {
        Ok(self.c.write(|tx| tx.create_collection(title))?)
    }

    pub fn assign_image_to_category(&self, image_id: &str, category_id: &str) -> Result<()> {
        self.c
            .write(|tx| tx.add_to_collection(image_id, category_id).map(|_| ()))?;
        Ok(())
    }

    pub fn unassign_image_from_category(&self, image_id: &str, category_id: &str) -> Result<bool> {
        Ok(self
            .c
            .write(|tx| tx.remove_from_collection(image_id, category_id))?)
    }

    pub fn rename_category(&self, category_id: &str, title: &str) -> Result<bool> {
        Ok(self
            .c
            .write(|tx| tx.rename_collection(category_id, title))?)
    }

    /// Deletes a category; its images stay.
    pub fn delete_category(&self, category_id: &str) -> Result<bool> {
        Ok(self.c.write(|tx| tx.delete_collection(category_id))?)
    }
}

/// Carries a vault error through a container transaction closure.
pub(crate) fn into_nvlhd(error: StoreError) -> nvlhd::Error {
    match error {
        StoreError::Container(error) => error,
        StoreError::Db(error) => nvlhd::Error::Db(error),
        StoreError::Io(error) => nvlhd::Error::Io(error),
        StoreError::InvalidMetadata(message) => nvlhd::Error::Invalid(message),
        other => nvlhd::Error::Corrupt(other.to_string()),
    }
}
