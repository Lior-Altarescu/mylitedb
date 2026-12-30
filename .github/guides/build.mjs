import {
  readFileSync,
  writeFileSync,
  copyFileSync,
  mkdirSync,
  readdirSync,
  existsSync,
} from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { initMyLiteDB } from "mylitedb/browser";
import { lessons } from "./lessons.mjs";
import { topics, comparisons } from "./catalog.mjs";
import { tools, seed, samples } from "./labs.mjs";
const dir = dirname(fileURLToPath(import.meta.url));
const site = resolve(process.argv[2] || "_site");
const root = "/mylitedb/",
  base = "https://lior-altarescu.github.io" + root;
const read = (p) => readFileSync(join(site, p), "utf8");
function save(p, data) {
  const dest = join(site, p);
  mkdirSync(dirname(dest), { recursive: true });
  writeFileSync(dest, data);
}
const engine = join(dir, "node_modules/mylitedb");
const version = JSON.parse(readFileSync(join(engine, "package.json"))).version;
for (const p of [
  "browser.mjs",
  "bind.mjs",
  "web/mylite.js",
  "web/mylite_bg.wasm",
  "LICENSE",
  "THIRD-PARTY-NOTICES.txt",
  "SQL-DDL-KIT-LICENSE.txt",
])
  save("engine/" + p, readFileSync(join(engine, p)));
for (const p of ["lab.mjs", "worker.mjs", "labs.mjs", "preview.png"])
  copyFileSync(join(dir, p), join(site, p));
const DB = await initMyLiteDB({
  module_or_path: readFileSync(join(engine, "web/mylite_bg.wasm")),
});
const evidence = samples.map(([name, sql], i) => {
  const db = new DB();
  try {
    db.exec(seed);
    const rows = db.exec(sql).at(-1).rows;
    assert.equal(
      rows.length,
      [2, 1, 1, 2, 3, 1, 1, 2, 1, 2, 2, 2, 2, 1][i],
      name,
    );
    assert.deepEqual(
      rows[0],
      [
        { id: 1, stock: 100 },
        { id: 1, stock: 100 },
        { units: "150" },
        { id: 1, stock: 99 },
        { id: 1, stock: 100 },
        { id: 1, stock: 100 },
        { id: 1, stock: 100, cents: 899 },
        { stock: 50, copies: 1 },
        { id: 2 },
        { id: 1, price: null, stock: 100 },
        { id: 1, stock: 100 },
        { id: 1, stock: 100 },
        { id: 1, stock: 20 },
        { items: 2 },
      ][i],
      name,
    );
    return rows;
  } finally {
    db.close();
  }
});
const esc = (s) =>
  s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
const a = (path, label) => `<a href="${root + path}">${esc(label)}</a>`;
const block = (s) => `<pre><code>${esc(s)}</code></pre>`;
const lesson = (i) => a("learn/" + lessons[i][0] + "/", lessons[i][1]);
const tool = (i) => a("tools/" + tools[i][0] + "/", tools[i][1]);
const kit =
  '<a href="https://lior-altarescu.github.io/sql-ddl-kit/">SQL DDL Kit</a>';
const template = read("index.html");
const meta = new Map();
function page(path, title, description, group, anchor, body) {
  const content = `<div class="trail">${a("", "MyLiteDB")} / ${a("#" + anchor, group)}</div><h1>${esc(title)}</h1><p class="summary">${esc(description)}</p>${body}`;
  const file = path + "/index.html";
  meta.set(file, [title, description, group, anchor]);
  save(
    file,
    template.replace(
      /<main[\s\S]*?<\/main>/,
      () => `<main id="main" class="wrap article discovery">${content}</main>`,
    ),
  );
}
const library = (id, title, links) =>
  `<section class="library" id="${id}"><h2>${title}</h2><div>${links.join("")}</div></section>`;
const directory = [
  library(
    "tools",
    "Interactive tools",
    tools.map((_, i) => tool(i)),
  ),
  library(
    "uses",
    "Choose a test environment",
    topics.map(([slug, title]) => a(slug + "/", title)),
  ),
  library(
    "tutorials",
    "Node.js and browser tutorials",
    lessons.slice(0, 15).map((_, i) => lesson(i)),
  ),
  library("kit", "Schema tests with SQL DDL Kit", [12, 15, 16, 17].map(lesson)),
  library(
    "compare",
    "Compare database tools",
    comparisons.map(([slug, name]) =>
      a("compare/" + slug + "/", "MyLiteDB vs " + name),
    ),
  ),
].join("");
save(
  "index.html",
  template.replace(
    '<section id="guides">',
    () => directory + '<section id="guides">',
  ),
);
const install = (kind) =>
  "npm install -D mylitedb@" +
  version +
  ({
    server: " mysql2",
    cluster: " mysql2",
    vitest: " vitest",
    jest: " jest",
    kit: " sql-ddl-kit@1.2.0",
    diff: " sql-ddl-kit-diff@1.2.0",
  }[kind] || "");
function lab(i) {
  const [slug, , , l] = tools[i];
  const sim = i === 4;
  const labels = [
    [],
    ["Seed", "Fork A", "Fork B"],
    ["Writer", "Reader"],
    [],
    ["A · Writer", "B · Replica"],
  ][i];
  const cells = labels
    .map(
      (name, j) =>
        `<div><span id="role${j}">${name}</span><strong id="stock${j}">…</strong></div>`,
    )
    .join("");
  const sql = `<div id="commands"></div><label for="sql">SQL editor</label><textarea id="sql" maxlength="32000" spellcheck="false">${samples[0][1]}</textarea>`;
  return `<section id="lab" data-mode="${slug}"><div class="labtop"><strong>${sim ? "Simulation · book stock" : "MyLiteDB " + version + " · local Wasm"}</strong><button id="reset">Reset</button></div>
${cells ? `<div class="meters">${cells}</div><small>Units in stock for book 1</small>` : ""}
${sim ? "" : sql}<div class="labcontrols">
<select id="target" aria-label="Active database" ${!sim && labels.length ? "" : "hidden"}>${labels.map((n, j) => `<option value="${j}" ${i === 1 && j === 0 ? "disabled" : ""}>${n}</option>`).join("")}</select>
<button class="primary" id="run">${sim ? "Start" : "Run SQL →"}</button></div>
<div id="result" role="status" aria-live="polite">Enable JavaScript to use the interactive example.</div></section>
<script type="module" src="${root}lab.mjs"></script>
${i === 3 ? `<h2>Verified statements</h2><label>Filter examples <input id="filter" type="search" placeholder="Try SAVEPOINT"></label> <span id="matches" role="status"></span>${samples.map(([name, s], j) => `<div class="case" data-example-id="${j}"><button>Run ${name}</button><code>${esc(s)}</code><small>Expected rows · ${esc(JSON.stringify(evidence[j]))}</small></div>`).join("")}` : ""}
<p>${["Run a preset or edit the script. Reset before repeating an insert with the same key.", "Sell 10 in A and 30 in B. Expect 100, 90 and 70 units. The seed is read-only in this editor.", "Choose BEGIN, Sell 5 and SAVEPOINT in the writer. Sell again and use ROLLBACK TO. Switch to the reader to inspect committed rows. Switch back to the writer before COMMIT.", "Every run starts with a fresh fixture. The checks below use the embedded engine. Compare critical behavior with real MySQL.", "Follow a synchronized replica through promotion. No network traffic or real server processes are involved. The tutorial runs the native cluster."][i]}</p>
${sim ? "" : `<details><summary>Starting SQL and limits</summary>${block(seed)}<p>Use dummy data only. Runs locally in a worker. Reset or reload to discard all state. Up to 32,000 characters per run, 20 seconds, last ten results and 100 displayed rows per result. ${a("engine/THIRD-PARTY-NOTICES.txt", "Notices")}</p></details>`}
<h2>Run in your project</h2>${block(install(lessons[l][7]))}<p>${lesson(l)} · <a href="https://www.npmjs.com/package/mylitedb">npm</a></p>`;
}
tools.forEach(([slug, title, desc], i) =>
  page("tools/" + slug, title, desc, "Interactive tools", "tools", lab(i)),
);
for (const [slug, title, desc, intro, limit, l, t] of topics) {
  const row = lessons[l];
  page(
    slug,
    title,
    desc,
    "Test environments",
    "uses",
    `<p>${intro}</p><p class="go">${tool(t)}</p><h2>Try the example</h2><p>${row[3]}</p>${block(install(row[7]))}${block(row[4])}<p>Expected output</p>${block(row[5])}<h2>When to use a different setup</h2><p>${limit}</p><p>${lesson(l)} · ${a("GUIDE.html#supported-sql", "SQL support")} · ${a("#compare", "Compare engines")}</p>`,
  );
}
for (const [
  slug,
  title,
  desc,
  intro,
  code,
  out,
  review,
  kind,
  yaml,
] of lessons) {
  const cmd =
    {
      jest: "node --experimental-vm-modules node_modules/jest/bin/jest.js inventory.test.mjs --runInBand",
      vitest: "npx vitest run stock.test.mjs",
      browser: "",
    }[kind] ?? (yaml ? "node stock.mjs" : "node example.mjs");
  const t =
    { fork: 1, transactions: 2, cluster: 4, kit: 3, diff: 3 }[kind] ?? 0;
  page(
    "learn/" + slug,
    title,
    desc,
    "Tutorials",
    "tutorials",
    `<h2>Set up the test</h2><p>${intro}</p>${block(install(kind))}<p>${["browser", "jest", "vitest"].includes(kind) || yaml ? "" : "Save as example.mjs. "}${kind === "browser" ? "Use a browser project with module support." : "Use Node.js 24 or 26."}</p>${block(code)}${cmd ? block(cmd) : ""}<h2>Expected result</h2>${block(out)}<p>${review}</p>${yaml ? "<h2>Save as .github/workflows/inventory.yml</h2>" + block(yaml) : ""}<p>${tool(t)} · ${t === 3 ? kit : a("docs/testing-patterns.html", "Testing patterns")} · ${a("GUIDE.html", "API guide")}</p>`,
  );
}
const benchmark = `<h2>Warm startup with two rows</h2>
<p>On Windows x64 with Node 26.13.1, three runs gave median times of 0.267, 0.276 and 0.267 ms for MyLiteDB 1.9.0 and 0.141, 0.145 and 0.138 ms for Node’s built-in SQLite 3.54.1. SQLite was faster on this fixture.</p>
<p>Each sample opened a database, loaded two rows, selected stock and closed the database. Each run alternated engine order, discarded 20 warmups per engine and measured 200 samples per engine. Imports, network setup and persistence are outside the timer. These numbers say little about a larger application workload.</p>
<p>From the <a href="https://github.com/Lior-Altarescu/mylitedb/blob/main/.github/guides/measure.mjs">MyLiteDB checkout</a>, reproduce the measurement with Node 26.</p>
${block("npm ci --prefix .github/guides --ignore-scripts\nnode .github/guides/measure.mjs")}`;
for (const [slug, name, url, desc, ours, theirs, check, l] of comparisons) {
  page(
    "compare/" + slug,
    "MyLiteDB vs " + name,
    desc,
    "Comparisons",
    "compare",
    `<h2>Which fits this test?</h2><p>${ours}</p><p>${theirs}</p><h2>A reproducible check</h2><p>${check}</p><p>Start with the same two-row fixture in each environment.</p>${block(seed)}${block("SELECT stock FROM books WHERE id = 1;")}<p>Expect 100 units. Record any setup required, the driver and engine versions, and how each database resets between tests.</p>${slug === "sqlite" ? benchmark : ""}<p>${lesson(l)} · <a href="${url}">${name} documentation</a> · ${tool(0)}</p>`,
  );
}
const fixed = {
  "RELEASE.html": [
    "MyLiteDB npm release policy",
    "Review release checks, version planning and recovery for verified MyLiteDB npm packages.",
  ],
  "CONTRIBUTING.html": [
    "Contributing to MyLiteDB",
    "Set up a development environment and run MyLiteDB tests before submitting changes.",
  ],
  "CODE_OF_CONDUCT.html": [
    "Community code of conduct",
    "Read the MyLiteDB community expectations and reporting process.",
  ],
  "SECURITY.html": [
    "MyLiteDB security policy",
    "Find the MyLiteDB vulnerability reporting process and guidance for local test deployments.",
  ],
  "index.html": [
    "In-memory MySQL-compatible database for Node.js and browser tests",
    "Test MySQL applications without Docker. Try MyLiteDB in your browser, run mysql2 against a temporary server and isolate fixtures with fork().",
  ],
  "GUIDE.html": [
    "MyLiteDB API and supported MySQL statements",
    "Install MyLiteDB, execute SQL, bind parameters and configure test servers and replication clusters.",
  ],
  "docs/testing-patterns.html": [
    "Database testing with forks, sessions and failover",
    "Choose isolated fixtures or shared sessions and test promotion after a simulated primary failure.",
  ],
  "docs/server-performance.html": [
    "MyLiteDB server startup and query benchmarks",
    "Review native server measurements and the setup used to test connection and query performance.",
  ],
  "docs/benchmarks.html": [
    "Database fork and first-write benchmarks",
    "Review historical fork measurements, row counts and first insert costs for MyLiteDB.",
  ],
  "docs/mysql-roadmap.html": [
    "MySQL compatibility roadmap",
    "Review planned and tested areas of MyLiteDB compatibility with MySQL.",
  ],
  "KIT.html": [
    "MyLiteDB schema tools",
    "Review historical SQL DDL Kit compatibility checks against embedded databases.",
  ],
};
const urls = [];
const files = readdirSync(site, { recursive: true })
  .filter((x) => x.endsWith(".html") && !/^google[0-9a-f]+\.html$/.test(x))
  .map((x) => x.replaceAll("\\", "/"))
  .sort();
for (const file of files) {
  const path = file.replace(/index\.html$/, ""),
    url = base + path;
  let html = read(file);
  const [title, desc, group, anchor] = meta.get(file) ??
    fixed[file] ?? [
      file.replace(".html", "").replaceAll("_", " ").toLowerCase(),
      "MyLiteDB project documentation for " +
        file.replace(".html", "").replaceAll("_", " ").toLowerCase() +
        ".",
    ];
  const schema = {
    "@context": "https://schema.org",
    "@type": path ? "TechArticle" : "SoftwareApplication",
    name: title,
    url,
    description: desc,
    ...(path
      ? { headline: title }
      : {
          applicationCategory: "DeveloperApplication",
          operatingSystem: "Windows, macOS, Linux",
          license: "https://opensource.org/license/mit",
        }),
  };
  const crumbs = [
    ["MyLiteDB", base],
    ...(group ? [[group, base + "#" + anchor]] : []),
    [title, url],
  ];
  const trail = {
    "@context": "https://schema.org",
    "@type": "BreadcrumbList",
    itemListElement: crumbs.map(([name, item], i) => ({
      "@type": "ListItem",
      name,
      item,
      position: i + 1,
    })),
  };
  const tags = {
    "og:title": title,
    "og:description": desc,
    "og:type": path ? "article" : "website",
    "og:url": url,
    "og:image": base + "preview.png",
    "og:image:alt": "MyLiteDB inventory fork example",
    "twitter:card": "summary_large_image",
    "twitter:image": base + "preview.png",
    "twitter:title": title,
    "twitter:description": desc,
    description: desc,
  };
  const head = `<title>${esc(title)} · MyLiteDB</title>
<link rel="canonical" href="${url}">
${Object.entries(tags)
  .map(
    ([k, v]) =>
      `<meta ${k.startsWith("og:") ? "property" : "name"}="${k}" content="${esc(v)}">`,
  )
  .join("\n")}
<script type="application/ld+json">${JSON.stringify(path ? [schema, trail] : schema).replaceAll("<", "\\u003c")}</script>`;
  html = html.replace(/<title>[\s\S]*?<\/title>/, () => head);
  if (path && !group)
    html = html.replace(
      /(<main[^>]*>)/,
      `$1<div class="trail">${a("", "MyLiteDB")} / ${a("#guides", "Guides")}</div>`,
    );
  assert(html.includes('rel="canonical" href="' + url + '"'), file);
  save(file, html);
  urls.push(url);
}
assert.equal(new Set(urls).size, files.length);
assert(meta.size === 37 && files.length >= 38);
save(
  "sitemap.xml",
  '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n' +
    urls.map((u) => "<url><loc>" + u + "</loc></url>").join("\n") +
    "\n</urlset>",
);
save(
  "google26e50c0a519cfd2b.html",
  "google-site-verification: google26e50c0a519cfd2b.html",
);
for (const file of files) {
  for (const [, href] of read(file).matchAll(/<a\s[^>]*?href="([^"]+)"/gi)) {
    const u = new URL(href, base + file);
    if (!u.href.startsWith(base)) continue;
    const target =
      decodeURIComponent(u.pathname.slice(root.length)).replace(
        /\/$/,
        "/index.html",
      ) || "index.html";
    if (!meta.has(file) && file !== "index.html" && !target.endsWith(".html"))
      continue;
    assert(existsSync(join(site, target)), file + " links to " + target);
    if (u.hash && (meta.has(file) || file === "index.html"))
      assert(read(target).includes('id="' + u.hash.slice(1) + '"'), href);
  }
}
console.log(
  files.length,
  "canonical pages,",
  evidence.length,
  "Wasm examples checked",
);
