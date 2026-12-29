//! Store: images.

use super::*;

impl Store {
    /// Keep an image the person pasted; the same bytes always get the same id. Only raster formats: the page shows them.
    pub fn add_image(&self, bytes: &[u8]) -> Result<Value> {
        let actor = Actor::Person;
        let mime = image_mime(bytes).ok_or_else(|| PlateError::invalid("not a PNG, JPEG, GIF or WebP image"))?;
        if bytes.len() > IMAGE_MAX_BYTES {
            return Err(PlateError::invalid(format!("the image is over {} MB", IMAGE_MAX_BYTES / 1024 / 1024)));
        }
        let hash: String = Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect();
        let id = format!("img-{hash}");
        let at = iso((self.clock)());
        queries::insert_image(&self.inner().db, &id, mime, bytes, &at, &actor).map_err(db_err)?;

        Ok(json!({"image": {"id": id, "mime": mime, "url": format!("/api/images/{id}")}}))
    }

    pub fn image(&self, id: &str) -> Result<(String, Vec<u8>)> {
        queries::image(&self.inner().db, id)
            .map_err(db_err)?
            .ok_or_else(|| PlateError::not_found(format!("no image '{id}'")))
    }
}
