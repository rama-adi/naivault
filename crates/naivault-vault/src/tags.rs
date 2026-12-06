//! Rebuilding the tag index from each image's stored NovelAI metadata, in
//! resumable batches. Each image is re-indexed in place, so the gallery
//! stays complete while a rebuild runs.

use nvlhd::prelude::*;
use rayon::prelude::*;

use crate::images::index_captions;
use crate::metadata::CommentMetadata;
use crate::records::TagRebuildBatch;
use crate::vault::{Result, Vault};

const ACTIVE: Setting<bool> = Setting::new("naivault.tag_rebuild_active");
const TOTAL: Setting<u32> = Setting::new("naivault.tag_rebuild_total");
const MAX_BATCH: usize = 300;

impl Vault {
    fn tag_rebuild_active(&self) -> Result<bool> {
        Ok(self.c.setting(ACTIVE)?.unwrap_or(false))
    }

    fn pending_tag_rebuild(&self) -> Result<u32> {
        let count =
            self.c
                .raw_query_first("SELECT COUNT(*) FROM tag_rebuild_pending", [], |row| {
                    row.get::<_, i64>(0)
                })?;
        Ok(count.unwrap_or(0) as u32)
    }

    pub fn rebuild_tags_batch(&mut self, limit: usize) -> Result<TagRebuildBatch> {
        if !self.tag_rebuild_active()? {
            let ids = self.c.query().fetch()?;
            self.c.write(|tx| {
                tx.raw_execute("DELETE FROM tag_rebuild_pending", [])?;
                let mut insert = tx.prepare_raw_execute(
                    "INSERT INTO tag_rebuild_pending (image_id) VALUES (?1)",
                )?;
                for hit in &ids {
                    insert.execute([hit.id.as_str()])?;
                }
                drop(insert);
                tx.set_setting(TOTAL, ids.len() as u32)?;
                tx.set_setting(ACTIVE, true)
            })?;
        }
        let total = self.c.setting(TOTAL)?.unwrap_or(0);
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
        self.c.try_write(|tx| {
            for &(id, ref metadata) in &parsed {
                let id = ObjectId::new(id);
                tx.unlink_tags(id)?;
                if tx.object(id)?.is_some()
                    && let Some(metadata) = metadata
                {
                    index_captions(tx, id, metadata)?;
                }
            }
            tx.delete_orphaned_tags()?;
            let mut delete_pending =
                tx.prepare_raw_execute("DELETE FROM tag_rebuild_pending WHERE image_id = ?1")?;
            for &(id, _) in &parsed {
                delete_pending.execute([id])?;
            }
            Ok::<_, crate::StoreError>(())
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

    fn finish_tag_rebuild(&mut self) -> Result<()> {
        self.c.write(|tx| {
            tx.raw_execute("DELETE FROM tag_rebuild_pending", [])?;
            tx.delete_setting(ACTIVE)?;
            tx.delete_setting(TOTAL)
        })?;
        Ok(())
    }

    /// Stops a rebuild; images already re-indexed keep their new tags.
    pub fn cancel_tag_rebuild(&mut self) -> Result<bool> {
        if !self.tag_rebuild_active()? {
            return Ok(false);
        }
        self.finish_tag_rebuild()?;
        Ok(true)
    }
}
