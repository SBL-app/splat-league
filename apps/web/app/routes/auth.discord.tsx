import { startDiscordLogin } from "../lib/auth.server";
import type { Route } from "./+types/auth.discord";

export const loader = ({ request }: Route.LoaderArgs) => startDiscordLogin(request);
