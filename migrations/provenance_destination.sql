-- Try only the requested transfer within each caller-readable path range.
-- Three distinct roots are enough to detect a result larger than the proof budget.
SELECT DISTINCT c.path, c.revision
FROM json_each(?6) scope
CROSS JOIN provenance_receipts c
JOIN provenance_coverage target ON target.path = c.path AND target.chain = c.chain AND target.root = c.revision
WHERE c.kind = 'copy' AND c.source_path = ?1 AND c.source_revision = ?2 AND c.operation = ?3
  AND c.path >= (scope.value ->> '$.lower') AND c.path < COALESCE(scope.value ->> '$.upper', X'ff')
  AND EXISTS (SELECT 1 FROM provenance_snapshots s WHERE s.chain = c.chain AND s.head = c.snapshot)
  AND EXISTS (SELECT 1 FROM provenance_receipts AS t INDEXED BY provenance_trash
              WHERE t.chain = ?4 AND t.kind = 'trash' AND t.source_path = ?1
                AND t.source_revision = ?2 AND t.operation = ?3 AND t.generation <= ?5
                AND EXISTS (SELECT 1 FROM provenance_snapshots s WHERE s.chain = t.chain AND s.head = t.snapshot))
LIMIT 3;
