ALTER TABLE auth_sessions ADD COLUMN refresh_token_hash TEXT;
ALTER TABLE auth_sessions ADD COLUMN refresh_expires_at TIMESTAMPTZ;
UPDATE auth_sessions SET refresh_token_hash='legacy:' || id::text, refresh_expires_at=now();
ALTER TABLE auth_sessions ALTER COLUMN refresh_token_hash SET NOT NULL;
ALTER TABLE auth_sessions ALTER COLUMN refresh_expires_at SET NOT NULL;
CREATE UNIQUE INDEX auth_sessions_refresh_hash ON auth_sessions(refresh_token_hash);
UPDATE instance_metadata SET value='6' WHERE key='schema_version' AND value='5';
