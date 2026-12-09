import { build } from "esbuild";
import { readFileSync } from "node:fs";

// Embarque les paquets @splat-league/* (sources TS) ; dépendances npm (dont pg, requis par @splat-league/db) externes.
const { dependencies } = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8"));
await build({
  entryPoints: ["src/main.ts", "src/register-commands.ts"],
  outdir: "dist",
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node22",
  external: Object.keys(dependencies),
  logLevel: "info",
});
