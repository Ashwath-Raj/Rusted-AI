-- RUSTED AI Hierarchical Subtasks, Adaptive Planning, Conversation, Visual Action Audit,
-- and Brave Learning Memory Persistence.
-- Note: Five-second VM display screenshots stay in the bounded runtime ring buffer, never here.

PRAGMA foreign_keys = ON;

ALTER TABLE task_audit_events RENAME TO task_audit_events_v2;

CREATE TABLE task_audit_events (
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    state TEXT NOT NULL CHECK (
        state IN (
            'queued', 'understanding', 'planning', 'validating', 'awaiting_approval',
            'executing', 'observing', 'verifying', 'recovering', 'completed',
            'partially_completed', 'blocked', 'failed', 'cancelled', 'timed_out'
        )
    ),
    kind TEXT NOT NULL CHECK (
        kind IN (
            'state_transition',
            'policy_evaluated',
            'approval_recorded',
            'tool_executed',
            'verification_recorded',
            'inference_request',
            'inference_response',
            'subtask_updated',
            'plan_adapted',
            'learning_recorded',
            'operator_intervention',
            'gui_action_recorded',
            'pause_toggled'
        )
    ),
    step_id TEXT,
    summary TEXT NOT NULL,
    recorded_at_epoch_secs INTEGER NOT NULL CHECK (recorded_at_epoch_secs >= 0),
    PRIMARY KEY (task_id, sequence)
);

INSERT INTO task_audit_events (
    task_id, sequence, state, kind, step_id, summary, recorded_at_epoch_secs
)
SELECT task_id, sequence, state, kind, step_id, summary, recorded_at_epoch_secs
FROM task_audit_events_v2;

DROP TABLE task_audit_events_v2;

CREATE TABLE IF NOT EXISTS task_subtasks (
    parent_task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    subtask_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    priority INTEGER NOT NULL CHECK (priority >= 0),
    status TEXT NOT NULL,
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0),
    updated_at_epoch_secs INTEGER NOT NULL CHECK (updated_at_epoch_secs >= 0),
    PRIMARY KEY (parent_task_id, subtask_id)
);

CREATE INDEX IF NOT EXISTS idx_task_subtasks_order
    ON task_subtasks (parent_task_id, priority ASC, created_at_epoch_secs ASC);

CREATE TABLE IF NOT EXISTS task_plan_revisions (
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    payload_json TEXT NOT NULL,
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0),
    PRIMARY KEY (task_id, revision)
);

CREATE TABLE IF NOT EXISTS task_conversation_messages (
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK (seq >= 1),
    role TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at_epoch_secs INTEGER NOT NULL CHECK (created_at_epoch_secs >= 0),
    PRIMARY KEY (task_id, seq)
);

CREATE TABLE IF NOT EXISTS task_gui_actions (
    task_id TEXT NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    action_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    recorded_at_epoch_secs INTEGER NOT NULL CHECK (recorded_at_epoch_secs >= 0),
    PRIMARY KEY (task_id, action_id)
);

CREATE INDEX IF NOT EXISTS idx_task_gui_actions_time
    ON task_gui_actions (task_id, recorded_at_epoch_secs ASC);

CREATE TABLE IF NOT EXISTS task_runtime_state (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(task_id) ON DELETE CASCADE,
    payload_json TEXT NOT NULL,
    updated_at_epoch_secs INTEGER NOT NULL CHECK (updated_at_epoch_secs >= 0)
);

CREATE TABLE IF NOT EXISTS learning_lessons (
    lesson_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT REFERENCES tasks(task_id) ON DELETE SET NULL,
    category TEXT NOT NULL,
    status TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    updated_at_epoch_secs INTEGER NOT NULL CHECK (updated_at_epoch_secs >= 0)
);

CREATE INDEX IF NOT EXISTS idx_learning_lessons_status
    ON learning_lessons (status, updated_at_epoch_secs DESC);

CREATE TABLE IF NOT EXISTS learning_skills (
    skill_id TEXT PRIMARY KEY NOT NULL,
    category TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version >= 1),
    payload_json TEXT NOT NULL,
    last_verified_epoch_secs INTEGER NOT NULL CHECK (last_verified_epoch_secs >= 0)
);

CREATE INDEX IF NOT EXISTS idx_learning_skills_category
    ON learning_skills (category, last_verified_epoch_secs DESC);
