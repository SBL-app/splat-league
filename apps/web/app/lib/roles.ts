export type Roles = { admin: boolean; staff: boolean };

/** Instantané de rôles plus ancien que ça : non utilisé pour autoriser une action staff/admin. */
export const ROLES_MAX_AGE_MS = 12 * 60 * 60 * 1000;

/** Rôles d'un membre du serveur Discord ; `null` = non membre. Rôle non configuré (`null`) → faux. */
export function rolesFromMember(
  memberRoleIds: string[] | null,
  org: { adminRoleId: string | null; staffRoleId: string | null },
): Roles {
  const has = (roleId: string | null) => memberRoleIds !== null && roleId !== null && memberRoleIds.includes(roleId);
  const admin = has(org.adminRoleId);
  return { admin, staff: admin || has(org.staffRoleId) };
}

export function rolesAreFresh(rolesCheckedAt: number, now = Date.now()): boolean {
  return now - rolesCheckedAt <= ROLES_MAX_AGE_MS && rolesCheckedAt <= now + 60_000;
}

/** Chemin relatif sûr (`/…`, pas `//…` ni `/\…`) ou `null` : jamais d'URL absolue ni protocol-relative. */
export function safeReturnTo(raw: string | null | undefined): string | null {
  if (!raw || !raw.startsWith("/") || raw.startsWith("//") || raw.startsWith("/\\")) return null;
  if (/[\u0000-\u001f]/.test(raw)) return null;
  return raw;
}
