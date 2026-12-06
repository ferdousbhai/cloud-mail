/**
 * The D1 migrations, bundled into the Worker as text (Vite's import.meta.glob, at build time): file name → SQL.
 * Its own module so that tests, run by Bun, which has no import.meta.glob, can stand in for it (test/runtime.ts).
 */
export const MIGRATIONS: Record<string, string> = import.meta.glob("../migrations/*.sql", { query: "?raw", import: "default", eager: true });
