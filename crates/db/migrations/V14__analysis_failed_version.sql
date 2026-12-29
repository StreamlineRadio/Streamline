-- The version of the app that could not decode the file. Another version looks once more. NULL for
-- a song that failed before this column was there, so it is looked at again too.
ALTER TABLE songs ADD COLUMN analysis_failed_version TEXT;
