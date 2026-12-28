-- A deletion can only remove the private vault after the revision and its
-- journal are gone. Retain just the opaque ID across a crash during cleanup.
CREATE TABLE engineering_cleanup (
    project_id TEXT PRIMARY KEY NOT NULL
) WITHOUT ROWID;
