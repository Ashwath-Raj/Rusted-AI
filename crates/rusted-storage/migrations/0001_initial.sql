-- RUSTED AI M5 Initial SQLite Schema (ADR-0007)
-- Owns durable task state, plans, steps, audit events, approvals, tool invocations,
-- artifact metadata (path + SHA-256 + byte_len only; never raw blobs), and recovery records.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS tasks (
    task_id TEXT PRIMARY KEY NOT NULL,
    objective TEXT NOT NULL,
    state TEXT NOT NULL CHECK (
        state IN (
            'queued',
            'understanding',
            'planning',
            'validating',
            'awaiting_approval',
            'executing',
            'observing',
            'verifying',
            'recovering',
            'completed',
            'partially_completed',
            'blocked',
            'failed',
            'cancelled',
            'timed_out'
        )
    ),
    terminal_summary TEXT,
    model_id TEXT NOT NULL,
    sampling_profile_id TEXT NOT NULL,
    vm_profile_id TEXT NOT NULL,
    workspace_grant_id TEXT,
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0),
    updated_at_epoch_secs INTEGER NOT NULL CHECK (updated_at_epoch_secs >= created_at_epoch_secs)
);

CREATE INDEX IF NOT EXISTS idx_tasks_state_updated
    ON tasks (state, updated_at_epoch_secs DESC);

CREATE TABLE IF NOT EXISTS task_plans (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    schema_version INTEGER NOT NULL CHECK (schema_version >= 1),
    goal TEXT NOT NULL,
    attached_at_epoch_secs INTEGER NOT NULL CHECK (attached_at_epoch_secs >= 0)
);

CREATE TABLE IF NOT EXISTS plan_steps (
    task_id TEXT NOT NULL REFERENCES task_plans(task_id) ON DELETE CASCADE,
    step_id TEXT NOT NULL,
    step_order INTEGER NOT NULL CHECK (step_order >= 0),
    description TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    expected_outcome TEXT NOT NULL,
    timeout_secs INTEGER NOT NULL CHECK (timeout_secs > 0),
    PRIMARY KEY (task_id, step_id)
);

CREATE INDEX IF NOT EXISTS idx_plan_steps_order
    ON plan_steps (task_id, step_order ASC);

CREATE TABLE IF NOT EXISTS task_audit_events (
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    state TEXT NOT NULL CHECK (
        state IN (
            'queued',
            'understanding',
            'planning',
            'validating',
            'awaiting_approval',
            'executing',
            'observing',
            'verifying',
            'recovering',
            'completed',
            'partially_completed',
            'blocked',
            'failed',
            'cancelled',
            'timed_out'
        )
    ),
    kind TEXT NOT NULL CHECK (
        kind IN (
            'state_transition',
            'policy_evaluated',
            'approval_recorded',
            'tool_executed',
            'verification_recorded'
        )
    ),
    step_id TEXT,
    summary TEXT NOT NULL,
    recorded_at_epoch_secs INTEGER NOT NULL CHECK (recorded_at_epoch_secs >= 0),
    PRIMARY KEY (task_id, sequence)
);

CREATE TABLE IF NOT EXISTS approvals (
    approval_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    step_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    risk_tier TEXT NOT NULL CHECK (risk_tier IN ('low', 'medium', 'high', 'critical')),
    capabilities_json TEXT NOT NULL,
    reason TEXT NOT NULL,
    expires_at_epoch_secs INTEGER NOT NULL CHECK (expires_at_epoch_secs >= 0),
    decision TEXT CHECK (
        decision IS NULL OR decision IN ('approved', 'rejected', 'timed_out', 'cancelled')
    ),
    reviewer_note TEXT,
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0),
    resolved_at_epoch_secs INTEGER CHECK (
        resolved_at_epoch_secs IS NULL OR resolved_at_epoch_secs >= created_at_epoch_secs
    )
);

CREATE INDEX IF NOT EXISTS idx_approvals_task_decision
    ON approvals (task_id, decision);

CREATE TABLE IF NOT EXISTS tool_invocations (
    invocation_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    step_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'unknown_outcome')
    ),
    error_category TEXT CHECK (
        error_category IS NULL
        OR error_category IN (
            'denied',
            'invalid',
            'timeout',
            'transient',
            'permanent',
            'cancelled',
            'unknown_outcome'
        )
    ),
    summary TEXT NOT NULL,
    observed_state TEXT,
    recorded_at_epoch_secs INTEGER NOT NULL CHECK (recorded_at_epoch_secs >= 0)
);

CREATE INDEX IF NOT EXISTS idx_tool_invocations_task
    ON tool_invocations (task_id, recorded_at_epoch_secs ASC);

CREATE TABLE IF NOT EXISTS artifacts (
    artifact_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    step_id TEXT,
    kind TEXT NOT NULL CHECK (
        kind IN ('screenshot', 'guest_log', 'workspace_manifest', 'tool_output', 'other')
    ),
    relative_path TEXT NOT NULL,
    media_type TEXT NOT NULL,
    sha256_hex TEXT NOT NULL CHECK (length(sha256_hex) = 64),
    byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0)
);

CREATE INDEX IF NOT EXISTS idx_artifacts_task
    ON artifacts (task_id, created_at_epoch_secs ASC);

CREATE TABLE IF NOT EXISTS recovery_records (
    recovery_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    step_id TEXT,
    prior_state TEXT NOT NULL,
    recovered_state TEXT NOT NULL,
    reason TEXT NOT NULL,
    reconciled INTEGER NOT NULL CHECK (reconciled IN (0, 1)),
    recorded_at_epoch_secs INTEGER NOT NULL CHECK (recorded_at_epoch_secs >= 0)
);

CREATE INDEX IF NOT EXISTS idx_recovery_records_task
    ON recovery_records (task_id, reconciled, recorded_at_epoch_secs ASC);
