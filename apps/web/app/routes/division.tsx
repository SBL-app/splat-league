import { divisionStandings } from "@splat-league/db";
import { getDb } from "../lib/db.server";
import type { Route } from "./+types/division";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export async function loader({ params }: Route.LoaderArgs) {
  const standings = UUID.test(params.divisionId) ? await divisionStandings(getDb(), params.divisionId) : null;
  if (!standings) throw new Response("Division introuvable", { status: 404 });
  return standings;
}

export default function Division({ loaderData }: Route.ComponentProps) {
  const { division, season, rows } = loaderData;
  return (
    <>
      <h1>{division.name}</h1>
      <p>{season.name}</p>
      <table>
        <thead>
          <tr>
            <th>Rang</th><th>Équipe</th><th>Joués</th><th>Victoires</th><th>Défaites</th><th>Points</th>
            <th>Manches gagnées</th><th>Manches perdues</th><th>Différence</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.teamId}>
              <td>{r.rank}</td><td>{r.teamName}</td><td>{r.played}</td><td>{r.wins}</td><td>{r.losses}</td>
              <td>{r.points}</td><td>{r.gamesWon}</td><td>{r.gamesLost}</td><td>{r.gameDiff}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}
