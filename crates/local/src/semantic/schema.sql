CREATE TABLE IF NOT EXISTS generations (
    id INTEGER PRIMARY KEY, identity TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK (state IN ('building','validating','active','failed')),
    reason TEXT NOT NULL DEFAULT ''
);
CREATE UNIQUE INDEX IF NOT EXISTS one_active_generation ON generations(state) WHERE state='active';
CREATE TABLE IF NOT EXISTS items (
    space INTEGER NOT NULL, path TEXT NOT NULL, revision TEXT NOT NULL, ready INTEGER NOT NULL,
    PRIMARY KEY (space,path)
);
CREATE INDEX IF NOT EXISTS pending_items ON items(space,ready,path);
CREATE TABLE IF NOT EXISTS chunks (
    space INTEGER NOT NULL, path TEXT NOT NULL, ordinal INTEGER NOT NULL, embedding BLOB NOT NULL,
    PRIMARY KEY (space,path,ordinal)
);
