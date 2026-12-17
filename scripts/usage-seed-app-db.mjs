// Set the isolated app.db output root for scripts/usage-smoke.ps1.
// Usage: node usage-seed-app-db.mjs <app.db path> <existing temp output root>
import { DatabaseSync } from "node:sqlite";

const [dbPath, outputRoot] = process.argv.slice(2);
if (!dbPath || !outputRoot) {
  console.error("usage: node usage-seed-app-db.mjs <app.db> <output-root>");
  process.exit(2);
}

const db = new DatabaseSync(dbPath);
db.exec("PRAGMA busy_timeout = 5000;");
db.prepare(
  "INSERT INTO app_settings (key, value) VALUES ('output_root', ?1) " +
    "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
).run(outputRoot);
db.close();
console.log(JSON.stringify({ output_root: outputRoot }));
