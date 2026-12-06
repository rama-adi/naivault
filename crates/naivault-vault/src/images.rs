//! Adding, changing and removing images and categories.

use nvlhd::prelude::*;
use nvlhd::{CollectionId, NewObject};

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
                .unwrap_or_else(|| nvlhd::Timestamp::now().unix_secs()),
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
    image_id: &ObjectId,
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
    image_id: &ObjectId,
    caption: &str,
    caption_type: &str,
    chara_idx: Option<i64>,
) -> Result<()> {
    for_each_caption_token(caption, |token| {
        let tag = tx.ensure_tag((caption_type, token))?;
        match chara_idx {
            Some(index) => tx.link_tag_qualified(image_id, &tag, index)?,
            None => tx.link_tag(image_id, &tag)?,
        };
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

    pub fn insert_image(&mut self, input: ImageInput<'_>) -> Result<String> {
        let prepared = self.prepare_image(input)?;
        self.insert_prepared(prepared)
    }

    /// Inserts a prepared image: payloads, metadata and tags in one
    /// transaction.
    pub fn insert_prepared(&mut self, image: PreparedImage) -> Result<String> {
        self.insert_prepared_batch(vec![image])
            .map(|mut ids| ids.remove(0))
    }

    /// Inserts several prepared images in one transaction (one commit).
    pub fn insert_prepared_batch(&mut self, images: Vec<PreparedImage>) -> Result<Vec<String>> {
        self.c.try_write(|tx| {
            let mut ids = Vec::with_capacity(images.len());
            for image in images {
                let id = ObjectId::new(&image.id);
                tx.create_object(
                    NewObject::new(&image.kind)
                        .id(id)
                        .created_at(Timestamp::from_unix_secs(image.created_at)),
                )?;
                tx.write_stream(id, IMAGE_STREAM).encoded(&image.image)?;
                tx.write_stream(id, THUMB_STREAM)
                    .encoded(&image.thumbnail)?;
                tx.put_meta(id, METADATA, image.metadata_json.as_bytes(), Codec::Zstd)?;
                index_captions(tx, id, &image.parsed)?;
                ids.push(image.id);
            }
            Ok(ids)
        })
    }

    pub fn load_image_metadata_json(&self, image_id: &str) -> Result<Option<String>> {
        crate::vault::metadata_json(&self.c, image_id)
    }

    /// Replaces an image's thumbnail; false if the image does not exist.
    pub fn update_thumbnail(&mut self, image_id: &str, thumbnail_bytes: &[u8]) -> Result<bool> {
        let encoded = self.configured_compression()?.encode(thumbnail_bytes)?;
        let id = ObjectId::new(image_id);
        Ok(self.c.write(|tx| {
            if tx.object(id)?.is_none() {
                return Ok(false);
            }
            tx.write_stream(id, THUMB_STREAM).encoded(&encoded)?;
            Ok(true)
        })?)
    }

    /// Deletes an image and the tags only it used. False if it was missing.
    pub fn delete_image(&mut self, image_id: &str) -> Result<bool> {
        Ok(self.c.write(|tx| {
            let deleted = tx.delete_object(ObjectId::new(image_id))?;
            tx.delete_orphaned_tags()?;
            Ok(deleted)
        })?)
    }

    pub fn add_category(&mut self, title: &str) -> Result<String> {
        Ok(self
            .c
            .write(|tx| tx.create_collection(title))?
            .into_string())
    }

    pub fn assign_image_to_category(&mut self, image_id: &str, category_id: &str) -> Result<()> {
        self.c.write(|tx| {
            tx.add_to_collection(ObjectId::new(image_id), CollectionId::new(category_id))
        })?;
        Ok(())
    }

    pub fn unassign_image_from_category(
        &mut self,
        image_id: &str,
        category_id: &str,
    ) -> Result<bool> {
        Ok(self.c.write(|tx| {
            tx.remove_from_collection(ObjectId::new(image_id), CollectionId::new(category_id))
        })?)
    }

    pub fn rename_category(&mut self, category_id: &str, title: &str) -> Result<bool> {
        match self
            .c
            .write(|tx| tx.rename_collection(CollectionId::new(category_id), title))
        {
            Ok(()) => Ok(true),
            Err(nvlhd::Error::NotFound(_)) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Deletes a category; its images stay.
    pub fn delete_category(&mut self, category_id: &str) -> Result<bool> {
        Ok(self
            .c
            .write(|tx| tx.delete_collection(CollectionId::new(category_id)))?)
    }
}
