-- The song id of the file that the analysis pass could not decode. A changed file has a new id.
ALTER TABLE songs ADD COLUMN analysis_failed_key TEXT;
