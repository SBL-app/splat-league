import { describe, expect, test } from "vitest";
import { ROLES_MAX_AGE_MS, rolesAreFresh, rolesFromMember, safeReturnTo } from "./roles";

const org = { adminRoleId: "A", staffRoleId: "S" };

describe("rolesFromMember", () => {
  test.each([
    [["A"], { admin: true, staff: true }],
    [["S"], { admin: false, staff: true }],
    [["X"], { admin: false, staff: false }],
    [null, { admin: false, staff: false }],
  ])("%j", (roles, expected) => expect(rolesFromMember(roles, org)).toEqual(expected));

  test("rôles non configurés → faux", () => {
    expect(rolesFromMember(["A", "S"], { adminRoleId: null, staffRoleId: null })).toEqual({ admin: false, staff: false });
  });
});

describe("safeReturnTo", () => {
  test.each(["/admin", "/divisions/1?x=2", "/"])("accepte %s", (p) => expect(safeReturnTo(p)).toBe(p));
  test.each([null, "", "admin", "https://evil.com", "//evil.com", "/\\evil.com", "javascript:alert(1)", "/a\nb"])(
    "refuse %j", (p) => expect(safeReturnTo(p)).toBeNull(),
  );
});

describe("rolesAreFresh", () => {
  const now = Date.UTC(2027, 0, 1);
  test("à la limite de 12 h", () => {
    expect(rolesAreFresh(now - ROLES_MAX_AGE_MS, now)).toBe(true);
    expect(rolesAreFresh(now - ROLES_MAX_AGE_MS - 1, now)).toBe(false);
  });
});
