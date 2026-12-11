// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ThemeToggle } from "./ThemeToggle";

beforeEach(() => {
  delete document.documentElement.dataset.theme;
  document.cookie = "theme=; Path=/; Max-Age=0";
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: false, media: query }));
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test("bascule sombre → clair → sombre et écrit le cookie", () => {
  render(<ThemeToggle />);
  const button = screen.getByRole("button", { name: "Changer de thème (clair / sombre)" });
  fireEvent.click(button);
  expect(document.documentElement.dataset.theme).toBe("light");
  expect(document.cookie).toContain("theme=light");
  fireEvent.click(button);
  expect(document.documentElement.dataset.theme).toBe("dark");
  expect(document.cookie).toContain("theme=dark");
});

test("sans attribut, un système clair bascule vers sombre", () => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: true, media: query }));
  render(<ThemeToggle />);
  fireEvent.click(screen.getByRole("button"));
  expect(document.documentElement.dataset.theme).toBe("dark");
});
