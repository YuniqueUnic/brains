-- A NULL root reserves a chain for the initial bounded rebuild. Once published,
-- head and generation identify its last covered revision. Generation is the
-- one-based position of a revision within its path's immutable history.
CREATE TABLE IF NOT EXISTS provenance_coverage (
    path TEXT PRIMARY KEY NOT NULL,
    chain TEXT NOT NULL,
    head TEXT NOT NULL,
    generation INTEGER NOT NULL,
    root TEXT
);
-- Copy: path/revision identify the target root; source_path/source_revision identify its origin.
-- Trash: path/revision identify the tombstone; source_path/source_revision identify its path and parent.
CREATE TABLE IF NOT EXISTS provenance_receipts (
    revision TEXT NOT NULL,
    path TEXT NOT NULL,
    chain TEXT NOT NULL,
    generation INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('copy', 'trash')),
    source_path TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    operation TEXT NOT NULL,
    PRIMARY KEY(revision, chain)
);
CREATE INDEX IF NOT EXISTS provenance_transfer ON provenance_receipts
    (kind, source_path, source_revision, operation, path, revision);
CREATE INDEX IF NOT EXISTS provenance_trash ON provenance_receipts
    (chain, kind, source_path, source_revision, operation, generation);
CREATE INDEX IF NOT EXISTS provenance_path_chain ON provenance_receipts(path, chain);
CREATE TRIGGER IF NOT EXISTS provenance_release_chain AFTER UPDATE OF chain ON provenance_coverage
WHEN OLD.chain <> NEW.chain BEGIN
    DELETE FROM provenance_receipts WHERE path = OLD.path AND chain = OLD.chain;
END;
CREATE TRIGGER IF NOT EXISTS provenance_purge AFTER DELETE ON provenance_coverage BEGIN
    DELETE FROM provenance_receipts WHERE path = OLD.path AND chain = OLD.chain;
END;
