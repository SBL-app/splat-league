import { index, route, type RouteConfig } from "@react-router/dev/routes";

export default [
  index("routes/home.tsx"),
  route("divisions/:divisionId", "routes/division.tsx"),
  route("admin", "routes/admin.tsx"),
  route("auth/discord", "routes/auth.discord.tsx"),
  route("auth/discord/callback", "routes/auth.discord.callback.tsx"),
  route("auth/logout", "routes/auth.logout.tsx"),
  route("healthz", "routes/healthz.tsx"),
] satisfies RouteConfig;
