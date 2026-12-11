-- Preserve the original audit trail while admitting durable request/response events.
ALTER TABLE task_audit_events RENAME TO task_audit_events_v1;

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
            'state_transition', 'policy_evaluated', 'approval_recorded',
            'tool_executed', 'verification_recorded', 'inference_request',
            'inference_response'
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
FROM task_audit_events_v1;

DROP TABLE task_audit_events_v1;
