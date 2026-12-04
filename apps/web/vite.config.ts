import { reactRouter } from "@react-router/dev/vite";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [reactRouter()],
  // Les paquets workspace exportent du TypeScript sans build : on les embarque dans le build serveur.
  ssr: { noExternal: [/^@splat-league\//] },
});
