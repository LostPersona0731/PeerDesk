// Fails the build when Turkish letters show up in the pages or the code:
// every text belongs in src/i18n/tr.ts (and en.ts) under a key.

import { readdirSync, readFileSync } from "node:fs";

const files = [
  ...readdirSync(".").filter((f) => f.endsWith(".html")),
  ...readdirSync("src")
    .filter((f) => f.endsWith(".ts"))
    .map((f) => `src/${f}`),
];
const turkish = /[çğıöşüâîûÇĞİÖŞÜÂÎÛ]/;
let found = 0;
for (const f of files) {
  readFileSync(f, "utf8")
    .split("\n")
    .forEach((line, i) => {
      if (turkish.test(line)) {
        console.error(`${f}:${i + 1}: Turkish text outside src/i18n: ${line.trim()}`);
        found++;
      }
    });
}
if (found) process.exit(1);
