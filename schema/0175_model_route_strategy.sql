-- Model Hub route strategy. `priority` keeps the saved order (each client
-- session then stays on the target that last answered it); `balanced` starts
-- new sessions on the least-used healthy target. A later rebuild of
-- user_model_routes must carry this column over.
ALTER TABLE user_model_routes
    ADD COLUMN strategy TEXT NOT NULL DEFAULT 'priority'
    CHECK (strategy IN ('priority', 'balanced'));
