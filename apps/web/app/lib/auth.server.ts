import { organizationByGuildId, upsertDiscordUser, userById, type Db } from "@splat-league/db";
import { Discord, generateCodeVerifier, generateState } from "arctic";
import { redirect } from "react-router";
import { getDb } from "./db.server";
import { getEnv, type Env } from "./env.server";
import { rolesAreFresh, rolesFromMember, safeReturnTo } from "./roles";
import { getSessions, type Sessions } from "./session.server";

const DISCORD_API = "https://discord.com/api/v10";
const SCOPES = ["identify", "guilds.members.read"];

export type AuthContext = { db: Db; env: Env; sessions: Sessions };
type OAuthState = { state: string; codeVerifier: string; returnTo: string | null; promptNone: boolean };

const text = (body: string, status: number) => new Response(body, { status, headers: { "Content-Type": "text/plain; charset=utf-8" } });
const loginPath = (returnTo: string, promptNone = false) =>
  `/auth/discord?${promptNone ? "prompt=none&" : ""}returnTo=${encodeURIComponent(returnTo)}`;
const currentPath = (request: Request) => {
  const url = new URL(request.url);
  return url.pathname + url.search;
};

export function createAuth(ctx: AuthContext) {
  const { db, env, sessions } = ctx;
  const discord = () => new Discord(env.DISCORD_CLIENT_ID, env.DISCORD_CLIENT_SECRET, env.DISCORD_REDIRECT_URI);

  /** L'organisation courante ; sinon erreur 500 explicite (pas de création automatique). */
  async function currentOrganization() {
    const org = await organizationByGuildId(db, env.DISCORD_GUILD_ID);
    if (!org) throw text("organisation introuvable pour DISCORD_GUILD_ID", 500);
    return org;
  }

  async function getUser(request: Request) {
    const session = await sessions.storage.getSession(request.headers.get("Cookie"));
    const userId = session.get("userId");
    if (!userId) return null;
    const user = await userById(db, userId);
    if (!user) return null;
    return {
      id: user.id,
      discordUsername: user.discordUsername,
      roles: session.get("roles") ?? { admin: false, staff: false },
      rolesCheckedAt: session.get("rolesCheckedAt") ?? 0,
    };
  }
  type User = NonNullable<Awaited<ReturnType<typeof getUser>>>;

  async function requireUser(request: Request): Promise<User> {
    const user = await getUser(request);
    if (!user) throw redirect(loginPath(currentPath(request)));
    return user;
  }

  async function requireRole(request: Request, role: "staff" | "admin"): Promise<User> {
    const user = await requireUser(request);
    // Rôles trop anciens : on les relit sans interaction auprès de Discord.
    if (!rolesAreFresh(user.rolesCheckedAt)) throw redirect(loginPath(currentPath(request), true));
    if (!user.roles[role]) throw text("Accès refusé", 403);
    return user;
  }

  /** GET /auth/discord */
  async function start(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const oauth: OAuthState = {
      state: generateState(),
      codeVerifier: generateCodeVerifier(),
      returnTo: safeReturnTo(url.searchParams.get("returnTo")),
      promptNone: url.searchParams.get("prompt") === "none",
    };
    const target = discord().createAuthorizationURL(oauth.state, oauth.codeVerifier, SCOPES);
    if (oauth.promptNone) target.searchParams.set("prompt", "none");
    return redirect(target.toString(), { headers: { "Set-Cookie": await sessions.oauthCookie.serialize(oauth) } });
  }

  async function discordGet(path: string, accessToken: string) {
    return fetch(`${DISCORD_API}${path}`, { headers: { Authorization: `Bearer ${accessToken}` } });
  }

  /** GET /auth/discord/callback */
  async function callback(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const oauth = (await sessions.oauthCookie.parse(request.headers.get("Cookie"))) as OAuthState | null;
    const clearOauth = await sessions.oauthCookie.serialize("", { maxAge: 0 });
    const state = url.searchParams.get("state");
    if (!oauth || !state || state !== oauth.state) return text("État OAuth invalide", 400);

    const error = url.searchParams.get("error");
    if (error) {
      // Relecture silencieuse refusée par Discord : on bascule sur le flux interactif.
      const target = oauth.promptNone && oauth.returnTo ? loginPath(oauth.returnTo) : "/";
      return redirect(target, { headers: { "Set-Cookie": clearOauth } });
    }
    const code = url.searchParams.get("code");
    if (!code) return text("Code OAuth manquant", 400);

    let accessToken: string;
    try {
      accessToken = (await discord().validateAuthorizationCode(code, oauth.codeVerifier)).accessToken();
    } catch {
      return text("Échange du code Discord refusé", 400);
    }

    // Le jeton ne sert que pendant ce callback : il n'est ni stocké en base ni en session.
    const meRes = await discordGet("/users/@me", accessToken);
    if (!meRes.ok) throw text("Lecture du profil Discord impossible", 502);
    const me = (await meRes.json()) as { id: string; username: string };
    const memberRes = await discordGet(`/users/@me/guilds/${env.DISCORD_GUILD_ID}/member`, accessToken);
    if (memberRes.status !== 404 && !memberRes.ok) throw text("Lecture du membre Discord impossible", 502);
    const member = memberRes.status === 404 ? null : ((await memberRes.json()) as { roles: string[] });

    const org = await currentOrganization();
    const user = await upsertDiscordUser(db, { discordId: me.id, discordUsername: me.username });
    const session = await sessions.storage.getSession();
    session.set("userId", user.id);
    session.set("roles", rolesFromMember(member?.roles ?? null, org));
    session.set("rolesCheckedAt", Date.now());

    const headers = new Headers();
    headers.append("Set-Cookie", await sessions.storage.commitSession(session));
    headers.append("Set-Cookie", clearOauth);
    return redirect(oauth.returnTo ?? "/", { headers });
  }

  /** POST /auth/logout */
  async function logout(request: Request): Promise<Response> {
    const session = await sessions.storage.getSession(request.headers.get("Cookie"));
    return redirect("/", { headers: { "Set-Cookie": await sessions.storage.destroySession(session) } });
  }

  return { currentOrganization, getUser, requireUser, requireStaff: (r: Request) => requireRole(r, "staff"), requireAdmin: (r: Request) => requireRole(r, "admin"), start, callback, logout };
}

/** Contexte de production (variables d'environnement, base, sessions), créé à la demande. */
const app = () => createAuth({ db: getDb(), env: getEnv(), sessions: getSessions() });
export const currentOrganization = () => app().currentOrganization();
export const getUser = (r: Request) => app().getUser(r);
export const requireUser = (r: Request) => app().requireUser(r);
export const requireStaff = (r: Request) => app().requireStaff(r);
export const requireAdmin = (r: Request) => app().requireAdmin(r);
export const startDiscordLogin = (r: Request) => app().start(r);
export const handleDiscordCallback = (r: Request) => app().callback(r);
export const handleLogout = (r: Request) => app().logout(r);
