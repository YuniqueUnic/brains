# Upgrade a native store to format v2

Stop every CLI and server writing the v1 data directory. Keep a cold backup and the old binary. Run the new CLI on a filesystem that can read the original v1 filenames. Use the source directory containing `vaults/`. The destination must be absent and its parent must already exist.

```sh
bsx store migrate --from /path/to/old-data --to /path/to/new-data --json > migration-report.json
```

Save the report outside both stores. Omitting `--json` prints a human-readable inventory. Migration takes a read-only lock when the source has a runtime lock file. For cold copies without a lock file, it compares every source entry’s spelling, size and modification time and hashes all HEAD files before and after migration. Keep writers stopped until the command exits.

## What the report covers

Each vault reports its live and trashed histories, immutable revisions reached through copy or restore provenance, and any remaining orphan revisions. Migration verifies and preserves all three groups. A purged path remains absent. A filename that differs from the spelling in its v1 HEAD appears in a warning with both names. The v2 HEAD uses the recorded logical path. Old revisions that survive an overwritten v1 HEAD remain accessible by revision. Recovering a completely missing HEAD or immutable object requires an earlier backup.

Every physical blob is copied and checked. When a v1 write left a blob without revision metadata, migration streams the bytes on both sides and records the original key, byte length and SHA-256 in the report. Zero-length HEAD files are reported by spelling as vacancies. Unknown files are listed for inspection and stay in the source. Damaged current histories, checksum mismatches, duplicate HEAD claims and symlinks stop migration. If the report identifies missing historical provenance, review the listed losses before retrying with `--accept-missing-provenance`.

The command rebuilds the ordinary index and copies the instance credentials and configured vaults’ semantic settings and usage ledger. Unix credential and configuration files have mode 0600. Windows inherits permissions from the destination directory, so choose a parent directory with the intended access controls. Derived semantic vectors are excluded. A migrated semantic configuration remains paused across startup, writes, searches and ordinary maintenance. Run `bsx reindex --all-pages` when ready to rebuild semantic vectors. That explicit operation can incur provider charges.

## Cutover and rollback

Once verification succeeds, point the local profile’s `data_dir` or the server’s `--data-dir` at the new directory and restart. Keep the old directory for rollback. Switching back returns to the state at cutover. Migration publishes the verified destination with one create-only rename. A failure cleans up its private staging directory. A hard kill can leave a `.brains-migrate-*` directory under the destination’s parent. After confirming that the migration process has stopped, remove only its abandoned staging directory and rerun with an absent destination.

The isolated `legacy_v1` reader is supported for one minor release cycle after v2 ships and will be removed by 1.0. For transfers between R2 and native storage, use a portable archive. Native and R2 raw backups each require their own storage format.

## Pulling a case-only move into a checkout

When the stored spelling changes, `bsx pull DIR` verifies the copy and trash receipts and checks the local files before renaming them. A local edit, untracked file or empty untracked directory inside a folder being renamed is identified before the journal is written. Stash that work or publish it first. A clean file or folder already using the new spelling is accepted. If two live store paths have colliding spellings, rename one in the store or use a portable archive.

If a pull is interrupted, `bsx status DIR` shows pending work and its temporary path. Run `bsx pull DIR` to finish or `bsx pull --abandon-case-move DIR` to restore the original spelling offline. Both preserve local edits acquired after the journal was written. Once the spelling is settled, ordinary pull resolves later remote versions and push can publish local edits. If another file occupies a required spelling, move the named occupant aside and rerun the indicated command. The journal and tracked temporary entry remain available until recovery succeeds.
