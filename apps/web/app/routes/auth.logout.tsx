import { handleLogout } from "../lib/auth.server";
import type { Route } from "./+types/auth.logout";

export const action = ({ request }: Route.ActionArgs) => handleLogout(request);
