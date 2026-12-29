/* tslint:disable */
/* eslint-disable */

export class Database {
    free(): void;
    [Symbol.dispose](): void;
    batch(sql: string, arrays: boolean): string;
    bound(id: number, params: string, arrays: boolean): string;
    static for_version(version: string): Database;
    fork(): Database;
    constructor();
    parameter_count(id: number): number;
    prepare(sql: string): number;
    release(id: number): void;
    reset(): void;
    run(sql: string, args: string, arrays: boolean): string;
    session(): Database;
}

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_database_free: (a: number, b: number) => void;
    readonly database_batch: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly database_bound: (a: number, b: number, c: number, d: number, e: number, f: number) => void;
    readonly database_for_version: (a: number, b: number, c: number) => void;
    readonly database_fork: (a: number) => number;
    readonly database_new: () => number;
    readonly database_parameter_count: (a: number, b: number, c: number) => void;
    readonly database_prepare: (a: number, b: number, c: number, d: number) => void;
    readonly database_release: (a: number, b: number, c: number) => void;
    readonly database_reset: (a: number) => void;
    readonly database_run: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
    readonly database_session: (a: number, b: number) => void;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
    readonly __wbindgen_export: (a: number, b: number) => number;
    readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_export3: (a: number, b: number, c: number) => void;
    readonly __wbindgen_export4: (a: number) => void;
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
