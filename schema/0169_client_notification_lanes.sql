ALTER TABLE client_notification_runtime ADD COLUMN registration_enabled INTEGER NOT NULL DEFAULT 1 CHECK (registration_enabled IN (0,1));
ALTER TABLE client_notification_runtime ADD COLUMN offline_enabled INTEGER NOT NULL DEFAULT 1 CHECK (offline_enabled IN (0,1));
