-- Derive recovery work from the same JSON that the service commits atomically.
-- IS NOT includes a missing field. Older and unexpected shapes still go
-- through the full Rust decoder. Never skip a private, even terminal, session.
ALTER TABLE engineering_projects ADD COLUMN needs_recovery INTEGER
GENERATED ALWAYS AS (
    json_type(state_json, '$.pending') IS NOT 'null'
    OR json_type(state_json, '$.in_flight') IS NOT 'null'
    OR json_type(state_json, '$.private_session') IS NOT 'false'
) VIRTUAL;

CREATE INDEX engineering_projects_recovery
ON engineering_projects(updated_at DESC, project_id)
WHERE needs_recovery = 1;
