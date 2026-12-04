import { listSeasonsWithDivisions } from "@splat-league/db";
import { Link } from "react-router";
import { currentOrganization } from "../lib/auth.server";
import { getDb } from "../lib/db.server";
import type { Route } from "./+types/home";

export async function loader() {
  const org = await currentOrganization();
  return { organization: org.name, seasons: await listSeasonsWithDivisions(getDb(), org.id) };
}

export default function Home({ loaderData }: Route.ComponentProps) {
  const { organization, seasons } = loaderData;
  return (
    <>
      <h1>{organization}</h1>
      {seasons.length === 0 && <p>Aucune saison pour le moment.</p>}
      {seasons.map((s) => (
        <section key={s.id}>
          <h2>{s.name}</h2>
          <ul>
            {s.divisions.map((d) => (
              <li key={d.id}>
                <Link to={`/divisions/${d.id}`}>{d.name}</Link>
              </li>
            ))}
          </ul>
        </section>
      ))}
    </>
  );
}
