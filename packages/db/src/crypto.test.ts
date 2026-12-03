import { randomBytes } from "node:crypto";
import { expect, test } from "vitest";
import { decryptToken, encryptToken } from "./crypto";

test("aller-retour : le jeton chiffré se déchiffre, et ne contient pas le clair", () => {
  const key = randomBytes(32);
  const sealed = encryptToken(key, "session-token-secret");
  expect(sealed).not.toContain("session-token-secret");
  expect(encryptToken(key, "session-token-secret")).not.toBe(sealed); // IV aléatoire
  expect(decryptToken(key, sealed)).toBe("session-token-secret");
});

test("mauvaise clé → refus", () => {
  const sealed = encryptToken(randomBytes(32), "session-token-secret");
  expect(() => decryptToken(randomBytes(32), sealed)).toThrow();
});

test("clé de mauvaise taille → refus", () => {
  expect(() => encryptToken(randomBytes(16), "x")).toThrow();
});
