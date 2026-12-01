-- Each JSON item is [generation, Copy | Trash] from an authoritative chain.
INSERT INTO provenance_receipts(revision, path, chain, snapshot, anchor, generation, kind, source_path, source_revision, operation)
SELECT COALESCE(value ->> '$[1].target_revision', value ->> '$[1].revision'),
       COALESCE(value ->> '$[1].target', value ->> '$[1].path'),
       ?1, ?4, ?5, value ->> '$[0]', value ->> '$[1].kind',
       COALESCE(value ->> '$[1].source', value ->> '$[1].path'),
       COALESCE(value ->> '$[1].source_revision', value ->> '$[1].parent_revision'),
       value ->> '$[1].operation'
FROM json_each(?2) WHERE EXISTS
    (SELECT 1 FROM provenance_coverage WHERE path = ?3 AND chain = ?1 AND head = ?5) ON CONFLICT(revision, chain, snapshot) DO NOTHING;
