ALTER TABLE share_request_logs ADD COLUMN image_summary_json TEXT;
CREATE INDEX share_request_image_history ON share_request_logs(share_id,installation_id,created_at DESC,request_id DESC)
    WHERE image_summary_json IS NOT NULL OR request_kind = 'image';
