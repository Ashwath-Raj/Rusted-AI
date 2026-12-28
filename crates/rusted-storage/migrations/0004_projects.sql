-- Only metadata belongs here. Immutable archives, references and diffs live
-- in the private project store, addressed by SHA-256.
CREATE TABLE engineering_projects (
    project_id TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    updated_at INTEGER NOT NULL,
    summary_json TEXT NOT NULL,
    state_json TEXT NOT NULL
);

CREATE INDEX engineering_projects_activity
ON engineering_projects(updated_at DESC, project_id);

CREATE TABLE engineering_events (
    project_id TEXT NOT NULL REFERENCES engineering_projects(project_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    event_json TEXT NOT NULL,
    PRIMARY KEY(project_id, revision)
) WITHOUT ROWID;
