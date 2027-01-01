-- Keep the old strategy CHECK and a safe saved-order fallback on downgrade.
ALTER TABLE user_model_routes
    ADD COLUMN expiring_first INTEGER NOT NULL DEFAULT 0 CHECK (expiring_first IN (0,1));
