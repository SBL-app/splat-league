import { createCookie, createCookieSessionStorage } from "react-router";
import { getEnv } from "./env.server";
import type { Roles } from "./roles";

/** Contenu du cookie de session : rien d'autre (jamais de jeton Discord). */
export type SessionData = { userId: string; roles: Roles; rolesCheckedAt: number };

const THIRTY_DAYS = 30 * 24 * 60 * 60;

export function createSessions(opts: { secrets: string[]; secure: boolean }) {
  const common = { httpOnly: true, secure: opts.secure, sameSite: "lax" as const, path: "/", secrets: opts.secrets };
  const storage = createCookieSessionStorage<SessionData>({ cookie: { name: "__session", maxAge: THIRTY_DAYS, ...common } });
  /** Cookie signé de courte durée du flux OAuth. */
  const oauthCookie = createCookie("__oauth", { maxAge: 600, ...common });
  return { storage, oauthCookie };
}
export type Sessions = ReturnType<typeof createSessions>;

let sessions: Sessions | undefined;
export const getSessions = (): Sessions => {
  const env = getEnv();
  return (sessions ??= createSessions({ secrets: env.SESSION_SECRET, secure: env.production }));
};
