import { isRouteErrorResponse, Form, Link, Links, Meta, Outlet, Scripts, ScrollRestoration, useRouteLoaderData } from "react-router";
import type { Route } from "./+types/root";
import { getUser } from "./lib/auth.server";
import { ThemeToggle } from "./components/ThemeToggle";
import { themeFromCookieHeader } from "./lib/theme";
import "./app.css";

export function links(): Route.LinkDescriptors {
  return [{ rel: "preload", href: "/fonts/outfit/outfit-latin.woff2", as: "font", type: "font/woff2", crossOrigin: "anonymous" }];
}

export async function loader({ request }: Route.LoaderArgs) {
  const user = await getUser(request);
  return {
    user: user && { discordUsername: user.discordUsername },
    theme: themeFromCookieHeader(request.headers.get("Cookie")),
  };
}

export function Layout({ children }: { children: React.ReactNode }) {
  // Absent sur la page d'erreur racine : pas de data-theme, le système décide.
  const theme = useRouteLoaderData<typeof loader>("root")?.theme ?? undefined;
  return (
    <html lang="fr" data-theme={theme}>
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
          <ThemeToggle />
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
