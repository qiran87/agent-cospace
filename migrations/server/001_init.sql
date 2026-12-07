CREATE TABLE IF NOT EXISTS instance_metadata (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS users (
  id UUID PRIMARY KEY,
  username TEXT NOT NULL UNIQUE,
  password_hash TEXT NOT NULL,
  company_role TEXT NOT NULL CHECK (company_role IN ('admin','user')),
  enabled BOOLEAN NOT NULL DEFAULT TRUE,
  must_change_password BOOLEAN NOT NULL DEFAULT TRUE,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS devices (
  id UUID PRIMARY KEY,
  user_id UUID NOT NULL REFERENCES users(id),
  label TEXT NOT NULL,
  revoked BOOLEAN NOT NULL DEFAULT FALSE,
  last_heartbeat_at TIMESTAMPTZ,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS auth_sessions (
  id UUID PRIMARY KEY,
  user_id UUID NOT NULL REFERENCES users(id),
  device_id UUID REFERENCES devices(id),
  token_hash TEXT NOT NULL UNIQUE,
  expires_at TIMESTAMPTZ NOT NULL,
  refresh_token_hash TEXT NOT NULL UNIQUE,
  refresh_expires_at TIMESTAMPTZ NOT NULL,
  revoked BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE IF NOT EXISTS projects (
  id UUID PRIMARY KEY,
  name TEXT NOT NULL,
  archived BOOLEAN NOT NULL DEFAULT FALSE,
  created_by UUID NOT NULL REFERENCES users(id),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS project_members (
  project_id UUID NOT NULL REFERENCES projects(id),
  user_id UUID NOT NULL REFERENCES users(id),
  role TEXT NOT NULL CHECK (role IN ('manager','member','viewer')),
  PRIMARY KEY (project_id,user_id)
);
CREATE TABLE IF NOT EXISTS share_bindings (
  id UUID PRIMARY KEY,
  project_id UUID NOT NULL REFERENCES projects(id),
  user_id UUID NOT NULL REFERENCES users(id),
  device_id UUID NOT NULL REFERENCES devices(id),
  generation BIGINT NOT NULL DEFAULT 1,
  state TEXT NOT NULL CHECK (state IN ('active','paused','cancelled')),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS binding_operations (
  operation_id UUID PRIMARY KEY,
  binding_id UUID NOT NULL REFERENCES share_bindings(id),
  request_hash TEXT NOT NULL,
  response_json TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS upload_sessions (
  id UUID PRIMARY KEY,
  binding_id UUID NOT NULL REFERENCES share_bindings(id),
  user_id UUID NOT NULL REFERENCES users(id),
  device_id UUID NOT NULL REFERENCES devices(id),
  source_key TEXT NOT NULL,
  generation BIGINT NOT NULL,
  expires_at TIMESTAMPTZ NOT NULL,
  committed BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE IF NOT EXISTS upload_objects (
  upload_id UUID NOT NULL REFERENCES upload_sessions(id),
  object_hash TEXT NOT NULL,
  size_bytes BIGINT NOT NULL,
  PRIMARY KEY (upload_id,object_hash)
);
CREATE TABLE IF NOT EXISTS publications (
  id UUID PRIMARY KEY,
  project_id UUID NOT NULL REFERENCES projects(id),
  publisher_user_id UUID NOT NULL REFERENCES users(id),
  source_key TEXT NOT NULL,
  withdrawn BOOLEAN NOT NULL DEFAULT FALSE,
  latest_revision_id UUID,
  latest_source_seq BIGINT NOT NULL DEFAULT 0,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS active_publication_source
  ON publications(project_id,publisher_user_id,source_key) WHERE NOT withdrawn;
CREATE TABLE IF NOT EXISTS publication_revisions (
  id UUID PRIMARY KEY,
  publication_id UUID NOT NULL REFERENCES publications(id),
  source_revision_id TEXT NOT NULL,
  source_seq BIGINT NOT NULL,
  title TEXT NOT NULL,
  manifest_json TEXT NOT NULL,
  search_text TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE(publication_id,source_seq)
);
CREATE TABLE IF NOT EXISTS publication_objects (
  revision_id UUID NOT NULL REFERENCES publication_revisions(id),
  ordinal INTEGER NOT NULL,
  object_hash TEXT NOT NULL,
  PRIMARY KEY (revision_id,ordinal)
);
CREATE TABLE IF NOT EXISTS event_receipts (
  event_id UUID PRIMARY KEY,
  user_id UUID NOT NULL REFERENCES users(id),
  request_hash TEXT NOT NULL,
  response_json TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS sync_events (
  seq BIGSERIAL PRIMARY KEY,
  project_id UUID NOT NULL REFERENCES projects(id),
  publication_id UUID NOT NULL REFERENCES publications(id),
  revision_id UUID,
  kind TEXT NOT NULL CHECK (kind IN ('publication_committed','publication_withdrawn')),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS sync_events_project_seq ON sync_events(project_id,seq);
CREATE TABLE IF NOT EXISTS sync_cursors (
  id UUID PRIMARY KEY,
  user_id UUID NOT NULL REFERENCES users(id),
  restore_epoch TEXT NOT NULL,
  scope_version TEXT NOT NULL,
  last_seq BIGINT NOT NULL,
  issued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS sync_cursors_issued_at ON sync_cursors(issued_at);
CREATE TABLE IF NOT EXISTS audit_events (
  id UUID PRIMARY KEY,
  actor_user_id UUID,
  project_id UUID REFERENCES projects(id),
  request_id UUID UNIQUE,
  action TEXT NOT NULL,
  object_id TEXT NOT NULL,
  details_json TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
