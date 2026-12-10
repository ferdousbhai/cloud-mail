import { handleApi } from "./api";
import { migrated } from "./migrate";
import { error, isWebRequest } from "./util";

export { Watchers } from "./watchers";

export default {
  async fetch(req, env, ctx): Promise<Response> {
    try {
      const full = withWatchers(env, ctx);
      await migrated(full);
      // A Worker without an admin yet (deployed by the Deploy to Cloudflare button) sets itself up at /setup.
      if (!env.API_TOKEN) {
        const { handleFirstRun } = await import("./firstrun");
        const firstRun = await handleFirstRun(req, full, ctx);
        if (firstRun) return firstRun;
      }
      // The web client's host answers nothing but its sign-in page until someone signs in (web.ts, signin.ts).
      if (isWebRequest(req, env)) {
        const { handleWeb } = await import("./web");
        return await handleWeb(req, full, ctx);
      }
      return await handleApi(req, full, ctx);
    } catch (err) {
      console.error("api error", err);
      return error("internal error", 500);
    }
  },

  async email(message, env, ctx): Promise<void> {
    const full = withWatchers(env, ctx);
    // Loaded on demand so HTTP requests never initialize tldts's public-suffix trie at cold start.
    const [{ handleEmail }] = await Promise.all([import("./ingest"), migrated(full)]);
    await handleEmail(message, full);
  },
} satisfies ExportedHandler<Env>;

/**
 * The worker's bindings and its own Watchers namespace, which the runtime gives as ctx.exports rather than a binding.
 * The generated types can't tell that this export is a Durable Object namespace (cloudflare.config.ts names the
 * entrypoint by path, so they don't see this module's classes), hence the cast; at run time it is one.
 */
function withWatchers(env: Env, ctx: ExecutionContext): Env {
  return { ...env, WATCHERS: ctx.exports.Watchers as unknown as Env["WATCHERS"] };
}
