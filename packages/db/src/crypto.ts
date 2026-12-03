import { createCipheriv, createDecipheriv, randomBytes } from "node:crypto";

/** Chiffrement au repos des jetons Nintendo : AES-256-GCM, clé de 32 octets hors base. Format `iv.tag.chiffré` en base64. */
export function encryptToken(key: Buffer, plaintext: string): string {
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  const data = Buffer.concat([cipher.update(plaintext, "utf8"), cipher.final()]);
  return [iv, cipher.getAuthTag(), data].map((b) => b.toString("base64")).join(".");
}

/** Lève une erreur si la clé est mauvaise ou le jeton altéré (tag GCM). */
export function decryptToken(key: Buffer, sealed: string): string {
  const [iv, tag, data] = sealed.split(".").map((p) => Buffer.from(p, "base64"));
  if (!iv || !tag || !data) throw new Error("Malformed sealed token");
  const decipher = createDecipheriv("aes-256-gcm", key, iv);
  decipher.setAuthTag(tag);
  return Buffer.concat([decipher.update(data), decipher.final()]).toString("utf8");
}

