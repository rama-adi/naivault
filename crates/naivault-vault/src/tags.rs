//! Rebuilding the tag index from each image's stored NovelAI metadata, in
//! resumable batches. Each image is re-indexed in place, so the gallery
//! stays complete while a rebuild runs.

use rayon::prelude::*;

use crate::images::{index_captions, into_nvlhd};
use crate::metadata::CommentMetadata;
use crate::records::TagRebuildBatch;
use crate::vault::{Result, Vault};

const ACTIVE_KEY: &str = "naivault.tag_rebuild_active";
const TOTAL_KEY: &str = "naivault.tag_rebuild_total";
const MAX_BATCH: usize = 300;

impl Vault {
    fn tag_rebuild_active(&self) -> Result<bool> {
        Ok(self.setting(ACTIVE_KEY)?.as_deref() == Some("1"))
    }

    fn pending_tag_rebuild(&self) -> Result<u32> {
        let rows = self
            .c
            .raw_query("SELECT COUNT(*) FROM tag_rebuild_pending", [], |row| {
                row.get::<_, i64>(0)
            })?;
        Ok(rows.first().copied().unwrap_or(0) as u32)
    }

    pub fn rebuild_tags_batch(&self, limit: usize) -> Result<TagRebuildBatch> {
        if !self.tag_rebuild_active()? {
            let ids = self.c.object_ids()?;
            self.c.write(|tx| {
                tx.raw_execute("DELETE FROM tag_rebuild_pending", [])?;
                {
                    let mut insert = tx.prepare_raw_execute(
                        "INSERT INTO tag_rebuild_pending (image_id) VALUES (?1)",
                    )?;
                    for id in &ids {
                        insert.execute([id])?;
                    }
                }
                tx.set_app_setting(TOTAL_KEY, ids.len().to_string().as_bytes())?;
                tx.set_app_setting(ACTIVE_KEY, b"1")
            })?;
        }
        let total: u32 = self
            .setting(TOTAL_KEY)?
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let batch = self.c.raw_query(
            "SELECT image_id FROM tag_rebuild_pending ORDER BY image_id LIMIT ?1",
            [limit.clamp(1, MAX_BATCH) as i64],
            |row| row.get::<_, String>(0),
        )?;
        let mut raw_json = Vec::with_capacity(batch.len());
        for id in &batch {
            raw_json.push((id.as_str(), self.load_image_metadata_json(id)?));
        }
        let parsed: Vec<(&str, Option<CommentMetadata>)> = raw_json
            .into_par_iter()
            .map(|(id, json)| {
                let metadata = json
                    .as_deref()
                    .and_then(|text| serde_json::from_str::<CommentMetadata>(text).ok());
                (id, metadata)
            })
            .collect();
        self.c.write(|tx| {
            for &(id, ref metadata) in &parsed {
                let old = tx.unlink_tags(id)?;
                if tx.container().object(id)?.is_some()
                    && let Some(metadata) = metadata
                {
                    index_captions(tx, id, metadata).map_err(into_nvlhd)?;
                }
                for tag in old {
                    tx.delete_tag_if_unlinked(&tag)?;
                }
            }
            let mut delete_pending =
                tx.prepare_raw_execute("DELETE FROM tag_rebuild_pending WHERE image_id = ?1")?;
            for &(id, _) in &parsed {
                delete_pending.execute([id])?;
            }
            Ok(())
        })?;
        let remaining = self.pending_tag_rebuild()?;
        if remaining == 0 {
            self.finish_tag_rebuild()?;
        }
        Ok(TagRebuildBatch {
            processed: total.saturating_sub(remaining),
            remaining,
            total,
            finalized: remaining == 0,
        })
    }

    fn finish_tag_rebuild(&self) -> Result<()> {
        self.c.write(|tx| {
            tx.raw_execute("DELETE FROM tag_rebuild_pending", [])?;
            tx.delete_app_setting(ACTIVE_KEY)?;
            tx.delete_app_setting(TOTAL_KEY)
        })?;
        Ok(())
    }

    /// Stops a rebuild; images already re-indexed keep their new tags.
    pub fn cancel_tag_rebuild(&self) -> Result<bool> {
        if !self.tag_rebuild_active()? {
            return Ok(false);
        }
        self.finish_tag_rebuild()?;
        Ok(true)
    }
}
