ALTER TABLE devices ADD COLUMN last_heartbeat_at TIMESTAMPTZ;
UPDATE instance_metadata SET value='5' WHERE key='schema_version' AND value='4';
