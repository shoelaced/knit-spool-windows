// Knit Spool tray app UI. Every dynamic value is set with textContent; the only markup inserted
// is the QR code SVG, which the app generates itself and is parsed as SVG, not HTML.
"use strict";

const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const $ = (id) => document.getElementById(id);

let status = null;
let settings = null;
let connection = null;
let logKind = "spool";
let pollTimer = null;
let conn = null; // Tailscale, Funnel and the outside check, from the tray's last run (every 5 minutes)

// ---------- helpers ----------

function toast(text, isError = false) {
  const t = $("toast");
  t.textContent = text;
  t.classList.toggle("error", isError);
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), isError ? 6000 : 2600);
}

function errText(e) {
  return typeof e === "string" ? e : (e && e.message) || String(e);
}

async function busy(btn, fn) {
  btn.classList.add("busy");
  btn.disabled = true;
  try {
    return await fn();
  } finally {
    btn.classList.remove("busy");
    btn.disabled = false;
  }
}

const nf = new Intl.NumberFormat();
function num(n) {
  return n == null ? "—" : nf.format(n);
}
function bytes(n) {
  if (n == null) return "—";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return `${n < 10 && i > 0 ? n.toFixed(1) : Math.round(n)} ${u[i]}`;
}
function duration(s) {
  if (s == null) return "—";
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  if (d) return `${d} d ${h} h`;
  if (h) return `${h} h ${m} min`;
  if (m) return `${m} min`;
  return `${s} s`;
}
function date(iso) {
  if (!iso) return null;
  const d = new Date(iso);
  return isNaN(d) ? null : d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}
async function copy(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied`);
  } catch {
    toast("Couldn't copy to the clipboard", true);
  }
}
function setSvg(container, svgText) {
  const doc = new DOMParser().parseFromString(svgText, "image/svg+xml");
  const svg = doc.documentElement;
  container.replaceChildren();
  if (svg && svg.nodeName.toLowerCase() === "svg") {
    svg.querySelectorAll("script, foreignObject").forEach((n) => n.remove());
    container.appendChild(document.importNode(svg, true));
  }
}
function setDot(el, kind) {
  el.className = el.classList.contains("pulse") ? `pulse ${kind}` : `dot ${kind}`;
}

// ---------- navigation ----------

function show(view) {
  document.querySelectorAll(".view").forEach((v) => (v.hidden = v.id !== `view-${view}`));
  document.querySelectorAll(".nav-item").forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  if (view === "share") loadConnection();
  if (view === "settings") loadSettings();
  if (view === "logs") loadLogs();
  if (view === "about") loadAbout();
}
document.querySelectorAll(".nav-item").forEach((b) => b.addEventListener("click", () => show(b.dataset.view)));
document.querySelectorAll("[data-page]").forEach((b) =>
  b.addEventListener("click", () => invoke("open_page", { page: b.dataset.page }).catch((e) => toast(errText(e), true)))
);

// ---------- overview ----------

const plural = (n, w) => `${n} ${w}${n === 1 ? "" : "s"}`;

const ADDRESS_CHANGED = "Your public address changed. Share the new invite with your phones.";

// What phones connect to; the port shows only when it isn't the usual one.
function publicAddress(s) {
  if (!s?.public_host) return null;
  return s.public_port && s.public_port !== 443 ? `${s.public_host}:${s.public_port}` : s.public_host;
}

// Publishes the spool. `changed` says that phones need the new address.
async function publish() {
  const before = publicAddress(await invoke("get_settings").catch(() => null));
  const address = await invoke("tailscale_publish");
  return { address, changed: !!before && before !== address };
}

// The problem to show, in the same order as the tray icon: kind "warn" (amber) or "bad" (red).
// fix: the banner's line; signin, funnel, recheck: which banner buttons apply; setup: the label of
// the button that opens setup at the public address.
function problem(s) {
  if (!s) return { kind: "warn", title: "The background service isn't running", msg: "Reinstall Knit Spool, or start the \"Knit Spool\" service in Windows Services." };
  switch (s.spool_state) {
    case "running": break;
    case "starting": return { kind: "warn", title: "Starting…", msg: s.message || "" };
    case "restarting": return { kind: "warn", title: "Restarting…", msg: s.message || "" };
    case "updating": return { kind: "warn", title: "Installing an update…", msg: s.message || "" };
    case "stopped": return { kind: "warn", title: "The spool is stopped", msg: s.message || "Use Restart spool to start it again." };
    default: return { kind: "warn", title: "The spool isn't running", msg: s.message || "See Logs for details." };
  }
  if (s.network === "firewall_off") return { kind: "warn", title: "Windows Firewall is off", msg: "Your spool still asks for its access key, but turn Windows Firewall back on to keep other devices on your network away from it. If another security app manages your firewall, check that it blocks incoming connections." };
  if (s.network === "rule_missing") return { kind: "warn", title: "A firewall rule is missing", msg: "One of Knit Spool's Windows Firewall rules was removed or changed. Run the Knit Spool installer again to put it back; your settings and messages are kept." };
  if (!s.public_host) return { kind: "warn", title: "Running, not published yet", msg: "Phones can't reach it until it has a public address.", fix: "Your spool has no public address yet. Setup takes you through it.", setup: "Finish setup" };
  const ts = conn?.tailscale;
  const cant = "Phones can't reach your spool";
  switch (ts?.state) {
    case "not_installed": return { kind: "warn", title: cant, msg: "Tailscale isn't installed on this PC. Setup can install it and connect your spool again.", fix: "Tailscale isn't installed on this PC.", setup: "Set up Tailscale" };
    case "not_running": return { kind: "warn", title: cant, msg: "Tailscale isn't running or is switched off. Open Tailscale from the Start menu and connect.", fix: "Open Tailscale from the Start menu and make sure it's connected." };
    case "signed_out": return { kind: "warn", title: cant, msg: "Tailscale is signed out. Sign in again to bring your public address back.", fix: "Tailscale needs you to sign in again.", signin: true };
    case "expired": return { kind: "warn", title: cant, msg: "Your Tailscale sign-in has expired. Sign in again to bring your public address back.", fix: "Tailscale needs you to sign in again.", signin: true };
    case "funnel_off": return { kind: "warn", title: cant, msg: "Tailscale Funnel, which publishes your spool to the internet, has been switched off.", fix: "Turn Funnel back on to publish your spool again.", funnel: true };
  }
  if (conn?.reach?.state === "blocked") {
    const msg = conn.vpn
      ? `${conn.vpn} is running and is most likely blocking the connection. Allow Tailscale through it (split tunneling), or turn it off. (${conn.reach.detail})`
      : `Something on this PC, such as a VPN or firewall, is blocking the connection. (${conn.reach.detail})`;
    return { kind: "bad", title: "Phones are blocked", msg, fix: "Phones can't get through to your spool right now.", recheck: true };
  }
  if (ts?.state === "expiring_soon") {
    return { kind: "warn", title: `Tailscale sign-in expires in ${plural(ts.days, "day")}`, msg: "Sign in again now so phones can keep reaching your spool.", fix: `Tailscale sign-in expires in ${plural(ts.days, "day")}. Sign in again now so phones can keep reaching your spool.`, signin: true };
  }
  if (s.update?.problem) return { kind: "warn", title: "A spool update couldn't be installed", msg: s.update.problem };
  const st = s.stability || {};
  if (st.warning) return { kind: "warn", title: st.disk_free_bytes != null && st.disk_free_bytes < 1073741824 ? "Your drive is nearly full" : "Something keeps crashing", msg: st.warning, logs: true };
  return null;
}

function describe(s) {
  const p = problem(s);
  if (p) return p;
  const note = conn?.reach?.state === "unknown" ? ` Couldn't check the public address just now: ${conn.reach.detail}.` : "";
  return { kind: "ok", title: "Running", msg: (s.message || "Your spool is online and accepting phones.") + note };
}

function renderStatus() {
  const s = status;
  const d = describe(s);
  setDot($("hero-dot"), d.kind);
  setDot($("side-dot"), d.kind);
  $("hero-title").textContent = d.title;
  $("hero-msg").textContent = d.msg;
  $("side-state").textContent = d.title;
  $("hero-host").textContent = s?.public_address || "Not set up";
  $("btn-copy-host").hidden = !s?.public_host;
  $("hero-version").textContent = s?.spool_version || "—";
  $("hero-uptime").textContent = s?.spool_state === "running" ? duration(s.uptime_secs) : "—";

  // The banner carries the buttons that fix a problem; the status card explains it.
  const fixable = d.fix ? d : null;
  $("ts-banner").hidden = !fixable;
  $("ts-banner").classList.toggle("bad", d.kind === "bad");
  if (fixable) $("ts-text").textContent = d.fix;
  $("btn-ts-signin").hidden = !fixable?.signin;
  $("btn-ts-setup").hidden = !fixable?.setup;
  $("btn-ts-setup").textContent = fixable?.setup || "";
  $("btn-ts-funnel").hidden = !fixable?.funnel;
  $("btn-ts-recheck").hidden = !fixable?.recheck;

  const m = s?.metrics;
  const l = s?.lifetime;
  $("t-phones").textContent = m ? num(m.connections) : "—";
  $("t-convs").textContent = m ? num(m.conversations) : "—";
  $("t-stored").textContent = m ? `${bytes(m.stored_bytes)} stored` : "— stored";
  $("t-received").textContent = m ? num(m.messages_received) : "—";
  $("t-received-all").textContent = l ? `${num(l.messages_received)} all time` : "";
  $("t-delivered").textContent = m ? num(m.messages_delivered) : "—";
  $("t-delivered-all").textContent = l ? `${num(l.messages_delivered)} all time` : "";
  $("t-sent").textContent = m ? bytes(m.bytes_sent) : "—";
  $("t-sent-all").textContent = l ? `${bytes(l.bytes_sent)} all time` : "";
  $("t-memory").textContent = s?.memory_bytes ? bytes(s.memory_bytes) : "—";
  $("t-disk").textContent = m?.store_file_bytes != null ? `${bytes(m.store_file_bytes)} on disk` : "— on disk";

  const u = s?.update;
  let text = u?.last_result || "Spool updates are checked once a day.";
  if (u?.last_checked) text += ` Last checked ${date(u.last_checked)}.`;
  $("update-text").textContent = text;
  const newer = u?.latest_version && s?.spool_version && u.latest_version !== s.spool_version;
  $("btn-install-update").hidden = !(newer && (u.state === "waiting" || u.state === "error"));
  if (newer) $("btn-install-update").textContent = `Install ${u.latest_version} now`;
}

async function refresh(checkTailscale = false) {
  try {
    status = await invoke("service_status");
  } catch {
    status = null;
  }
  if (status?.public_host) {
    try { conn = await invoke("connectivity", { refresh: checkTailscale }); } catch { conn = null; }
  } else {
    conn = null;
  }
  renderStatus();
}

$("btn-ts-setup").addEventListener("click", () => openWizard("tailscale"));
$("btn-ts-funnel").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      const { changed } = await publish();
      await refresh(true);
      if (changed) return toast(ADDRESS_CHANGED, true);
      toast(problem(status) ? "Funnel is on; still checking the connection…" : "Funnel is back on");
    } catch (err) {
      toast(errText(err), true);
    }
  })
);
$("btn-ts-recheck").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    await refresh(true);
    toast(problem(status)?.kind === "bad" ? "Still blocked" : "Phones can get through again");
  })
);
$("btn-ts-signin").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      await invoke("tailscale_login");
      toast("Finish signing in in your browser");
      // Look again every few seconds for two minutes, until Tailscale says it's signed in.
      for (let i = 0; i < 40; i++) {
        await new Promise((r) => setTimeout(r, 3000));
        await refresh(true);
        if (!problem(status)?.signin) break;
      }
    } catch (err) {
      toast(errText(err), true);
    }
  })
);

function startPolling() {
  clearInterval(pollTimer);
  refresh();
  pollTimer = setInterval(refresh, 3000);
}

$("btn-restart").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("restart_spool"); toast("Restarting the spool…"); } catch (err) { toast(errText(err), true); }
  })
);
$("btn-copy-host").addEventListener("click", () => status?.public_address && copy(status.public_address, "Address"));
$("btn-check-updates").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("check_updates"); toast("Checking for updates…"); } catch (err) { toast(errText(err), true); }
  })
);
$("btn-install-update").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("install_update_now"); toast("Installing the update. Phones reconnect by themselves."); } catch (err) { toast(errText(err), true); }
  })
);

// ---------- connect phones ----------

async function loadConnection() {
  try {
    connection = await invoke("connection_info");
  } catch (e) {
    connection = null;
    toast(errText(e), true);
  }
  $("share-missing").hidden = !!connection;
  $("share-ready").hidden = !connection;
  if (!connection) return;
  setSvg($("qr"), connection.qr_svg);
  $("btn-finish-rotate").hidden = !connection.rotating;
  $("btn-rotate").hidden = connection.rotating;
  $("rotation-text").textContent = connection.rotating
    ? "A new key is active and shown here. The old key still works. When every phone has been re-added with this code, turn the old key off."
    : "If a link reached someone it shouldn't have, change the key. The old key keeps working until you finish, so you can update your phones first.";
}
$("btn-copy-invite").addEventListener("click", () => connection && copy(connection.invite, "Invite link"));
$("btn-copy-url").addEventListener("click", () => connection && copy(connection.url, "Spool address"));
$("btn-share-setup").addEventListener("click", () => openWizard("tailscale"));
$("btn-rotate").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("rotate_token"); await loadConnection(); toast("New access key created"); } catch (err) { toast(errText(err), true); }
  })
);
$("btn-finish-rotate").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("finish_token_rotation"); await loadConnection(); toast("The old key no longer works"); } catch (err) { toast(errText(err), true); }
  })
);

// ---------- settings ----------

function extraToText(env) {
  return Object.entries(env || {}).map(([k, v]) => `${k}=${v}`).join("\n");
}
function textToExtra(text) {
  const out = {};
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const i = line.indexOf("=");
    if (i < 1) throw new Error(`"${line}" isn't NAME=value`);
    out[line.slice(0, i).trim()] = line.slice(i + 1).trim();
  }
  return out;
}
function selectValue(sel, value) {
  const v = String(value);
  if (![...sel.options].some((o) => o.value === v)) sel.add(new Option(v, v));
  sel.value = v;
}

async function loadSettings() {
  $("settings-error").hidden = true;
  try {
    settings = await invoke("get_settings");
  } catch (e) {
    $("settings-error").textContent = errText(e);
    $("settings-error").hidden = false;
    return;
  }
  $("s-auto").checked = settings.auto_update;
  selectValue($("s-soak"), settings.soak_days);
  selectValue($("s-storage"), settings.storage_mb);
  selectValue($("s-heap"), settings.heap_mb);
  $("s-port").value = settings.port;
  $("s-pow").value = settings.pow_bits;
  $("s-extra").value = extraToText(settings.extra_env);
  $("s-host").textContent = publicAddress(settings) || "Not set up";
  $("btn-unpublish").hidden = !settings.public_host;
  $("s-autostart").checked = await invoke("autostart_enabled");
}

$("btn-save").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    $("settings-error").hidden = true;
    try {
      const next = {
        ...settings,
        auto_update: $("s-auto").checked,
        soak_days: Number($("s-soak").value),
        storage_mb: Number($("s-storage").value),
        heap_mb: Number($("s-heap").value),
        port: Number($("s-port").value),
        pow_bits: Number($("s-pow").value),
        extra_env: textToExtra($("s-extra").value),
      };
      await invoke("save_settings", { settings: next });
      await invoke("set_autostart", { enabled: $("s-autostart").checked });
      if (next.port !== settings.port && next.public_host) {
        toast("Port changed: re-publishing with Tailscale…");
        const { changed } = await publish();
        await loadSettings();
        if (changed) return toast(ADDRESS_CHANGED, true);
      } else {
        settings = next;
      }
      toast("Settings saved");
    } catch (err) {
      $("settings-error").textContent = errText(err);
      $("settings-error").hidden = false;
    }
  })
);
$("btn-rerun-ts").addEventListener("click", () => openWizard("tailscale"));
$("btn-rerun-setup").addEventListener("click", () => openWizard("welcome"));
$("btn-unpublish").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("tailscale_unpublish"); await loadSettings(); toast("Public address turned off"); } catch (err) { toast(errText(err), true); }
  })
);

// ---------- logs ----------

async function loadLogs() {
  try {
    const logs = await invoke("get_logs", { lines: 400 });
    const lines = logs[logKind] || [];
    $("logs").textContent = lines.length ? lines.join("\n") : "Nothing logged yet.";
    $("logs").scrollTop = $("logs").scrollHeight;
  } catch (e) {
    $("logs").textContent = errText(e);
  }
}
document.querySelectorAll(".seg-btn").forEach((b) =>
  b.addEventListener("click", () => {
    logKind = b.dataset.log;
    document.querySelectorAll(".seg-btn").forEach((x) => x.classList.toggle("active", x === b));
    loadLogs();
  })
);
$("btn-refresh-logs").addEventListener("click", loadLogs);
$("btn-copy-logs").addEventListener("click", () => copy($("logs").textContent, "Log"));

// ---------- about and app updates ----------

async function loadAbout() {
  const info = await invoke("app_info");
  $("about-app").textContent = info.version;
  $("about-service").textContent = status?.service_version || "—";
  $("about-spool").textContent = status?.spool_version || "—";
}
async function checkAppUpdate(manual) {
  try {
    const v = await invoke("check_app_update");
    $("app-update-banner").hidden = !v;
    if (v) $("app-update-text").textContent = `Knit Spool app ${v} is available. Windows will ask for permission to install it.`;
    else if (manual) toast("The app is up to date");
  } catch (e) {
    if (manual) toast(errText(e), true);
  }
}
$("btn-check-app").addEventListener("click", () => checkAppUpdate(true));
$("btn-app-update").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("install_app_update"); } catch (err) { toast(errText(err), true); }
  })
);

// ---------- first-run setup ----------

const STEPS = ["welcome", "service", "tailscale", "phone", "done"];

function openWizard(step = "welcome") {
  // Someone who has finished setup before can leave it at any step, and keeps their choices.
  const again = !!status?.setup_complete;
  $("w-close").hidden = !again;
  if (again) invoke("autostart_enabled").then((on) => ($("w-autostart").checked = on)).catch(() => {});
  $("wizard").hidden = false;
  $("shell").hidden = true;
  goStep(step);
}
function closeWizard() {
  $("wizard").hidden = true;
  $("shell").hidden = false;
  show("overview");
  refresh(true);
}
$("w-close").addEventListener("click", closeWizard);
function goStep(step) {
  const idx = STEPS.indexOf(step);
  document.querySelectorAll(".step").forEach((s) => (s.hidden = s.dataset.step !== step));
  document.querySelectorAll("#wizard-steps li").forEach((li) => {
    const i = STEPS.indexOf(li.dataset.step);
    li.classList.toggle("active", i === idx);
    li.classList.toggle("done", i < idx);
  });
  if (step === "service") checkService();
  if (step === "tailscale") checkTailscale();
  if (step === "phone") loadWizardPhone();
}
document.querySelectorAll("[data-next]").forEach((b) => b.addEventListener("click", () => goStep(b.dataset.next)));

async function checkService() {
  const line = $("w-service");
  setDot(line.querySelector(".dot"), "busy");
  $("w-service-next").disabled = true;
  for (let i = 0; i < 40; i++) {
    await refresh();
    if (status && status.spool_state === "running") {
      setDot(line.querySelector(".dot"), "ok");
      line.lastElementChild.textContent = `The spool is running (version ${status.spool_version}).`;
      $("w-service-help").textContent = "It runs as a background Windows service with its own restricted account, separate from yours.";
      $("w-service-next").disabled = false;
      return;
    }
    line.lastElementChild.textContent = status ? `The spool is ${describe(status).title.toLowerCase()}` : "Waiting for the background service…";
    $("w-service-help").textContent = status?.message || "";
    await new Promise((r) => setTimeout(r, 1500));
  }
  setDot(line.querySelector(".dot"), "bad");
  $("w-service-help").textContent = (status?.message || "The service didn't start.") + " Check Logs after closing setup, or reinstall.";
}

function tsLine(id, kind, showBtn) {
  setDot($(id).querySelector(".dot"), kind);
  const btn = $(id).querySelector(".btn");
  if (btn) btn.hidden = !showBtn;
}

async function checkTailscale() {
  $("w-ts-next").disabled = true;
  const ts = await invoke("tailscale_status");
  const signedIn = ts.backend_state === "Running";
  tsLine("w-ts-install", ts.installed ? "ok" : "", !ts.installed);
  $("w-ts-install").querySelector(".link").hidden = ts.installed;
  tsLine("w-ts-login", signedIn ? "ok" : "", ts.installed && !signedIn);
  const s = await invoke("get_settings").catch(() => null);
  let published = !!(signedIn && s?.public_host);
  if (published) {
    // The address may be from before Tailscale was reinstalled or Funnel was switched off.
    const now = await invoke("connectivity", { refresh: true }).catch(() => null);
    published = now?.tailscale?.state !== "funnel_off";
  }
  tsLine("w-ts-publish", published ? "ok" : "", signedIn && !published);
  if (published) {
    $("w-ts-publish").children[1].textContent = `Published at ${publicAddress(s)}`;
    await verifyPublic();
  } else {
    $("w-ts-publish").children[1].textContent = "Publish the spool with Funnel";
    $("w-ts-verify").children[1].textContent = "Check it's reachable from the internet";
    tsLine("w-ts-verify", "", false);
  }
  return ts;
}

async function verifyPublic() {
  const line = $("w-ts-verify");
  setDot(line.querySelector(".dot"), "busy");
  line.children[1].textContent = "Checking it's reachable from the internet…";
  for (let i = 0; i < 12; i++) {
    try {
      if (await invoke("verify_public")) {
        setDot(line.querySelector(".dot"), "ok");
        line.children[1].textContent = "Reachable from the internet";
        $("w-ts-next").disabled = false;
        return true;
      }
    } catch (e) {
      line.children[1].textContent = errText(e);
    }
    await new Promise((r) => setTimeout(r, 4000));
  }
  setDot(line.querySelector(".dot"), "warn");
  line.children[1].textContent = "Not reachable yet. New addresses can take a few minutes; you can continue and check later.";
  $("w-ts-next").disabled = false;
  return false;
}

function note(text, warn = false) {
  const n = $("w-ts-note");
  n.textContent = text;
  n.classList.toggle("warn", warn);
  n.hidden = !text;
}

const INSTALL_STEPS = {
  preparing: "Getting ready to download Tailscale…",
  downloading: "Downloading Tailscale…",
  downloaded: "Tailscale is downloaded. If Windows asks for permission, choose Yes.",
  permission: "Windows is asking for permission. Choose Yes to install Tailscale. If you don't see the question, look for a flashing icon on the taskbar.",
  installing: "Installing Tailscale…",
};
// `p` is { step, percent }, or null to hide it. Without a percentage the bar just keeps moving.
function installProgress(p) {
  $("w-ts-progress").hidden = !p;
  if (!p) return;
  const text = $("w-ts-progress-text");
  if (text.textContent !== INSTALL_STEPS[p.step]) text.textContent = INSTALL_STEPS[p.step];
  const known = typeof p.percent === "number";
  $("w-ts-progress-percent").textContent = known ? `${p.percent}%` : "";
  if (known) $("w-ts-progress-bar").value = p.percent;
  else $("w-ts-progress-bar").removeAttribute("value");
}
let installing = false;
tauri.event.listen("tailscale-install", (e) => installing && installProgress(e.payload));

$("w-ts-install-btn").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    note("");
    installing = true;
    installProgress({ step: "preparing" });
    try {
      await invoke("tailscale_install");
    } catch (err) {
      note(errText(err), true);
    } finally {
      installing = false;
      installProgress(null);
    }
    await checkTailscale();
  })
);
$("w-ts-login-btn").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    note("Finish signing in in your browser. This page updates by itself.");
    try {
      await invoke("tailscale_login");
    } catch (err) {
      note(errText(err), true);
      return;
    }
    for (let i = 0; i < 120; i++) {
      const ts = await invoke("tailscale_status");
      if (ts.backend_state === "Running") break;
      await new Promise((r) => setTimeout(r, 2500));
    }
    note("");
    await checkTailscale();
  })
);
$("w-ts-publish-btn").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    note("Turning on Funnel…");
    try {
      const { address, changed } = await publish();
      if (changed) note(ADDRESS_CHANGED, true);
      else if (!$("w-ts-note").classList.contains("warn")) note("");
      $("w-ts-publish").children[1].textContent = `Published at ${address}`;
      tsLine("w-ts-publish", "ok", false);
      await verifyPublic();
    } catch (err) {
      note(errText(err), true);
    }
  })
);
tauri.event.listen("tailscale-warning", (e) => note(String(e.payload), true));
tauri.event.listen("tailscale-approval", () => {
  note("Tailscale opened a page in your browser. Approve Funnel there (it's a one-time step), then come back. This continues by itself.");
});

async function loadWizardPhone() {
  try {
    connection = await invoke("connection_info");
    if (connection) setSvg($("w-qr"), connection.qr_svg);
  } catch (e) {
    toast(errText(e), true);
  }
}
$("w-copy-invite").addEventListener("click", () => connection && copy(connection.invite, "Invite link"));
$("w-finish").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      const s = await invoke("get_settings");
      await invoke("save_settings", { settings: { ...s, setup_complete: true } });
      await invoke("set_autostart", { enabled: $("w-autostart").checked });
      closeWizard();
    } catch (err) {
      toast(errText(err), true);
    }
  })
);

// ---------- start ----------

tauri.event.listen("navigate", (e) => {
  if ($("wizard").hidden) show(e.payload);
});

(async function init() {
  await refresh(true);
  if (status && !status.setup_complete) {
    openWizard("welcome");
  } else {
    $("shell").hidden = false;
    show("overview");
  }
  startPolling();
  checkAppUpdate(false);
})();
