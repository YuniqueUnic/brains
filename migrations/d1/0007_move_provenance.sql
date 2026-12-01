-- A watermark advances within one indexed chain. A rebuild of an uncovered
-- HEAD uses a fresh chain so a restored older archive can be indexed independently.
CREATE TABLE IF NOT EXISTS provenance_coverage (
    path TEXT NOT NULL,
    chain TEXT NOT NULL,
    head TEXT NOT NULL,
    generation INTEGER NOT NULL,
    root TEXT NOT NULL,
    PRIMARY KEY(path, chain)
);
CREATE INDEX IF NOT EXISTS provenance_head ON provenance_coverage(path, head, chain);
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
