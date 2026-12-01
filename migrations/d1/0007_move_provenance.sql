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
    snapshot TEXT NOT NULL,
    anchor TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('copy', 'trash')),
    source_path TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    operation TEXT NOT NULL,
    PRIMARY KEY(revision, chain, snapshot)
);
CREATE INDEX IF NOT EXISTS provenance_transfer ON provenance_receipts
    (kind, source_path, source_revision, operation, path, revision);
CREATE INDEX IF NOT EXISTS provenance_trash ON provenance_receipts
    (chain, kind, source_path, source_revision, operation, generation);
-- A receipt page is visible only if its exact snapshot won publication. This prevents
-- a staged tombstone from a competing archive branch from pairing with a copy.
CREATE TABLE IF NOT EXISTS provenance_snapshots (
    chain TEXT NOT NULL, head TEXT NOT NULL, PRIMARY KEY(chain, head)
);
CREATE INDEX IF NOT EXISTS provenance_receipt_batch ON provenance_receipts(chain, snapshot);
CREATE INDEX IF NOT EXISTS provenance_receipt_anchor ON provenance_receipts(chain, anchor);
CREATE TRIGGER IF NOT EXISTS provenance_accept_snapshot AFTER UPDATE OF root ON provenance_coverage
WHEN NEW.root IS NOT NULL BEGIN
    INSERT INTO provenance_snapshots(chain, head)
    SELECT NEW.chain, NEW.head WHERE EXISTS (SELECT 1 FROM provenance_receipts
        WHERE chain = NEW.chain AND snapshot = NEW.head)
    ON CONFLICT DO NOTHING;
    DELETE FROM provenance_receipts WHERE chain = NEW.chain AND anchor = OLD.head AND snapshot <> NEW.head
        AND NOT EXISTS (SELECT 1 FROM provenance_snapshots s
            WHERE s.chain = provenance_receipts.chain AND s.head = provenance_receipts.snapshot);
END;
CREATE INDEX IF NOT EXISTS provenance_path_chain ON provenance_receipts(path, chain);
-- An old incarnation can leave a higher-generation lexical projection until purge finishes.
-- Remove that exact obstacle when reserving the current snapshot, before its ordinary upsert.
CREATE TRIGGER IF NOT EXISTS provenance_start_file AFTER INSERT ON provenance_coverage BEGIN
    DELETE FROM files WHERE path = NEW.path AND generation >= NEW.generation AND revision <> NEW.head;
END;
CREATE TRIGGER IF NOT EXISTS provenance_release_chain AFTER UPDATE OF chain ON provenance_coverage
WHEN OLD.chain <> NEW.chain BEGIN
    DELETE FROM files WHERE path = NEW.path AND generation >= NEW.generation AND revision <> NEW.head;
    DELETE FROM provenance_receipts WHERE path = OLD.path AND chain = OLD.chain;
    DELETE FROM provenance_snapshots WHERE chain = OLD.chain;
END;
CREATE TRIGGER IF NOT EXISTS provenance_purge AFTER DELETE ON provenance_coverage BEGIN
    DELETE FROM provenance_receipts WHERE path = OLD.path AND chain = OLD.chain;
    DELETE FROM provenance_snapshots WHERE chain = OLD.chain;
END;
