import { handleApi } from "./api";
import { handleEmail } from "./ingest";
import { error } from "./util";
import { handleWeb, isWebRequest } from "./web";

export { Watchers } from "./watchers";

export default {
  async fetch(req, env, ctx): Promise<Response> {
    try {
      const full = withWatchers(env, ctx);
      // The web client's host answers nothing without a Cloudflare Access sign-in (web.ts).
      if (isWebRequest(req, env)) return await handleWeb(req, full, ctx);
      return await handleApi(req, full, ctx);
    } catch (err) {
      console.error("api error", err);
      return error("internal error", 500);
    }
  },

  async email(message, env, ctx): Promise<void> {
    await handleEmail(message, withWatchers(env, ctx));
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
