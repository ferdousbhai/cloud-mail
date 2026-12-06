// The web client's files, bundled into the Worker as text (Vite's `?raw`; Bun reads them the same way in tests).
declare module "*?raw" {
  const text: string;
  export default text;
}
