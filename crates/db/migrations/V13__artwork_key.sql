-- The song id that the thumbnails of the cover in the cache go by. NULL when the cache has none.
ALTER TABLE songs ADD COLUMN artwork_key TEXT;
