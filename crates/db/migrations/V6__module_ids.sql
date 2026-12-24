-- The Deck and the Library were the only built-in modules whose id was not in `streamline.*`.
-- Only these two exact ids change, in the windows of every layout and in the window defaults.
-- The ids of other modules stay, and so does every name, title and setting that says "deck" or
-- "library".
UPDATE module_instances SET module_id = 'streamline.deck' WHERE module_id = 'deck';
UPDATE module_instances SET module_id = 'streamline.library' WHERE module_id = 'library';

UPDATE settings SET key = 'windowDefaults.streamline.deck' WHERE key = 'windowDefaults.deck';
UPDATE settings SET key = 'windowDefaults.streamline.library' WHERE key = 'windowDefaults.library';
