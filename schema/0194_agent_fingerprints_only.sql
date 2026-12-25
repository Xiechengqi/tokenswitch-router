-- Preserve signature IDs, user associations and labels. A declaration is
-- not evidence of a fingerprint match.
UPDATE agent_capture_signatures
SET detected_agent = NULL, variant = NULL, conflict = 0, signals_json = '[]'
WHERE detection_source IN ('path', 'header');

ALTER TABLE agent_capture_signatures DROP COLUMN path_agent_key;
ALTER TABLE agent_capture_signatures DROP COLUMN detection_source;
