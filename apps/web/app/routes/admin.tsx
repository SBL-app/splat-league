import { requireStaff } from "../lib/auth.server";
import type { Route } from "./+types/admin";

export async function loader({ request }: Route.LoaderArgs) {
  const user = await requireStaff(request);
  return { discordUsername: user.discordUsername };
}

export default function Admin({ loaderData }: Route.ComponentProps) {
  return (
    <>
      <h1>Back-office</h1>
      <p>Connecté en tant que {loaderData.discordUsername}</p>
    </>
  );
}
