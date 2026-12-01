/* tslint:disable */
/* eslint-disable */

export class CopyHistory {
    free(): void;
    [Symbol.dispose](): void;
    accept(revision: string): void;
    fork(): CopyHistory;
    constructor(root: string);
    next(): string;
}

/**
 * A file-list snapshot shared by every link rendered in a Markdown surface.
 */
export class VaultReferences {
    free(): void;
    [Symbol.dispose](): void;
    constructor(paths: string);
    resolve(source: string, target: string): string | undefined;
}

export function apply_rewrite(rewrite: string, text: string): string;

export function candidate_queries(targets: string, mentions: string): string;

export function check_move_spellings(paths: string, moves: string): void;

export function heading_ids(markdown: string): string[];

export function next_inverse_transfer(source: string, target: string): string;

export function next_inverse_write(op: string, write: string, head: string): string;

export function next_move(operation: string, step: string, source: string, target: string): string;

export function next_rewrite(operation: string, rewrite: string, moved: string, target: string): string;

export function plan_refactor(request: string, snapshots: string): string;

export function rewrite_dependencies(plan: string, rewrite: string, source: string): string;

export function verify_move_links(files: string, moves: string, documents: string): string;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_copyhistory_free: (a: number, b: number) => void;
    readonly __wbg_vaultreferences_free: (a: number, b: number) => void;
    readonly apply_rewrite: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly candidate_queries: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly check_move_spellings: (a: number, b: number, c: number, d: number) => [number, number];
    readonly copyhistory_accept: (a: number, b: number, c: number) => [number, number];
    readonly copyhistory_fork: (a: number) => number;
    readonly copyhistory_new: (a: number, b: number) => [number, number, number];
    readonly copyhistory_next: (a: number) => [number, number, number, number];
    readonly heading_ids: (a: number, b: number) => [number, number];
    readonly next_inverse_transfer: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly next_inverse_write: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly next_move: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number, number];
    readonly next_rewrite: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number, number];
    readonly plan_refactor: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly rewrite_dependencies: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly vaultreferences_new: (a: number, b: number) => [number, number, number];
    readonly vaultreferences_resolve: (a: number, b: number, c: number, d: number, e: number) => [number, number];
    readonly verify_move_links: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __externref_drop_slice: (a: number, b: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
