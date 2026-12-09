import { isRouteErrorResponse, Form, Link, Links, Meta, Outlet, Scripts, ScrollRestoration } from "react-router";
import type { Route } from "./+types/root";
import { getUser } from "./lib/auth.server";
import "./app.css";

export async function loader({ request }: Route.LoaderArgs) {
  const user = await getUser(request);
  return { user: user && { discordUsername: user.discordUsername } };
}

export function Layout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="fr">
      <head>
        <meta charSet="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <title>Splat League</title>
        <Meta />
        <Links />
      </head>
      <body>
        {children}
        <ScrollRestoration />
        <Scripts />
      </body>
    </html>
  );
}

export default function App({ loaderData }: Route.ComponentProps) {
  const { user } = loaderData;
  return (
    <>
      <header>
        <Link to="/">Splat League</Link>
        <nav>
          {user ? (
            <>
              <span>{user.discordUsername}</span>
              <Form method="post" action="/auth/logout">
                <button type="submit">Se déconnecter</button>
              </Form>
            </>
          ) : (
            // Lien classique (pas <Link>) : redirection vers un domaine externe.
            <a href="/auth/discord">Se connecter</a>
          )}
        </nav>
      </header>
      <main>
        <Outlet />
      </main>
    </>
  );
}

export function ErrorBoundary({ error }: Route.ErrorBoundaryProps) {
  let title = "Erreur";
  let details = "Une erreur inattendue est survenue.";
  if (isRouteErrorResponse(error)) {
    title = error.status === 404 ? "Page introuvable" : error.status === 403 ? "Accès refusé" : `Erreur ${error.status}`;
    details = typeof error.data === "string" && error.data ? error.data : error.statusText;
  }
  return (
    <main>
      <h1>{title}</h1>
      <p>{details}</p>
      <Link to="/">Retour à l'accueil</Link>
    </main>
  );
}
