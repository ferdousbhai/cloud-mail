// Vite's import.meta.glob (src/migrations.ts), which the build replaces with the files it names.
interface ImportMeta {
  glob(pattern: string, options: { query: "?raw"; import: "default"; eager: true }): Record<string, string>;
}
