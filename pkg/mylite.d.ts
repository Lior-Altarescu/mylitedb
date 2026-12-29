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
