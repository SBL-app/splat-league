export type Theme = "light" | "dark";
export const THEME_COOKIE = "theme";

/** Lit le thème dans un en-tête Cookie ; toute autre valeur → null. */
export function themeFromCookieHeader(header: string | null): Theme | null {
  if (!header) return null;
  for (const part of header.split(";")) {
    const [name, ...rest] = part.trim().split("=");
    if (name === THEME_COOKIE) {
      const value = rest.join("=");
      return value === "light" || value === "dark" ? value : null;
    }
  }
  return null;
}
