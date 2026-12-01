import application from "../../apps/worker/build/worker/shim.mjs";
import dated from "./dated-api/build/worker/shim.mjs";

export default {
  fetch(request, env, ctx) {
    const path = new URL(request.url).pathname;
    if (path.startsWith("/api/v1/date/")) return new dated(ctx, env).fetch(request);
    if (!path.startsWith("/api") && path !== "/healthz") return env.ASSETS.fetch(request);
    return new application(ctx, env).fetch(request);
  },
};
