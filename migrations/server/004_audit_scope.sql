ALTER TABLE audit_events ADD COLUMN project_id UUID REFERENCES projects(id);
ALTER TABLE audit_events ADD COLUMN request_id UUID;
ALTER TABLE audit_events ADD COLUMN details_json TEXT;
CREATE UNIQUE INDEX audit_events_request_id ON audit_events(request_id) WHERE request_id IS NOT NULL;
UPDATE instance_metadata SET value='7' WHERE key='schema_version' AND value='6';
