import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { brains as sdk } from './sdk/brains.client.ts';
import { API_VERSION, API_VERSION_HEADER } from './sdk/api-version.ts';
import { models } from './sdk/brains.iface.zod.ts';
import { BadRequest, Conflict, Forbidden, Gone, HeadBadRequest, HeadGone, HeadNotFound, INVALID_API_VERSION, NotFound, NotModified, PreconditionFailed, RETIRED_API_VERSION, UnprocessableEntity } from './sdk/brains.errors.ts';
import type { FetchLike } from 'xidl-typescript-client';

const origin = process.env.BRAINS_TEST_ORIGIN!;
const token = process.env.BRAINS_TEST_TOKEN!;
assert(origin && token, 'run with tests/http-sdk/run.sh');
const api = `${origin}/api/v1`;
const authorization = `Bearer ${token}`;
const pinnedFetch: FetchLike = async (url, init) => {
  assert.equal(new Headers(init?.headers).get(API_VERSION_HEADER), API_VERSION);
  const response = await fetch(url, init);
  assert.equal(response.headers.get(API_VERSION_HEADER), API_VERSION);
  assert(response.headers.get('Vary')?.toLowerCase().split(',').map(s => s.trim()).includes(API_VERSION_HEADER.toLowerCase()));
  return response;
};
const files = new sdk.FilesClient(api, { fetch: pinnedFetch, headers: { Authorization: authorization } });
const bytes = (text: string) => new TextEncoder().encode(text);
const digest = (body: Uint8Array) => createHash('sha256').update(body).digest('hex');
const path = 'ts-sdk/a.md';
const original = bytes('# hello');

// Given an external client, byte uploads keep their media type and digest.
const created = await files.put_file(path, undefined, '*', undefined,
  digest(original), true, 'text/markdown', original);
assert.equal(created.return.created, true);
const revision1 = created.return.revision;
const etag1 = created.etag;
assert.equal(etag1, `"${revision1}"`);
assert(etag1);
const meta = await files.get_file(path, 'meta', undefined);
assert(meta.kind === 'Json');
assert(models.brains.EntrySchema.safeParse(meta.value).success);
assert.equal(meta.value.revision, revision1);
assert.equal(meta.value.sha256, digest(original));
assert.equal(meta.etag, etag1);
assert.equal(meta.media_type, undefined);
const raw = await files.get_file(path, undefined, undefined);
assert(raw.kind === 'OctetStream');
assert.deepEqual(raw.value, original);
assert.equal(raw.media_type, 'text/markdown');
assert.equal(raw.etag, etag1);
await assert.rejects(files.get_file(path, undefined, etag1),
  error => error instanceof NotModified && error.etag === etag1);

// HEAD is a separate metadata operation with no body and typed error headers.
const head = await files.head_file(path);
assert.equal(head.etag, etag1);
assert.equal(head.generation, 1);
assert.equal(head.state, 'live');
const headWire = await fetch(`${api}/file?path=${encodeURIComponent(path)}`,
  { method: 'HEAD', headers: { Authorization: authorization } });
assert.equal(headWire.status, 200);
assert.equal(headWire.headers.get('ETag'), etag1);
assert.equal((await headWire.arrayBuffer()).byteLength, 0);
await assert.rejects(files.head_file('ts-sdk/missing.md'),
  error => error instanceof HeadNotFound && error.code === 'NOT_FOUND');

// When previewing a patch, the result is complete and the stored head is unchanged.
const patch = (dry_run: boolean) => ({
  edits: [{ old_text: 'hello', new_text: 'hello v2', expected_matches: 1 }], dry_run,
});
const preview = await files.patch_file(path, etag1, undefined, patch(true));
assert.equal(preview.return.base_revision, revision1);
assert.equal(preview.return.committed, undefined);
assert.equal(preview.etag, undefined);
assert.match(preview.return.diff, /\+# hello v2/);
const unchanged = await files.get_file(path, undefined, undefined);
assert(unchanged.kind === 'OctetStream');
assert.deepEqual(unchanged.value, original);
assert.equal(unchanged.etag, etag1);
const committed = await files.patch_file(path, etag1, undefined, patch(false));
assert(committed.return.committed);
const revision2 = committed.return.committed.revision;
const etag2 = committed.etag;
assert.notEqual(revision2, revision1);
assert.equal(etag2, `"${revision2}"`);
assert(etag2);
const afterCommit = await files.get_file(path, undefined, undefined);
assert(afterCommit.kind === 'OctetStream');
assert.deepEqual(afterCommit.value, bytes('# hello v2'));
assert.equal(afterCommit.etag, etag2);
await assert.rejects(files.patch_file(path, etag1, undefined, patch(false)),
  error => error instanceof PreconditionFailed && error.etag === etag2
    && error.error.current_revision === revision2);

// Comparing revisions requires both endpoints; missing to is not an empty diff.
const difference = await files.diff(path, revision1, revision2);
assert.match(difference.diff, /\+# hello v2/);
const missingTo = await fetch(`${api}/diff?path=${encodeURIComponent(path)}&from=${revision1}`,
  { headers: { Authorization: authorization } });
assert.equal(missingTo.status, 400);

// History, restore and trash compose with the same conditional-write contract.
const history = await files.list_revisions(path, 10, undefined);
assert.equal(history.items[0].revision, revision2);
const old = await files.get_revision(path, revision1, undefined);
assert(old.kind === 'OctetStream');
assert.deepEqual(old.value, original);
assert.equal(old.etag, etag1);
assert.equal(old.media_type, 'text/markdown');
const oldMeta = await files.get_revision(path, revision1, 'meta');
assert(oldMeta.kind === 'Json');
assert.equal(oldMeta.value.revision, revision1);
assert.equal(oldMeta.value.path, path);
assert.equal(oldMeta.value.content?.sha256, digest(original));
assert.equal(oldMeta.etag, etag1);
assert.equal(oldMeta.media_type, undefined);
const restored = await files.restore(etag2, undefined, { path, revision: revision1 });
assert.notEqual(restored.return.revision, revision1);
assert.notEqual(restored.return.revision, revision2);
const restoredRaw = await files.get_file(path, undefined, undefined);
assert(restoredRaw.kind === 'OctetStream');
assert.deepEqual(restoredRaw.value, original);
// Copy and move preserve bytes while giving each destination its own revision.
const copied = await files.copy({ source: path, target: 'ts-sdk/copied.md',
  expected_source_revision: restored.return.revision, operation_id: '11111111111111111111111111111111' });
assert(copied.copied && !copied.source_trashed && !copied.partial);
assert(copied.target_revision);
const moved = await files.move({ source: 'ts-sdk/copied.md', target: 'ts-sdk/moved.md',
  expected_source_revision: copied.target_revision, operation_id: '22222222222222222222222222222222' });
assert(moved.copied && moved.source_trashed && !moved.partial);
const movedRaw = await files.get_file('ts-sdk/moved.md', undefined, undefined);
assert(movedRaw.kind === 'OctetStream');
assert.deepEqual(movedRaw.value, original);
assert.equal(movedRaw.etag, `"${moved.target_revision}"`);
await assert.rejects(files.get_file('ts-sdk/copied.md', undefined, undefined), Gone);

// Invalid text destinations report a typed 422 before changing either path.
const binaryPath = 'ts-sdk/source.bin';
const binaryBody = new Uint8Array([0xff]);
const binary = await files.put_file(binaryPath, undefined, '*', undefined,
  digest(binaryBody), undefined, 'application/octet-stream', binaryBody);
for (const [index, transfer] of ['copy', 'move'].entries()) {
  const target = `ts-sdk/invalid-${transfer}.md`;
  const body = { source: binaryPath, target,
    expected_source_revision: binary.return.revision,
    operation_id: String(index + 3).repeat(32) };
  await assert.rejects(transfer === 'copy' ? files.copy(body) : files.move(body),
    error => error instanceof UnprocessableEntity && error.status === 422
      && error.error.code === 'INVALID_FORMAT');
  const source = await files.get_file(binaryPath, undefined, undefined);
  assert(source.kind === 'OctetStream');
  assert.deepEqual(source.value, binaryBody);
  assert.equal(source.etag, binary.etag);
  await assert.rejects(files.get_file(target, undefined, undefined), NotFound);
}
const trashed = await files.delete_file(path, restored.etag, undefined);
assert.equal(trashed.etag, `"${trashed.return.revision}"`);
await assert.rejects(files.get_file(path, undefined, undefined),
  error => error instanceof Gone && error.error.code === 'TRASHED' && error.etag === trashed.etag);

await assert.rejects(files.head_file(path),
  error => error instanceof HeadGone && error.code === 'TRASHED' && error.etag === trashed.etag);

// Archive HTTP optionals must parse without turning missing values into null
// or strings. Storage/portable archives keep the domain record's own encoding.
const archives = new sdk.ArchivesClient(api, { fetch: pinnedFetch, headers: { Authorization: authorization } });
const firstRecord = await archives.archive_revision(path, revision1);
assert.equal(firstRecord.parent, undefined);
assert.equal(firstRecord.content?.executable, true);
const secondRecord = await archives.archive_revision(path, revision2);
assert.equal(secondRecord.content?.executable, true, 'PATCH preserves executable');
const tombstone = await archives.archive_revision(path, trashed.return.revision);
assert.equal(tombstone.content, undefined);
assert.equal(tombstone.parent, restored.return.revision);
const archiveWire = await fetch(`${api}/maintenance/archive/revision?path=${encodeURIComponent(path)}&revision=${revision1}`,
  { headers: { Authorization: authorization } }).then(response => response.json());
assert(!Object.hasOwn(archiveWire, 'parent'));
assert.equal((await archives.import_archive_revision(firstRecord)).revision, revision1);

// Permanent removal has its own contract; soft deletion keeps its MutationResult.
await assert.rejects(files.purge_file('ts-sdk/moved.md', movedRaw.etag, undefined),
  error => error instanceof Conflict && error.error.code === 'PURGE_REQUIRES_TRASHED');
await assert.rejects(files.purge_file(path, etag1, undefined),
  error => error instanceof PreconditionFailed && error.etag === trashed.etag);
const purged = await files.purge_file(path, trashed.etag, undefined);
assert.equal(purged.purged, true);
assert.equal(purged.path, path);
await assert.rejects(files.get_file(path, undefined, undefined), NotFound);
const afterPurge = await files.list_files({ source: 'store', prefix: path, limit: 100, include_deleted: true });
assert(!afterPurge.items.some(item => item.path === path));

// Replay an archive into the now-empty path: blobs precede HEAD; skipped
// generations fail, and retrying the exact same record/blob/head is harmless.
await assert.rejects(archives.import_archive_head(path, revision2), PreconditionFailed);
assert.equal((await archives.import_archive_blob(path, revision1, original)).stored, true);
const published = await archives.import_archive_head(path, revision1);
assert.equal(published.head.generation, 1);
assert.equal(published.index_state, 'pending');
assert.equal((await archives.import_archive_head(path, revision1)).head.revision, revision1);
assert.equal((await archives.import_archive_revision(secondRecord)).revision, revision2);
await assert.rejects(archives.import_archive_blob(path, revision2, bytes('wrong')), UnprocessableEntity);
await archives.import_archive_blob(path, revision2, bytes('# hello v2'));
assert.equal((await archives.import_archive_head(path, revision2)).head.generation, 2);
const replayed = await files.get_file(path, undefined, undefined);
assert(replayed.kind === 'OctetStream');
assert.deepEqual(replayed.value, bytes('# hello v2'));

// Explicit executable=false clears the flag; omitted writes preserve it.
const executablePath = 'ts-sdk/executable.md';
const executable = await files.put_file(executablePath, undefined, '*', undefined,
  undefined, true, 'text/markdown', original);
const preserved = await files.put_file(executablePath, executable.etag, undefined, undefined,
  undefined, undefined, 'text/markdown', original);
assert.equal((await archives.archive_revision(executablePath, preserved.return.revision)).content?.executable, true);
const cleared = await files.put_file(executablePath, preserved.etag, undefined, undefined,
  undefined, false, 'text/markdown', original);
assert.equal((await archives.archive_revision(executablePath, cleared.return.revision)).content?.executable, false);

// Path-ordered cursors treat a literal | as part of the path, not a timestamp.
for (const pipePath of ['ts-sdk/pipe/a|b.md', 'ts-sdk/pipe/c.md']) {
  await files.put_file(pipePath, undefined, '*', undefined, undefined, undefined, 'text/markdown', original);
}
const pipePage = await files.list_files({ source: 'index', prefix: 'ts-sdk/pipe/', limit: 1, sort: 'path' });
assert.equal(pipePage.items[0].path, 'ts-sdk/pipe/a|b.md');
assert(pipePage.next_cursor);
const pipeNext = await files.list_files({ source: 'index', prefix: 'ts-sdk/pipe/', limit: 1, cursor: pipePage.next_cursor, sort: 'path' });
assert.equal(pipeNext.items[0].path, 'ts-sdk/pipe/c.md');

// A cookie-authenticated mutation requires Origin and the session's CSRF token.
const login = await new sdk.SessionsClient(api, { fetch: pinnedFetch, headers: { Origin: origin } }).login(authorization);
const caps = await files.capabilities();
assert.match(caps.build_version, /^\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)? \(git (?:[0-9a-f]{7,12}|unknown)(?:-dirty)?\)$/);
assert.equal(login.set_cookie?.includes('; Secure'), caps.runtime !== 'local-rust');
const cookie = login.set_cookie?.split(';')[0];
const csrf = login.return.csrf_token;
assert(cookie);
assert(cookie.startsWith('brains_session='));
assert(csrf);
assert(login.set_cookie?.includes('HttpOnly'));
const current = await new sdk.SessionsClient(api, { fetch: pinnedFetch, headers: { Cookie: cookie } }).current();
assert.equal(current.actor, login.return.actor);
assert.equal(current.csrf_token, csrf);
const noCsrfFiles = new sdk.FilesClient(api, { fetch: pinnedFetch, headers: { Cookie: cookie, Origin: origin } });
const cookieBody = bytes('cookie write');
await assert.rejects(noCsrfFiles.put_file('ts-sdk/cookie.md', undefined, '*', undefined,
  digest(cookieBody), undefined, 'text/markdown', cookieBody),
  error => error instanceof Forbidden && error.status === 403);
const cookieHeaders = { Cookie: cookie, Origin: origin, 'X-CSRF-Token': csrf };
const cookieFiles = new sdk.FilesClient(api, { fetch: pinnedFetch, headers: cookieHeaders });
const cookieCreated = await cookieFiles.put_file('ts-sdk/cookie.md', undefined, '*', undefined,
  digest(cookieBody), undefined, 'text/markdown', cookieBody);
assert.equal(cookieCreated.return.created, true);
const logout = await new sdk.SessionsClient(api, { fetch: pinnedFetch, headers: cookieHeaders }).logout();
assert.equal(logout.return.ok, true);
assert(logout.set_cookie?.includes('Max-Age=0'));
if (process.env.BRAINS_DATED_FIXTURE) {
  for (const date of ['unknown', process.env.BRAINS_TEST_RETIRED_DATE!]) {
    const invalid = date === 'unknown';
    const code = invalid ? INVALID_API_VERSION : RETIRED_API_VERSION;
    const rejectedFetch: FetchLike = async (_url, init) => {
      const headers = new Headers(init?.headers);
      assert.equal(headers.get(API_VERSION_HEADER), API_VERSION);
      headers.set(API_VERSION_HEADER, date);
      const result = await fetch(process.env.BRAINS_DATED_FIXTURE + '/api/v1/date/notes', { ...init, headers });
      assert.equal(result.headers.get(API_VERSION_HEADER), null);
      return result;
    };
    const rejectedFiles = new sdk.FilesClient(api, { fetch: rejectedFetch });
    const rejectedSessions = new sdk.SessionsClient(api, { fetch: rejectedFetch });
    const bodyError = (error: unknown) => error instanceof (invalid ? BadRequest : Gone)
      && error.error.code === code && Boolean(error.error.request_id);
    await assert.rejects(rejectedFiles.capabilities(), bodyError);
    await assert.rejects(rejectedSessions.current(), bodyError);
    await assert.rejects(rejectedFiles.head_file('example.md'), error =>
      error instanceof (invalid ? HeadBadRequest : HeadGone) && error.code === code);
  }
  console.log('PASS generated TypeScript SDK: typed 400/410 and bodyless HEAD from the dated fixture');
}
console.log('PASS generated TypeScript SDK: upload/read/preview/commit/history/copy/move/422-without-mutation/restore/trash/purge/archive-replay/executable/pipe-cursor/session/CSRF');
