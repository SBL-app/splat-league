import { describe, expect, test } from "vitest";
import { decideImport } from "./decide";

const s = (a: number, b: number) => ({ a, b });

describe("decideImport", () => {
  test("import seul → validation", () => {
    expect(decideImport({ imported: s(4, 2) })).toBe("VALIDATE");
  });
  test("score manuel concordant → validation", () => {
    expect(decideImport({ imported: s(4, 2), manual: s(4, 2) })).toBe("VALIDATE");
  });
  test("score manuel divergent → l'import fait foi, avec notification", () => {
    expect(decideImport({ imported: s(4, 2), manual: s(2, 4) })).toBe("VALIDATE_DIVERGENT");
  });
  test("deux imports divergents → litige", () => {
    expect(decideImport({ imported: s(4, 2), otherImport: s(4, 3) })).toBe("DISPUTE_IMPORTS");
  });
  test("deux imports concordants → validation", () => {
    expect(decideImport({ imported: s(4, 2), otherImport: s(4, 2), manual: s(4, 2) })).toBe("VALIDATE");
  });
  test("joueur non inscrit → litige, prioritaire", () => {
    expect(decideImport({ imported: s(4, 2), otherImport: s(4, 3), hasUnregistered: true })).toBe("DISPUTE_UNREGISTERED");
  });
});
