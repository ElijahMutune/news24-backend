ALTER TABLE users
    ADD COLUMN token_version INTEGER NOT NULL DEFAULT 0
        CHECK (token_version >= 0),
    ADD COLUMN failed_login_attempts INTEGER NOT NULL DEFAULT 0
        CHECK (failed_login_attempts >= 0),
    ADD COLUMN locked_until TIMESTAMPTZ;

CREATE INDEX users_locked_until_idx
    ON users(locked_until)
    WHERE locked_until IS NOT NULL;

CREATE TABLE article_revisions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    article_id UUID NOT NULL REFERENCES articles(id) ON DELETE CASCADE,
    revision_number INTEGER NOT NULL,
    revision_data JSONB NOT NULL,
    changed_by UUID NOT NULL REFERENCES users(id),
    changed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(article_id, revision_number)
);

CREATE INDEX article_revisions_history_idx
    ON article_revisions(article_id, revision_number DESC);