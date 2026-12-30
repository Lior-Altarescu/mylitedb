import { samples } from "./labs.mjs";
const get = (id) => document.getElementById(id);
const mode = get("lab").dataset.mode;
const out = get("result");
const button = (text, action) => {
  const b = document.createElement("button");
  b.textContent = text;
  b.onclick = action;
  return b;
};
function showStock(values) {
  values.forEach((v, i) => {
    const el = get("stock" + i);
    if (el) el.textContent = v;
  });
}
function simulate() {
  let stage = 0;
  const states = [
    ["Sell 10 books", 100, 100, "Both nodes have the same inventory."],
    [
      "Stop writer",
      90,
      90,
      "The sale reached the replica. It is ready to take over.",
    ],
    [
      "Promote replica",
      "Offline",
      90,
      "Writes are paused. Promote the synchronized replica.",
    ],
    ["Sell 5 more", "Offline", 90, "The application now writes to node B."],
    [
      "Recover A",
      "Offline",
      85,
      "Node B committed the sale. Bring A back as a replica.",
    ],
    [
      "Start again",
      85,
      85,
      "Node A caught up with B. Both nodes hold the new stock.",
    ],
  ];
  function paint() {
    const [action, a, b, message] = states[stage];
    get("role0").textContent =
      "A · " + (stage < 2 ? "Writer" : stage === 5 ? "Replica" : "Offline");
    get("role1").textContent = "B · " + (stage < 3 ? "Replica" : "Writer");
    showStock([a, b]);
    out.textContent = message;
    get("run").textContent = action;
  }
  get("run").onclick = () => {
    stage = (stage + 1) % states.length;
    paint();
  };
  get("reset").onclick = () => {
    stage = 0;
    paint();
  };
  paint();
}
function render(r) {
  if (!r.rows) {
    const p = document.createElement("p");
    p.textContent = "Affected rows: " + (r.affectedRows ?? 0);
    out.append(p);
    return;
  }
  const table = document.createElement("table");
  const caption = table.createCaption();
  caption.textContent =
    r.count > 100
      ? "First 100 of " + r.count + " rows"
      : r.count + (r.count === 1 ? " row" : " rows");
  if (r.rows.length) {
    const fields = Object.keys(r.rows[0]);
    const tr = table.createTHead().insertRow();
    for (const f of fields) {
      const th = document.createElement("th");
      th.textContent = f;
      tr.append(th);
    }
    const body = table.createTBody();
    for (const row of r.rows) {
      const line = body.insertRow();
      for (const f of fields)
        line.insertCell().textContent =
          typeof row[f] === "object" ? JSON.stringify(row[f]) : String(row[f]);
    }
  }
  out.append(table);
}
function start() {
  const editor = get("sql"),
    choice = get("target"),
    buttons = get("commands");
  let worker, timer;
  const initial = mode === "forks" ? 1 : 0;
  const example =
    mode === "forks"
      ? "UPDATE books SET stock = stock - 10 WHERE id = 1;\nSELECT * FROM books;"
      : samples[0][1];
  function cancel() {
    clearTimeout(timer);
    worker?.terminate();
    worker = null;
  }
  function busy(value) {
    get("run").disabled = value;
    choice.disabled = value;
    buttons.querySelectorAll("button").forEach((b) => (b.disabled = value));
  }
  function run(sql) {
    if (get("run").disabled) return;
    if (!sql.trim()) {
      out.textContent = "Enter a SQL statement.";
      return;
    }
    busy(true);
    const w = (worker ??= new Worker(new URL("./worker.mjs", import.meta.url), {
      type: "module",
    }));
    out.textContent = "Running locally…";
    function fail(message) {
      if (w !== worker) return;
      cancel();
      busy(false);
      out.textContent = message;
      showStock(["—", "—", "—"]);
    }
    timer = setTimeout(
      () =>
        fail("Time limit reached. The next run starts with a fresh fixture."),
      20000,
    );
    w.onerror = () => fail("Engine unavailable. Reload or reset the example.");
    w.onmessage = ({ data }) => {
      if (w !== worker) return;
      clearTimeout(timer);
      busy(false);
      if (data.error) {
        out.textContent =
          data.error +
          " Earlier statements may have run. Reset to restore stock.";
        showStock(["—", "—", "—"]);
        return;
      }
      showStock(data.stock);
      out.replaceChildren();
      data.results.forEach(render);
    };
    w.postMessage({ mode, sql, index: Number(choice.value) });
  }
  function reset() {
    cancel();
    busy(false);
    choice.value = String(initial);
    editor.value = example;
    run(samples[0][1]);
  }
  get("run").onclick = () => run(editor.value);
  get("reset").onclick = reset;
  editor.onkeydown = (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      run(editor.value);
    }
  };
  choice.onchange = () => run(samples[0][1]);
  if (mode === "transactions") {
    for (const command of [
      "BEGIN",
      "UPDATE books SET stock = stock - 5 WHERE id = 1",
      "SAVEPOINT sale",
      "ROLLBACK TO sale",
      "ROLLBACK",
      "COMMIT",
    ]) {
      buttons.append(
        button(command.startsWith("UPDATE") ? "Sell 5" : command, () => {
          editor.value = command + ";\n" + samples[0][1];
          run(editor.value);
        }),
      );
    }
  } else if (mode === "forks") {
    for (const [i, n] of [
      [1, 10],
      [2, 30],
    ])
      buttons.append(
        button("Sell " + n + " in " + (i === 1 ? "A" : "B"), () => {
          choice.value = String(i);
          editor.value =
            "UPDATE books SET stock = stock - " +
            n +
            " WHERE id = 1;\n" +
            samples[0][1];
          run(editor.value);
        }),
      );
  } else if (mode === "compatibility") {
    const filter = get("filter");
    function search() {
      const q = filter.value.toLowerCase();
      let found = 0;
      for (const row of document.querySelectorAll("[data-example-id]")) {
        row.hidden = !samples[row.dataset.exampleId]
          .join(" ")
          .toLowerCase()
          .includes(q);
        if (!row.hidden) found++;
      }
      get("matches").textContent = found + " examples";
    }
    filter.oninput = search;
    for (const b of document.querySelectorAll("[data-example-id] button"))
      b.onclick = () => {
        if (get("run").disabled) return;
        editor.value = samples[b.parentElement.dataset.exampleId][1];
        run(editor.value);
        editor.focus();
      };
    search();
  } else
    for (const [name, sql] of samples.slice(0, 5))
      buttons.append(
        button(name, () => {
          editor.value = sql;
          run(sql);
        }),
      );
  reset();
}
if (mode === "failover") simulate();
else start();
