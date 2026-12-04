// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/react";
import { createRoutesStub } from "react-router";
import { afterEach, expect, test } from "vitest";
import Division from "./division";

afterEach(cleanup);

test("affiche le classement avec le rang partagé tel quel", async () => {
  const row = (teamId: string, teamName: string, rank: number, wins: number) => ({
    teamId, teamName, rank, played: 2, wins, losses: 2 - wins, points: wins * 3, gamesWon: 8, gamesLost: 5, gameDiff: 3, tiedNeedsStaff: false,
  });
  const Stub = createRoutesStub([
    {
      path: "/divisions/:divisionId",
      Component: Division as never,
      loader: () => ({
        division: { id: "d", name: "Division 1", rank: 1 },
        season: { id: "s", name: "Saison 1", status: "running" },
        rows: [row("a", "Alpha", 1, 2), row("b", "Bravo", 2, 1), row("c", "Charlie", 2, 1)],
      }),
    },
  ]);
  render(<Stub initialEntries={["/divisions/d"]} />);

  expect(await screen.findByRole("heading", { name: "Division 1" })).toBeTruthy();
  const headers = screen.getAllByRole("columnheader").map((h) => h.textContent);
  expect(headers).toEqual([
    "Rang", "Équipe", "Joués", "Victoires", "Défaites", "Points", "Manches gagnées", "Manches perdues", "Différence",
  ]);
  const rows = screen.getAllByRole("row").slice(1).map((r) => within(r).getAllByRole("cell").map((c) => c.textContent));
  expect(rows.map((r) => [r[0], r[1]])).toEqual([["1", "Alpha"], ["2", "Bravo"], ["2", "Charlie"]]);
  expect(rows[0]).toEqual(["1", "Alpha", "2", "2", "0", "6", "8", "5", "3"]);
});
