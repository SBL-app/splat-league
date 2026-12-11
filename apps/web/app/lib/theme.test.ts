import { expect, test } from "vitest";
import { themeFromCookieHeader } from "./theme";

test.each([
  ["theme=dark", "dark"],
  ["theme=light", "light"],
  [null, null],
  ["", null],
  ["theme=blue", null],
  ["a=1; theme=light", "light"],
  ["a=1; theme=light; b=2", "light"],
  ["mytheme=light", null],
])("themeFromCookieHeader(%j) → %j", (header, expected) => {
  expect(themeFromCookieHeader(header)).toBe(expected);
});
