import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync, readdirSync} from "node:fs";

test("the browser entry point resolves its complete module graph from compiled assets", () => {
  const page = readFileSync("garden/static/index.html", "utf8");
  const scripts = [...page.matchAll(/<script [^>]+>/g)].map(match=>match[0]);
  assert.deepEqual(scripts, ['<script type="module" src="/app.js">']);
  const loaded = new Set<string>();
  function visit(name:string) {
    if (loaded.has(name)) return;
    loaded.add(name);
    const script = readFileSync("dist/" + name, "utf8");
    for (const [,specifier] of script.matchAll(/^import .*?from "(.+?)"/gm)) {
      assert.match(specifier, /^\.\/[a-z]+\.js$/);
      visit(specifier.slice(2));
    }
  }
  visit("app.js");
  assert.deepEqual([...loaded].sort(), readdirSync("dist").filter(path => path.endsWith(".js")).sort());
});
