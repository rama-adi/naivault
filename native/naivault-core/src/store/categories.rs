use super::*;

impl VaultStore {
    pub fn assign_image_to_category(
        &self,
        image_id: &str,
        category_id: &str,
    ) -> Result<(), StoreError> {
        self.mutate_links(
            || {
                self.conn.execute(
                    "INSERT OR IGNORE INTO category_images (image_id, category_id)
                     VALUES (?1, ?2)",
                    params![image_id, category_id],
                )?;
                Ok(())
            },
            |index, store, _| index.refresh_image_categories(store, image_id),
        )
    }

    pub fn delete_category(&self, category_id: &str) -> Result<bool, StoreError> {
        self.mutate_links(
            || {
                // Remove only category links + the category itself. Images must remain intact.
                self.conn.execute(
                    "DELETE FROM category_images WHERE category_id = ?1",
                    params![category_id],
                )?;
                let deleted_categories = self
                    .conn
                    .execute("DELETE FROM categories WHERE id = ?1", params![category_id])?;
                Ok(deleted_categories > 0)
            },
            |index, _, _| {
                index.forget_category(category_id);
                Ok(())
            },
        )
    }
}
