import { existsSync } from "node:fs";

if (!process.execve) {
  throw new Error("Backend watch mode requires Node.js 22.15+ or 24+.");
}
if (!process.env.DATABASE_URL && existsSync(".env")) {
  process.loadEnvFile(".env");
}
if (!process.env.DATABASE_URL) {
  throw new Error("Set DATABASE_URL in the repository root .env file.");
}

// Replace the watched process so restart signals reach Cargo and then the daemon.
process.execve("/usr/bin/env", [
  "env", "cargo", "run", "-p", "botseat-daemon", "--bin", "botseat-daemon", "--", "--role", "all",
], process.env);
