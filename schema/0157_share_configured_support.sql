-- Apps the Share owner selected, before the Client drops Apps whose Provider
-- surface is disabled. NULL means the Client sent no separate selection, so
-- the effective enabled_* columns are the selection.
ALTER TABLE shares ADD COLUMN configured_support_json TEXT;
