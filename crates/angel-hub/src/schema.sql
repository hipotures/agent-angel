CREATE TABLE IF NOT EXISTS nodes(id TEXT PRIMARY KEY,hostname TEXT NOT NULL,status TEXT NOT NULL,capabilities_json TEXT,last_seen_at INTEGER,created_at INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS sessions(
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    node_id TEXT NOT NULL REFERENCES nodes,
    session_dir TEXT,
    status TEXT NOT NULL DEFAULT 'ACTIVE' CHECK(status IN ('ACTIVE','CLOSED')),
    created_at INTEGER DEFAULT(unixepoch()),
    updated_at INTEGER DEFAULT(unixepoch()),
    closed_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS session_names ON sessions(name);
CREATE TABLE IF NOT EXISTS runs(
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions,
    compute_node_id TEXT REFERENCES nodes,
    agent_node_id TEXT REFERENCES nodes,
    name TEXT NOT NULL,
    step INTEGER NOT NULL,
    state TEXT,
    spec TEXT NOT NULL,
    memo_title TEXT,
    memo_path TEXT,
    memo_sha256 TEXT,
    account_id TEXT,
    exit_code INTEGER,
    fail_reason TEXT,
    started_at INTEGER,
    finished_at INTEGER,
    acked_at INTEGER,
    created_at INTEGER DEFAULT(unixepoch()),
    pause_requested INTEGER DEFAULT 0,
    stop_requested INTEGER DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS run_steps ON runs(session_id,step);
CREATE INDEX IF NOT EXISTS run_names ON runs(name);
CREATE UNIQUE INDEX IF NOT EXISTS active_session ON runs(session_id) WHERE state IN ('SUBMITTED','RUNNING','PAUSED');
CREATE TABLE IF NOT EXISTS wakes(id TEXT PRIMARY KEY,run_id TEXT REFERENCES runs,account_id TEXT,priority INTEGER,event_type TEXT,state TEXT DEFAULT 'WAITING_QUOTA',attempts INTEGER DEFAULT 0,next_attempt_at INTEGER DEFAULT 0,last_error TEXT,created_at INTEGER DEFAULT(unixepoch()),acked_at INTEGER);
CREATE UNIQUE INDEX IF NOT EXISTS one_waking ON wakes(account_id) WHERE state='WAKING';
CREATE TABLE IF NOT EXISTS events(id TEXT PRIMARY KEY,run_id TEXT REFERENCES runs,node_id TEXT REFERENCES nodes,kind TEXT,payload_json TEXT,created_at INTEGER);
CREATE TABLE IF NOT EXISTS drains(id TEXT PRIMARY KEY,scope_type TEXT,scope_value TEXT,reason TEXT,created_at INTEGER DEFAULT(unixepoch()),UNIQUE(scope_type,scope_value));
CREATE TABLE IF NOT EXISTS commands(id TEXT PRIMARY KEY,node_id TEXT REFERENCES nodes,run_id TEXT REFERENCES runs,body TEXT,wake_id TEXT REFERENCES wakes,done INTEGER DEFAULT 0,error TEXT,created_at INTEGER DEFAULT(unixepoch()));
CREATE INDEX IF NOT EXISTS queue ON commands(node_id,done);
CREATE INDEX IF NOT EXISTS events_run ON events(run_id);
CREATE INDEX IF NOT EXISTS wakes_run ON wakes(run_id);
PRAGMA user_version=2;
