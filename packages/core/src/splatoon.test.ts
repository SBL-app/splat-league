import { expect, test } from "vitest";
import { MODES, STAGES, isStageId } from "./splatoon";

test("modes: 5 modes, ids uniques", () => {
  expect(MODES.map(m => m.id)).toEqual(["TW", "SZ", "TC", "RM", "CB"]);
});
test("stages: ids uniques, slugs kebab-case, noms non vides", () => {
  const ids = STAGES.map(s => s.id);
  expect(new Set(ids).size).toBe(ids.length);
  for (const s of STAGES) { expect(s.id).toMatch(/^[a-z0-9]+(-[a-z0-9]+)*$/); expect(s.name.length).toBeGreaterThan(0); }
});
test("isStageId", () => { expect(isStageId("scorch-gorge")).toBe(true); expect(isStageId("nope")).toBe(false); });
