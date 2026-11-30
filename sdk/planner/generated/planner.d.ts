/* tslint:disable */
/* eslint-disable */

export class HeadingAnchors {
    free(): void;
    [Symbol.dispose](): void;
    add(text: string): string;
    constructor();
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

export function check_move_spellings(paths: string, moves: string): void;

export function next_move(operation: string, step: string, source: string, target: string): string;

export function next_rewrite(operation: string, rewrite: string, moved: string, target: string): string;

export function plan_refactor(request: string, snapshots: string): string;

export function rewrite_dependencies(plan: string, rewrite: string, source: string): string;

export function verify_move_links(files: string, moves: string, documents: string): string;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_headinganchors_free: (a: number, b: number) => void;
    readonly __wbg_vaultreferences_free: (a: number, b: number) => void;
    readonly apply_rewrite: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly check_move_spellings: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly headinganchors_add: (a: number, b: number, c: number, d: number) => void;
    readonly headinganchors_new: () => number;
    readonly next_move: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number) => void;
    readonly next_rewrite: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number) => void;
    readonly plan_refactor: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly rewrite_dependencies: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
    readonly vaultreferences_new: (a: number, b: number, c: number) => void;
    readonly vaultreferences_resolve: (a: number, b: number, c: number, d: number, e: number, f: number) => void;
    readonly verify_move_links: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
    readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
    readonly __wbindgen_export: (a: number, b: number) => number;
    readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_export3: (a: number, b: number, c: number) => void;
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
