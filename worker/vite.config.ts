import { readFileSync } from "node:fs";
import { cloudflare } from "@cloudflare/vite-plugin";
import { defineConfig, minifySync, type Plugin } from "vite";

/** Minifies static web client files loaded via `?raw` at build time so the Worker ships compact assets. */
function minifyRawWebAssets(): Plugin {
  const minifyCss = (css: string): string =>
    css
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\s+/g, " ")
      .replace(/\s*([{}:;,>])\s*/g, (m, ch) => (ch === ":" ? (m.startsWith(" ") && !m.endsWith(" ") ? " :" : ":") : ch))
      .replace(/;}/g, "}")
      .trim();

  return {
    name: "minify-raw-web-assets",
    enforce: "pre",
    load(id) {
      if (!id.endsWith("?raw") || !id.includes("/web/")) return null;
      const file = id.slice(0, -4);
      let text = readFileSync(file, "utf8");
      if (file.endsWith(".js")) text = minifySync(file, text, { module: !file.endsWith("/sw.js") }).code;
      else if (file.endsWith(".css")) text = minifyCss(text);
      else if (file.endsWith(".html")) text = text.replace(/>\s+</g, "><").trim();
      else if (file.endsWith(".webmanifest")) text = JSON.stringify(JSON.parse(text));
      else return null;
      return `export default ${JSON.stringify(text)};`;
    },
  };
}

// `cf` builds the worker through Cloudflare's Vite plugin; cloudflare.config.ts holds its settings.
export default defineConfig({
  plugins: [minifyRawWebAssets(), cloudflare()],
  build: {
    minify: true,
    sourcemap: false,
    rolldownOptions: {
      // Avoids duplicating large string constants like tldts's 69 KB public-suffix table.
      optimization: { inlineConst: false },
    },
  },
});
