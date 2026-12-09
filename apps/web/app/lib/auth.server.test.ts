import { createTestDb } from "@splat-league/db/test";
import { organizations, users } from "@splat-league/db";
import { afterEach, describe, expect, test, vi } from "vitest";
import { createAuth } from "./auth.server";
import { parseEnv } from "./env.server";
import { createSessions } from "./session.server";

const env = parseEnv({
  DATABASE_URL: "x", SESSION_SECRET: "test-secret", DISCORD_CLIENT_ID: "cid", DISCORD_CLIENT_SECRET: "csecret",
  DISCORD_REDIRECT_URI: "http://localhost:3000/auth/discord/callback", DISCORD_GUILD_ID: "guild1",
});
const sessions = createSessions({ secrets: env.SESSION_SECRET, secure: false });

async function setup(opts: { org?: boolean } = {}) {
  const db = await createTestDb();
  if (opts.org !== false) {
    await db.insert(organizations).values({ discordGuildId: "guild1", name: "Org", adminRoleId: "R_ADMIN", staffRoleId: "R_STAFF" });
  }
  return { db, auth: createAuth({ db, env, sessions }) };
}

const cookieOf = (res: Response) => res.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });

/** Démarre le flux et renvoie le cookie OAuth et le `state` envoyé à Discord. */
async function begin(auth: ReturnType<typeof createAuth>, query = "") {
  const res = await auth.start(new Request(`http://localhost/auth/discord${query}`));
  return { cookie: cookieOf(res), state: new URL(res.headers.get("Location")!).searchParams.get("state")!, res };
}

let fetchMock: ReturnType<typeof vi.fn>;
let requests: { url: string; init?: RequestInit }[];
/** Double de `fetch` : échange du code, profil, membre. */
function discordDouble(member: { roles: string[] } | "notmember") {
  requests = [];
  fetchMock = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input instanceof Request ? input.url : input);
    requests.push({ url, init });
    if (url.endsWith("/oauth2/token")) return json({ access_token: "ACCESS-TOKEN-DOUBLE", token_type: "Bearer", expires_in: 3600 });
    if (url.endsWith("/users/@me")) return json({ id: "d42", username: "alice" });
    if (url.endsWith("/users/@me/guilds/guild1/member")) return member === "notmember" ? json({}, 404) : json(member);
    throw new Error(`fetch inattendu : ${url}`);
  });
  vi.stubGlobal("fetch", fetchMock);
}
afterEach(() => vi.unstubAllGlobals());

const callbackReq = (qs: string, cookie: string) =>
  new Request(`http://localhost/auth/discord/callback?${qs}`, { headers: { Cookie: cookie } });

describe("start", () => {
  test("redirige vers Discord avec state, PKCE et scopes ; cookie signé HttpOnly", async () => {
    const { auth } = await setup();
    const { res } = await begin(auth);
    const loc = new URL(res.headers.get("Location")!);
    expect(loc.origin + loc.pathname).toBe("https://discord.com/oauth2/authorize");
    expect(loc.searchParams.get("code_challenge_method")).toBe("S256");
    expect(loc.searchParams.get("scope")).toBe("identify guilds.members.read");
    const set = res.headers.get("Set-Cookie")!;
    expect(set).toMatch(/HttpOnly/);
    expect(set).toMatch(/SameSite=Lax/);
    expect(set).toMatch(/Max-Age=600/);
  });
  test("prompt=none est transmis", async () => {
    const { auth } = await setup();
    const { res } = await begin(auth, "?prompt=none");
    expect(new URL(res.headers.get("Location")!).searchParams.get("prompt")).toBe("none");
  });
});

describe("callback", () => {
  test("state absent ou différent → 400", async () => {
    const { auth } = await setup();
    const { cookie } = await begin(auth);
    expect((await auth.callback(callbackReq("code=c", cookie))).status).toBe(400);
    expect((await auth.callback(callbackReq("code=c&state=autre", cookie))).status).toBe(400);
    expect((await auth.callback(callbackReq("code=c&state=x", ""))).status).toBe(400);
  });

  test("connexion : upsert, session limitée à userId/roles/rolesCheckedAt, pas de jeton Discord", async () => {
    const { db, auth } = await setup();
    discordDouble({ roles: ["R_STAFF"] });
    const { cookie, state } = await begin(auth, "?returnTo=%2Fadmin");
    const res = await auth.callback(callbackReq(`code=c&state=${state}`, cookie));
    expect(res.status).toBe(302);
    expect(res.headers.get("Location")).toBe("/admin");

    const [user] = await db.select().from(users);
    expect(user).toMatchObject({ discordId: "d42", discordUsername: "alice" });

    const session = await sessions.storage.getSession(cookieOf(res));
    expect(session.data).toEqual({ userId: user!.id, roles: { admin: false, staff: true }, rolesCheckedAt: expect.any(Number) });
    expect(res.headers.getSetCookie().join("\n")).not.toContain("ACCESS-TOKEN-DOUBLE");
    expect(JSON.stringify(await db.select().from(users))).not.toContain("ACCESS-TOKEN-DOUBLE");
    // le jeton n'a servi qu'aux appels Discord
    expect(requests.filter((r) => r.url.includes("/users/@me")).every((r) => (r.init?.headers as Record<string, string>).Authorization === "Bearer ACCESS-TOKEN-DOUBLE")).toBe(true);
  });

  test.each(["https://evil.com", "//evil.com"])("returnTo %s ignoré", async (bad) => {
    const { auth } = await setup();
    discordDouble({ roles: [] });
    const { cookie, state } = await begin(auth, `?returnTo=${encodeURIComponent(bad)}`);
    const res = await auth.callback(callbackReq(`code=c&state=${state}`, cookie));
    expect(res.headers.get("Location")).toBe("/");
  });

  test("non membre du serveur (404) : connecté sans rôle, pas une erreur", async () => {
    const { auth } = await setup();
    discordDouble("notmember");
    const { cookie, state } = await begin(auth);
    const res = await auth.callback(callbackReq(`code=c&state=${state}`, cookie));
    expect(res.status).toBe(302);
    const session = await sessions.storage.getSession(cookieOf(res));
    expect(session.get("roles")).toEqual({ admin: false, staff: false });
  });

  test("organisation introuvable → 500 explicite", async () => {
    const { auth } = await setup({ org: false });
    discordDouble({ roles: [] });
    const { cookie, state } = await begin(auth);
    const thrown = await auth.callback(callbackReq(`code=c&state=${state}`, cookie)).catch((e) => e);
    expect(thrown).toBeInstanceOf(Response);
    expect(thrown.status).toBe(500);
    expect(await thrown.text()).toBe("organisation introuvable pour DISCORD_GUILD_ID");
  });

  test("refus de la relecture silencieuse → flux interactif", async () => {
    const { auth } = await setup();
    const { cookie, state } = await begin(auth, "?prompt=none&returnTo=%2Fadmin");
    const res = await auth.callback(callbackReq(`error=interaction_required&state=${state}`, cookie));
    expect(res.headers.get("Location")).toBe("/auth/discord?returnTo=%2Fadmin");
  });
});

describe("contrôle de rôle", () => {
  async function loggedIn(roles: string[], rolesCheckedAtOffsetMs = 0) {
    const ctx = await setup();
    discordDouble({ roles });
    const { cookie, state } = await begin(ctx.auth);
    const now = Date.now();
    vi.setSystemTime(now + rolesCheckedAtOffsetMs);
    const res = await ctx.auth.callback(callbackReq(`code=c&state=${state}`, cookie));
    vi.useRealTimers();
    return { ...ctx, request: new Request("http://localhost/admin?x=1", { headers: { Cookie: cookieOf(res) } }) };
  }
  const anon = new Request("http://localhost/admin");
  const outcome = (p: Promise<unknown>) => p.then(() => ({ status: 200, location: null }), (r: Response) => ({ status: r.status, location: r.headers.get("Location") }));

  test("sans session → redirection vers la connexion", async () => {
    const { auth } = await setup();
    expect(await outcome(auth.requireStaff(anon))).toEqual({ status: 302, location: "/auth/discord?returnTo=%2Fadmin" });
    expect(await auth.getUser(anon)).toBeNull();
  });
  test("sans rôle staff → 403", async () => {
    const { auth, request } = await loggedIn([]);
    expect((await outcome(auth.requireStaff(request))).status).toBe(403);
    expect((await auth.requireUser(request)).discordUsername).toBe("alice");
  });
  test("staff ou admin → 200 ; staff n'est pas admin", async () => {
    const staff = await loggedIn(["R_STAFF"]);
    expect((await outcome(staff.auth.requireStaff(staff.request))).status).toBe(200);
    expect((await outcome(staff.auth.requireAdmin(staff.request))).status).toBe(403);
    const admin = await loggedIn(["R_ADMIN"]);
    expect((await outcome(admin.auth.requireStaff(admin.request))).status).toBe(200);
    expect((await outcome(admin.auth.requireAdmin(admin.request))).status).toBe(200);
  });
  test("rôles de plus de 12 h → relecture silencieuse", async () => {
    const { auth, request } = await loggedIn(["R_STAFF"], -13 * 3600_000);
    expect(await outcome(auth.requireStaff(request))).toEqual({
      status: 302, location: "/auth/discord?prompt=none&returnTo=%2Fadmin%3Fx%3D1",
    });
  });
});

describe("logout", () => {
  test("détruit la session et redirige vers /", async () => {
    const { auth } = await setup();
    const res = await auth.logout(new Request("http://localhost/auth/logout", { method: "POST" }));
    expect(res.headers.get("Location")).toBe("/");
    expect(res.headers.get("Set-Cookie")).toMatch(/__session=;/);
  });
});
