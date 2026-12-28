-- One reservation across all retained projects, including interrupted claims.
-- No contact names, messages, profile fields or URLs belong in this table.
CREATE TABLE external_reservations (
    identity TEXT PRIMARY KEY NOT NULL CHECK(length(identity) = 64),
    project_id TEXT NOT NULL REFERENCES engineering_projects(project_id) ON DELETE CASCADE,
    run TEXT UNIQUE NOT NULL CHECK(length(run) = 64)
) WITHOUT ROWID;
