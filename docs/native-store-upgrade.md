# Upgrade a native store to format v2

Stop every CLI or server writing the old data directory. Keep a cold copy of that directory and the previous binary. Run the new CLI on the filesystem where v1 could read its original filenames.

```sh
bsx store migrate --from /path/to/old-data --to /path/to/new-data
```

Use the directory containing `vaults/` as the source. The destination must be absent or empty. Migration takes a read-only source lock when the original lock file exists. Keep writers stopped even when migrating a backup without that file.

The command verifies every current path, tombstone, generation, reachable revision, content checksum and copy origin. It rebuilds each vault index. A source revision may still be reachable after its path was purged. Migration keeps the immutable revision and leaves the purged path absent. If v1 already lost source objects, the command lists their paths and revisions. Use `--accept-missing-provenance` only after reviewing those losses. Content corruption or a broken current history stops the upgrade.

A warning showing two spellings means that the v1 HEAD's physical filename differs from its recorded logical path. The new store keeps the recorded spelling. Histories that v1 previously overwrote can only be recovered from an earlier backup.

The final output gives counts and identifies each copied instance credential or semantic configuration file. The destination receives the same protection as a new native vault. On Unix the files have mode 0600. On Windows they inherit access permissions from the destination directory, so choose a parent directory with the intended access permissions before migrating. Once all vaults are verified, change the local profile's `data_dir` or the server's `--data-dir` to the destination and restart. Keep the old directory for rollback. Switching back to it returns to the state at cutover.

The isolated `legacy_v1` reader is supported for one minor release cycle after v2 ships and will be removed by 1.0. For transfers between R2 and native storage, use a portable archive. Native and R2 raw backups each require their own storage format.
