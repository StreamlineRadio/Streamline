-- A module asked for this add. The adds of the user go before it.
ALTER TABLE pending_imports ADD COLUMN by_module INTEGER NOT NULL DEFAULT 0;
