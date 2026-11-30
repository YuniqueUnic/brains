import { vaultReferenceIndex } from "../../../../../sdk/planner/index";

export type Reference =
  | { kind: "vault"; path: string; fragment: string }
  | { kind: "external"; url: string }
  | { kind: "anchor"; fragment: string }
  | { kind: "missing"; target: string };

export const referenceStem = (path: string) =>
  path.replace(/\.[a-z0-9]+$/i, "");

const indexes = new WeakMap<readonly { path: string }[], ReturnType<typeof vaultReferenceIndex>>();

/** Browser-safe URI handling and the same internal resolver as planning and deletion. */
export function resolveReference(target: string, files: readonly { path: string }[], source = ""): Reference {
  const raw = target.trim().replace(/^<|>$/g, "");
  if (/^(https?:|mailto:)/i.test(raw)) return { kind: "external", url: raw };
  if (raw.startsWith("#")) return { kind: "anchor", fragment: raw };
  let index = indexes.get(files);
  if (!index) {
    index = vaultReferenceIndex(files.map(file => file.path));
    indexes.set(files, index);
  }
  const path = index.resolve(source, raw);
  const hash = raw.indexOf("#");
  return path ? { kind: "vault", path, fragment: hash < 0 ? "" : raw.slice(hash) } : { kind: "missing", target };
}
