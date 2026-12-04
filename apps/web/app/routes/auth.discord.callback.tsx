import { handleDiscordCallback } from "../lib/auth.server";
import type { Route } from "./+types/auth.discord.callback";

export const loader = ({ request }: Route.LoaderArgs) => handleDiscordCallback(request);
