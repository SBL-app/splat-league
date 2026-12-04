import { createDb, type Db } from "@splat-league/db";
import { getEnv } from "./env.server";

let db: Db | undefined;
/** Une seule instance `Db` par processus. */
export const getDb = (): Db => (db ??= createDb(getEnv().DATABASE_URL));
