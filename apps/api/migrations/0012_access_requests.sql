CREATE TABLE IF NOT EXISTS access_requests (
    github_id BIGINT PRIMARY KEY,
    username TEXT NOT NULL,
    avatar_url TEXT,
    email TEXT,
    note TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    reviewed_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_access_requests_status_created_at
    ON access_requests (status, created_at DESC);
