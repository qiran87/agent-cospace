CREATE TABLE sync_events (
  seq BIGSERIAL PRIMARY KEY,
  project_id UUID NOT NULL REFERENCES projects(id),
  publication_id UUID NOT NULL REFERENCES publications(id),
  revision_id UUID,
  kind TEXT NOT NULL CHECK (kind IN ('publication_committed','publication_withdrawn')),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX sync_events_project_seq ON sync_events(project_id,seq);
CREATE TABLE sync_cursors (
  id UUID PRIMARY KEY,
  user_id UUID NOT NULL REFERENCES users(id),
  restore_epoch TEXT NOT NULL,
  scope_version TEXT NOT NULL,
  last_seq BIGINT NOT NULL,
  issued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX sync_cursors_issued_at ON sync_cursors(issued_at);
UPDATE instance_metadata SET value='8' WHERE key='schema_version' AND value='7';
