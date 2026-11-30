const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const icon = (id) => `<svg><use href="#${id}"/></svg>`;
const loaderIcon = { Vanilla: "vanilla", Fabric: "fabric", Quilt: "quilt", Forge: "forge", NeoForge: "neoforge", Rust: "rust" };
const noMods = ["Vanilla", "Rust"];

let instances = [];
let selected = null;
let filter = "All";
let query = "";
let source = "modrinth";
let kind = "mod";
let timer;
let seq = 0;

function ago(ts) {
  if (!ts) return "Never";
  const m = Math.floor((Date.now() / 1000 - ts) / 60);
  if (m < 1) return "Just now";
  if (m < 60) return `${m} min ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} hours ago`;
  const d = Math.floor(h / 24);
  return d === 1 ? "Yesterday" : `${d} days ago`;
}

function hm(s) {
  return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

let stickyUntil = 0;

function say(text, bad) {
  if (bad) stickyUntil = Date.now() + 6000;
  const el = $("status");
  el.textContent = text;
  el.classList.toggle("bad", !!bad);
}

function ready(shown) {
  if (Date.now() < stickyUntil) return;
  say(shown === instances.length ? `Ready, ${instances.length} instances` : `Ready, ${shown} of ${instances.length} instances`);
}

function visible() {
  return instances.filter(
    (d) =>
      (filter === "All" || (filter === "Rust" ? d.loader === "Rust" : d.loader !== "Rust")) &&
      d.name.toLowerCase().includes(query.toLowerCase())
  );
}

function activeName() {
  const a = accts.accounts.find((x) => x.id === accts.active);
  return a ? a.name : "Signed out";
}

function renderLibrary() {
  const rows = visible();
  if (rows.length && !rows.some((r) => r.name === selected)) selected = rows[0].name;
  $("list").innerHTML = rows.length
    ? rows
        .map((d) => {
          const hot = d.loader === "Rust" ? " hot" : "";
          return `<button class="row" data-name="${esc(d.name)}" aria-current="${d.name === selected}">
            <span class="name"><i class="thumb${hot}">${icon(loaderIcon[d.loader])}</i>${esc(d.name)}${d.state !== "idle" ? `<em class="live">${d.state === "running" ? "Running" : "Starting"}</em>` : ""}</span>
            <span><em class="ver">${esc(d.version)}</em></span>
            <span class="pill${hot}">${icon(loaderIcon[d.loader])}${esc(d.loader)}</span>
            <span class="num">${d.mods}</span>
            <span class="dim">${ago(d.last_played)}</span>
          </button>`;
        })
        .join("")
    : `<p class="empty">${instances.length ? "No instances match. Clear the search or pick another filter." : "No instances yet. Use New instance to create one."}</p>`;
  ready(rows.length);
  if ($("inspector").contains(document.activeElement) && document.activeElement.tagName === "SELECT") return;
  const d = instances.find((i) => i.name === selected);
  if (!rows.length || !d) {
    $("inspector").innerHTML = "";
    return;
  }
  const hot = d.loader === "Rust" ? " hot" : "";
  $("inspector").innerHTML = `
    <div class="ihead">
      <i class="thumb big${hot}">${icon(loaderIcon[d.loader])}</i>
      <div><h2>${esc(d.name)}</h2><p>${esc(d.version)} on ${esc(d.loader)}</p></div>
    </div>
    ${d.state === "running" ? '<button class="launch stop" data-act="stop">Stop</button>' : `<button class="launch" data-act="launch" ${d.state === "starting" ? "disabled" : ""}>${d.state === "starting" ? "Starting" : "Launch"}</button>`}
    <div class="actions">
      <button data-act="mods">${icon("mods")}Add mods</button>
      <button data-act="folder">${icon("folder")}Open folder</button>
    </div>
    <dl>
      <dt>Memory</dt><dd>${(d.ram_mb / 1024).toFixed(0)} GB</dd>
      <dt>Location</dt><dd class="path">${esc(d.path)}</dd>
      <dt>Account</dt><dd><select data-act="account">
        <option value="">${esc(activeName())} (default)</option>
        ${accts.accounts.map((a) => `<option value="${esc(a.id)}" ${a.id === d.account ? "selected" : ""}>${esc(a.name)}</option>`).join("")}
      </select></dd>
      <dt>Mods</dt><dd>${d.mods}</dd>
      <dt>Playtime</dt><dd>${hm(d.playtime_secs)}</dd>
      <dt>Last played</dt><dd>${ago(d.last_played)}</dd>
    </dl>`;
}

async function refresh() {
  try {
    instances = await invoke("list_instances");
  } catch (err) {
    say(String(err), true);
    return;
  }
  renderLibrary();
  fillTargets();
}

function fillTargets() {
  const cur = $("target").value || selected;
  const mine = instances.filter((i) => !noMods.includes(i.loader));
  $("target").innerHTML = mine.map((i) => `<option value="${esc(i.name)}">${esc(i.name)}</option>`).join("");
  if (mine.some((i) => i.name === cur)) $("target").value = cur;
}

function show(view) {
  document.querySelectorAll(".view").forEach((v) => (v.hidden = v.id !== `v-${view}`));
  document.querySelectorAll("[data-view]").forEach((b) => b.classList.toggle("on", b.dataset.view === view));
  if (view === "library") renderLibrary();
  if (view === "browse") {
    fillTargets();
    if (selected && [...$("target").options].some((o) => o.value === selected)) $("target").value = selected;
    search();
  }
  if (view === "settings") loadSettings();
  if (view === "experimental") loadExperimental();
}

async function search() {
  const box = $("results");
  $("target").closest("label").hidden = kind === "modpack";
  if (kind === "mod" && !$("target").value) {
    box.innerHTML = '<p class="empty">Create a Fabric or NeoForge instance first, then pick it here.</p>';
    return;
  }
  box.innerHTML = '<p class="empty">Searching</p>';
  const mine = ++seq;
  try {
    const hits = await invoke("search_mods", { source, query: $("msearch").value, instance: $("target").value, kind });
    if (mine !== seq) return;
    box.innerHTML = hits.length
      ? hits
          .map(
            (h) => `<div class="hit">
              ${h.icon ? `<img src="${esc(h.icon)}" alt="" width="32" height="32">` : '<i class="thumb big"></i>'}
              <div class="htext"><b>${esc(h.title)}</b><span class="dim">${esc(h.summary)}</span></div>
              <span class="num dim">${Intl.NumberFormat("en", { notation: "compact" }).format(h.downloads)}</span>
              <button class="new" data-id="${esc(h.id)}" data-title="${esc(h.title)}">Install</button>
            </div>`
          )
          .join("")
      : '<p class="empty">No mods found for this version and loader.</p>';
  } catch (e) {
    if (mine === seq) box.innerHTML = `<p class="empty">${esc(e)}</p>`;
  }
}

async function loadGlobals(onlyMods) {
  let g;
  try {
    g = await invoke("get_globals");
  } catch (err) {
    say(String(err), true);
    return;
  }
  if (!onlyMods) {
    const f = $("game-form").elements;
    for (const k of ["sensitivity", "render_distance", "simulation_distance", "fov", "max_fps", "gui_scale"]) f[k].value = g.game[k] ?? "";
    for (const k of ["vsync", "fullscreen"]) f[k].value = g.game[k] === null || g.game[k] === undefined ? "" : String(g.game[k]);
  }
  $("gmods").innerHTML = g.mods.length
    ? g.mods.map((m) => `<li><span class="aname">${esc(m.title)}</span><span class="dim">${m.kind === "file" ? "File" : "Modrinth"}</span><button class="new" data-rk="${esc(m.kind)}" data-rid="${esc(m.id)}">Remove</button></li>`).join("")
    : '<li class="dim">None yet</li>';
}

async function gsearch() {
  const box = $("gresults");
  const q = $("gsearch").value.trim();
  if (!q) {
    box.innerHTML = "";
    return;
  }
  try {
    const hits = await invoke("search_mods", { source: "modrinth", query: q, instance: "", kind: "anymod" });
    box.innerHTML = hits
      .slice(0, 8)
      .map(
        (h) => `<div class="hit">
          ${h.icon ? `<img src="${esc(h.icon)}" alt="" width="32" height="32">` : '<i class="thumb big"></i>'}
          <div class="htext"><b>${esc(h.title)}</b><span class="dim">${esc(h.summary)}</span></div>
          <span></span>
          <button class="new" data-gid="${esc(h.id)}" data-gtitle="${esc(h.title)}">Add</button>
        </div>`
      )
      .join("");
  } catch (err) {
    box.innerHTML = `<p class="empty">${esc(err)}</p>`;
  }
}

function loadSettings() {
  loadGlobals();
}

async function loadExperimental() {
  let s;
  try {
    s = await invoke("get_status");
  } catch (err) {
    say(String(err), true);
    return;
  }
  for (const k of ["horizon", "pomme"]) {
    $(`${k}-launch`).disabled = !s[`${k}_installed`];
    const ib = document.querySelector(`#v-experimental button[data-act="install"][data-client="${k}"]`);
    ib.textContent = s[`${k}_installed`] ? "Reinstall" : "Install";
    ib.dataset.force = s[`${k}_installed`] ? "1" : "";
  }
  if (!s.horizon_path && !autoHorizon) {
    autoHorizon = true;
    say("Installing Horizon");
    invoke("install_client", { which: "horizon", force: false })
      .then((m) => {
        say(m);
        loadExperimental();
      })
      .catch((err) => say(String(err), true));
  }
}

document.querySelector(".side").addEventListener("click", (e) => {
  const b = e.target.closest("[data-view]");
  if (b) show(b.dataset.view);
});

$("list").addEventListener("click", (e) => {
  const row = e.target.closest(".row");
  if (!row) return;
  selected = row.dataset.name;
  renderLibrary();
});

$("inspector").addEventListener("click", async (e) => {
  const act = e.target.closest("[data-act]")?.dataset.act;
  if (!act) return;
  try {
    if (act === "launch") {
      const btn = e.target.closest("[data-act]");
      btn.disabled = true;
      try {
        await invoke("launch", { name: selected });
        say(`Launched ${selected}`);
        await refresh();
      } finally {
        btn.disabled = false;
      }
    }
    if (act === "folder") await invoke("open_folder", { name: selected });
    if (act === "stop") await invoke("stop_instance", { name: selected });
    if (act === "mods") {
      const cur = instances.find((i) => i.name === selected);
      if (cur && noMods.includes(cur.loader)) {
        say(`${cur.loader} instances can't use mods. Make a Fabric, Quilt, Forge or NeoForge instance.`, true);
        return;
      }
      show("browse");
      document.querySelectorAll("#nav [data-view]").forEach((b) => b.classList.toggle("on", b.dataset.view === "browse"));
    }
  } catch (err) {
    say(String(err), true);
  }
});

$("inspector").addEventListener("change", async (e) => {
  if (e.target.dataset.act !== "account") return;
  try {
    await invoke("set_instance_account", { name: selected, account: e.target.value });
    await refresh();
  } catch (err) {
    say(String(err), true);
  }
});

$("tabs").addEventListener("click", (e) => {
  if (e.target.tagName !== "BUTTON") return;
  const prev = document.querySelector("#tabs .on");
  prev.classList.remove("on");
  prev.setAttribute("aria-pressed", "false");
  e.target.classList.add("on");
  e.target.setAttribute("aria-pressed", "true");
  filter = e.target.textContent;
  renderLibrary();
});

$("search").addEventListener("input", (e) => {
  query = e.target.value;
  renderLibrary();
});

$("kinds").addEventListener("click", (e) => {
  if (!e.target.dataset.kind) return;
  const prev = document.querySelector("#kinds .on");
  prev.classList.remove("on");
  prev.setAttribute("aria-pressed", "false");
  e.target.classList.add("on");
  e.target.setAttribute("aria-pressed", "true");
  kind = e.target.dataset.kind;
  search();
});

$("msearch").addEventListener("input", () => {
  clearTimeout(timer);
  timer = setTimeout(search, 350);
});
$("target").addEventListener("change", search);

$("results").addEventListener("click", async (e) => {
  const btn = e.target.closest("button[data-id]");
  if (!btn) return;
  btn.disabled = true;
  say(`Installing ${btn.dataset.title}`);
  try {
    if (kind === "modpack") {
      say(await invoke("install_pack", { source, id: btn.dataset.id, title: btn.dataset.title }));
    } else {
      say(`Installed ${await invoke("install_mod", { source, id: btn.dataset.id, instance: $("target").value })}`);
    }
    btn.textContent = "Installed";
    instances = await invoke("list_instances");
    renderLibrary();
  } catch (err) {
    say(String(err), true);
    btn.disabled = false;
  }
});

$("import").addEventListener("click", async () => {
  say("Choose a .mrpack file");
  try {
    const msg = await invoke("import_mrpack");
    say(msg || "No file chosen");
    await refresh();
  } catch (err) {
    say(String(err), true);
  }
});

$("game-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target.elements;
  const num = (k) => (f[k].value === "" ? null : Number(f[k].value));
  const flag = (k) => (f[k].value === "" ? null : f[k].value === "true");
  const game = {
    sensitivity: num("sensitivity"),
    render_distance: num("render_distance"),
    simulation_distance: num("simulation_distance"),
    fov: num("fov"),
    max_fps: num("max_fps"),
    gui_scale: num("gui_scale"),
    vsync: flag("vsync"),
    fullscreen: flag("fullscreen"),
  };
  try {
    await invoke("save_game", { game });
    say("Saved game settings");
  } catch (err) {
    say(String(err), true);
  }
});

$("gmods").addEventListener("click", async (e) => {
  const kind = e.target.dataset.rk;
  if (kind === undefined) return;
  try {
    await invoke("remove_global_mod", { kind, id: e.target.dataset.rid });
  } catch (err) {
    say(String(err), true);
  }
  loadGlobals(true);
});

$("gfiles").addEventListener("click", async () => {
  try {
    const n = await invoke("add_global_files");
    if (n) say(`Added ${n} mod file${n === 1 ? "" : "s"}`);
  } catch (err) {
    say(String(err), true);
  }
  loadGlobals(true);
});

let gtimer;
$("gsearch").addEventListener("input", () => {
  clearTimeout(gtimer);
  gtimer = setTimeout(gsearch, 350);
});

$("gresults").addEventListener("click", async (e) => {
  const btn = e.target.closest("button[data-gid]");
  if (!btn) return;
  try {
    await invoke("add_global_modrinth", { id: btn.dataset.gid, title: btn.dataset.gtitle });
    btn.textContent = "Added";
    btn.disabled = true;
  } catch (err) {
    say(String(err), true);
  }
  loadGlobals(true);
});

let vseq = 0;
let autoHorizon = false;

async function loadVersions() {
  const sel = $("newform").elements.version;
  const mine = ++vseq;
  sel.innerHTML = '<option value="">Loading versions</option>';
  try {
    const list = await invoke("list_versions", { loader: $("newform").elements.loader.value });
    if (mine !== vseq) return;
    sel.innerHTML = list.map((v) => `<option>${esc(v)}</option>`).join("") || '<option value="">No versions found</option>';
  } catch (err) {
    if (mine !== vseq) return;
    sel.innerHTML = '<option value="">Could not load versions</option>';
    say(String(err), true);
  }
}

$("new").addEventListener("click", () => {
  $("newdlg").showModal();
  loadVersions();
});
$("newform").elements.loader.addEventListener("change", loadVersions);
$("cancel").addEventListener("click", () => $("newdlg").close());
$("newform").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  const submit = e.submitter;
  if (submit) submit.disabled = true;
  try {
    await invoke("create_instance", { name: f.get("name"), version: f.get("version"), loader: f.get("loader") });
    selected = f.get("name").trim();
    e.target.reset();
    $("newdlg").close();
    await refresh();
  } catch (err) {
    say(String(err), true);
  } finally {
    if (submit) submit.disabled = false;
  }
});

$("v-experimental").addEventListener("click", async (e) => {
  const b = e.target.closest("button[data-act]");
  if (!b) return;
  const which = b.dataset.client;
  try {
    if (b.dataset.act === "install") {
      b.disabled = true;
      try {
        say(await invoke("install_client", { which, force: b.dataset.force === "1" }));
      } finally {
        b.disabled = false;
      }
      loadExperimental();
    }
    if (b.dataset.act === "launch") {
      await invoke("launch_client", { which });
      say(`Started ${which === "pomme" ? "Pomme" : "Horizon"}`);
    }
  } catch (err) {
    say(String(err), true);
  }
});

document.addEventListener("click", (e) => {
  const a = e.target.closest("a[data-url]");
  if (!a) return;
  e.preventDefault();
  invoke("open_url", { url: a.dataset.url }).catch((err) => say(String(err), true));
});

let accts = { accounts: [], active: "", ms_ready: false };

function acctMsg(text) {
  $("acct-msg").textContent = text || "";
}

function renderAccounts() {
  const none = !accts.accounts.length;
  $("acct-title").textContent = none ? "Choose how to play" : "Accounts";
  $("acct-close").hidden = none;
  $("offline-form").hidden = !accts.owns;
  $("offline-lock").hidden = accts.owns;
  $("acct-list").innerHTML = accts.accounts
    .map(
      (a) => `<li><span class="aname">${esc(a.name)}</span><span class="dim">${a.kind === "microsoft" ? "Microsoft" : "Offline"}</span>
        ${a.id === accts.active ? '<span class="dim">In use</span>' : `<button class="new" data-use="${esc(a.id)}">Use</button>`}
        <button class="new" data-del="${esc(a.id)}">Remove</button></li>`
    )
    .join("");
}

async function loadAccounts() {
  try {
    accts = await invoke("list_accounts");
  } catch (err) {
    say(String(err), true);
    return accts;
  }
  const cur = accts.accounts.find((x) => x.id === accts.active);
  $("acct-name").textContent = cur ? cur.name : "Sign in";
  renderAccounts();
  return accts;
}

$("acct-btn").addEventListener("click", () => {
  acctMsg("");
  $("acctdlg").showModal();
});
$("acctdlg").addEventListener("cancel", (e) => {
  if (!accts.accounts.length) e.preventDefault();
});
$("acct-close").addEventListener("click", () => $("acctdlg").close());

$("acct-list").addEventListener("click", async (e) => {
  const use = e.target.dataset.use;
  const del = e.target.dataset.del;
  try {
    if (use) await invoke("set_active", { id: use });
    if (del) await invoke("remove_account", { id: del });
  } catch (err) {
    acctMsg(String(err));
  }
  await loadAccounts();
});

$("offline-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    await invoke("add_offline", { name: new FormData(e.target).get("name") });
    e.target.reset();
    acctMsg("");
    await loadAccounts();
    $("acctdlg").close();
  } catch (err) {
    acctMsg(String(err));
  }
});

$("ms-btn").addEventListener("click", async () => {
  if (!accts.ms_ready) {
    acctMsg("Microsoft sign-in isn't available in this build. Use offline for now.");
    return;
  }
  acctMsg("");
  $("ms-btn").disabled = true;
  $("ms-btn").textContent = "Waiting for the Microsoft window";
  try {
    await invoke("ms_login");
    await loadAccounts();
    $("acctdlg").close();
  } catch (err) {
    acctMsg(String(err));
  } finally {
    $("ms-btn").disabled = false;
    $("ms-btn").textContent = "Sign in with Microsoft";
  }
});

refresh();
loadAccounts().then((a) => {
  if (!a.accounts.length) $("acctdlg").showModal();
});

window.__TAURI__.event.listen("progress", (e) => say(e.payload));
window.__TAURI__.event.listen("note", (e) => say(e.payload, true));
window.__TAURI__.event.listen("instances-changed", () => refresh());
