// Knit Spool tray app UI. Every dynamic value is set with textContent; the only markup inserted
// is the QR code SVG, which the app generates itself and is parsed as SVG, not HTML.
"use strict";

const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const $ = (id) => document.getElementById(id);

let status = null;
let down = null; // why there is no status: what Windows says about the service
let settings = null;
let connection = null;
let logKind = "spool";
let pollTimer = null;
let conn = null; // Tailscale, Funnel and the outside check, from the tray's last run (every 5 minutes)

// ---------- helpers ----------

// Tells screen readers something that changed on screen. `now` interrupts what they're reading.
let lastSaid = { text: "", at: 0 };
function say(text, now = false) {
  // A toast often repeats the status that was just read out.
  if (!text || (lastSaid.text.startsWith(text) && Date.now() - lastSaid.at < 3000)) return;
  lastSaid = { text, at: Date.now() };
  const line = document.createElement("p");
  line.textContent = text;
  $(now ? "say-now" : "say").append(line);
  setTimeout(() => line.remove(), 10000);
}

// Changes text only when it's different, so that screen readers and text selection keep their place.
function setText(el, text) {
  if (el.textContent !== text) el.textContent = text;
}

// Errors stay until they're closed. Other messages go away by themselves, but not while the pointer
// or the keyboard is on them.
function toast(text, isError = false) {
  const t = $("toast");
  setText($("toast-text"), text);
  t.classList.toggle("error", isError);
  t.hidden = false;
  if (!t.contains(document.activeElement)) toast.from = document.activeElement;
  say(text, isError);
  clearTimeout(toast.timer);
  if (isError) return;
  const hide = () => {
    if (t.matches(":hover, :focus-within")) toast.timer = setTimeout(hide, 1000);
    else t.hidden = true;
  };
  toast.timer = setTimeout(hide, 5000);
}
function closeToast() {
  const inside = $("toast").contains(document.activeElement);
  clearTimeout(toast.timer);
  $("toast").hidden = true;
  if (inside) (usable(toast.from) ? toast.from : heading())?.focus();
}
$("toast-close").addEventListener("click", closeToast);

// ---------- questions ----------

// Shows one of the page's questions and moves to it. Returns the clicked button's data-answer, or
// null if the question went away without one: Esc, another question or another page.
let question = null; // what's open: a function that ends it with an answer
function ask(id) {
  question?.(null);
  const box = $(id);
  const from = document.activeElement;
  box.hidden = false;
  box.focus({ preventScroll: true });
  box.scrollIntoView({ block: "nearest" });
  return new Promise((resolve) => {
    question = (answer) => {
      question = null;
      if (usable(from)) from.focus({ preventScroll: true });
      box.hidden = true;
      resolve(answer);
    };
  });
}
document.querySelectorAll("[data-answer]").forEach((b) => b.addEventListener("click", () => question?.(b.dataset.answer)));

// ---------- keyboard focus ----------

const usable = (el) => !!el && el !== document.body && el.isConnected && !el.disabled && el.checkVisibility();
const heading = () => [...document.querySelectorAll("h1")].find((h) => h.checkVisibility());

// When the control with the keyboard focus goes away, such as a button that has done its job, the
// focus moves to the page's heading instead of being lost.
document.addEventListener("focusout", (e) => {
  if (e.relatedTarget) return;
  requestAnimationFrame(() => {
    if (document.activeElement === document.body && document.hasFocus() && !usable(e.target)) heading()?.focus();
  });
});

document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && question) return question(null);
  if (e.key === "Escape" && !$("toast").hidden) return closeToast();
  if (!e.ctrlKey || e.altKey || e.shiftKey || e.metaKey || $("shell").hidden) return;
  const page = document.querySelectorAll(".nav-item")[Number(e.key) - 1];
  if (page) {
    e.preventDefault();
    go(page.dataset.view);
  } else if (e.key.toLowerCase() === "s") {
    e.preventDefault();
    if (!$("view-settings").hidden) document.querySelector(".btn-save").click();
  }
});
$("btn-skip").addEventListener("click", () => heading()?.focus());

function errText(e) {
  return typeof e === "string" ? e : (e && e.message) || String(e);
}

// A busy button ignores clicks, but isn't disabled: that would take the keyboard focus away from it.
async function busy(btn, fn) {
  if (btn.classList.contains("busy")) return;
  btn.classList.add("busy");
  btn.setAttribute("aria-disabled", "true");
  try {
    return await fn();
  } finally {
    btn.classList.remove("busy");
    btn.removeAttribute("aria-disabled");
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
  if (d) return `${plural(d, "day")} ${plural(h, "hour")}`;
  if (h) return `${plural(h, "hour")} ${m} min`;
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
// Without a percentage the bar just keeps moving.
function setProgress(bar, percent) {
  if (typeof percent === "number") bar.value = percent;
  else bar.removeAttribute("value");
}
function setDot(el, kind) {
  el.className = el.classList.contains("pulse") ? `pulse ${kind}` : `dot ${kind}`;
  // The steps in setup have no other words for their state.
  if (el.role === "img") el.ariaLabel = { ok: "Done", busy: "In progress", bad: "Failed" }[kind] || "To do";
}

// Every setting is announced by its name, with the small print after it as a description.
document.querySelectorAll("label.row, label.stack").forEach((label) => {
  const input = label.querySelector("input, select, textarea");
  const [name, more] = [label.querySelector("b"), label.querySelector("small")];
  name.id = `${input.id}-name`;
  more.id = `${input.id}-more`;
  input.setAttribute("aria-labelledby", name.id);
  input.setAttribute("aria-describedby", more.id);
});

// ---------- navigation ----------

// `focus` moves the keyboard and screen readers to the new page's heading.
function show(view, focus = false) {
  question?.(null);
  document.querySelectorAll(".view").forEach((v) => (v.hidden = v.id !== `view-${view}`));
  document.querySelectorAll(".nav-item").forEach((b) => (b.ariaCurrent = b.dataset.view === view ? "page" : null));
  document.title = `${document.querySelector(`#view-${view} h1`).textContent} – Knit Spool`;
  if (view === "share") loadConnection();
  if (view === "settings") loadSettings();
  if (view === "logs") loadLogs();
  if (view === "about") loadAbout();
  if (focus) heading()?.focus();
}
// Shows another page, unless there are unsaved settings that the person wants to keep working on.
async function go(view) {
  // Opening Settings again would load the saved ones over what was changed.
  if (view === "settings" && !$("view-settings").hidden) return heading()?.focus();
  if (await canLeaveSettings()) show(view, true);
}
document.querySelectorAll(".nav-item").forEach((b) => b.addEventListener("click", () => go(b.dataset.view)));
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

// The problem to show, in the same order as the tray icon: kind "warn" (amber), "bad" (red) or "off"
// (grey: the spool was stopped on purpose).
// fix: the banner's line; signin, funnel, recheck, limit: which banner buttons apply; start, setup: the
// labels of the buttons that start the service and that open setup at the public address.
function problem(s) {
  if (!s) return serviceProblem();
  switch (s.spool_state) {
    case "running": break;
    case "starting": return { kind: "warn", title: "Starting…", msg: s.message || "" };
    case "restarting": return { kind: "warn", title: "Restarting…", msg: s.message || "" };
    case "updating": return { kind: "warn", title: "Installing an update…", msg: s.message || "" };
    case "stopped": return {
      kind: "off",
      title: "The spool is stopped",
      msg: "Phones can't use it until you start it again. It also starts when you restart your PC.",
      fix: s.public_host && "Your Tailscale tunnel is still open, but the spool isn't answering on it. If you don't want it open, switch Tailscale off in the Tailscale app. That also disconnects anything else you use Tailscale for.",
    };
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
      : `The public address isn't answering. The app keeps checking and clears this once it works. If it lasts, check the internet connection, or whether a firewall on this PC blocks Tailscale. (${conn.reach.detail})`;
    return { kind: "bad", title: conn.vpn ? "Phones are blocked" : cant, msg, fix: "Phones can't get through to your spool right now.", recheck: true };
  }
  if (conn?.reach?.state === "starting") {
    return { kind: "warn", title: "Your public address is starting up", msg: `A new address can take up to 10 minutes to work. The app checks every 30 seconds. (${conn.reach.detail})`, fix: "Phones can't reach your spool until its new address works.", recheck: true };
  }
  if (ts?.state === "expiring_soon") {
    return { kind: "warn", title: `Tailscale sign-in expires in ${plural(ts.days, "day")}`, msg: "Sign in again now so phones can keep reaching your spool.", fix: `Tailscale sign-in expires in ${plural(ts.days, "day")}. Sign in again now so phones can keep reaching your spool.`, signin: true };
  }
  // The limit alone is no problem: a conversation that isn't used any more makes room for a new one.
  if (s.metrics?.conversations_refused > 0 && s.metrics.conversations >= s.max_conversations) {
    return { kind: "warn", title: "No room for new conversations", msg: `Your spool holds ${num(s.max_conversations)} conversations, which is its limit. Those keep working, but new ones can't use it.`, fix: "Raise the conversation limit to let new conversations use your spool.", limit: true };
  }
  if (s.update?.problem) return { kind: "warn", title: "A spool update couldn't be installed", msg: s.update.problem };
  const st = s.stability || {};
  if (st.warning) return { kind: "warn", title: st.disk_free_bytes != null && st.disk_free_bytes < 1073741824 ? "Your drive is nearly full" : "Something keeps crashing", msg: st.warning, logs: true };
  return null;
}

// In the first minutes after Windows starts, the service is simply not up yet.
function serviceProblem() {
  const title = "The background service isn't running";
  const start = { kind: "warn", title, fix: "Your spool needs its background service. Windows asks for permission to start it.", start: "Start service" };
  switch (down) {
    case "not_installed": return { kind: "warn", title, msg: "It isn't installed on this PC. Run the Knit Spool installer again. Your settings and messages are kept." };
    case "disabled": return { ...start, msg: "It's turned off in Windows, so phones can't connect." };
    case "stopped": return { ...start, msg: "It was stopped, so phones can't connect." };
    case "failed": return { ...start, msg: "It stopped with an error, so phones can't connect." };
    case "not_started": return { ...start, msg: "It should have started by now. Phones can't connect until it does." };
    case "stuck": return { ...start, title: "The background service isn't responding", msg: "It's running, but it doesn't answer the app.", fix: "The background service needs a restart. Windows asks for permission first.", start: "Restart service" };
    default: return { kind: "warn", title: "Please wait for the service to start…", msg: "This can take a few minutes after Windows starts. Phones connect by themselves once it's running." };
  }
}

function describe(s) {
  const p = problem(s);
  if (p) return p;
  const note = conn?.reach?.state === "unknown" ? ` Couldn't check the public address just now: ${conn.reach.detail}.` : "";
  return { kind: "ok", title: "Running", msg: (s.message || "Your spool is online and accepting phones.") + note };
}

let saidTitle = null; // the last status screen readers were told about

// A number on the Overview, or a dash that's read out as "not available".
function setValue(id, value) {
  const el = $(id);
  if (value) return setText(el, value);
  if (el.querySelector(".sr-only")) return;
  const dash = document.createElement("span");
  dash.ariaHidden = "true";
  dash.textContent = "—";
  const words = document.createElement("span");
  words.className = "sr-only";
  words.textContent = "not available";
  el.replaceChildren(dash, words);
}

function renderStatus() {
  const s = status;
  const d = describe(s);
  setDot($("hero-dot"), d.kind);
  setDot($("side-dot"), d.kind);
  setText($("hero-title"), d.title);
  setText($("hero-msg"), d.msg);
  setText($("side-state"), d.title);
  setText($("hero-host"), s ? s.public_address || "Not set up" : "—");
  $("btn-copy-host").hidden = !s?.public_host;
  setText($("hero-version"), s?.spool_version || "—");
  setText($("hero-uptime"), s?.spool_state === "running" ? duration(s.uptime_secs) : "—");

  if (saidTitle !== d.title) {
    saidTitle = d.title;
    // Setup says what matters there itself.
    if ($("wizard").hidden) say(`${d.title}. ${d.msg}`, d.kind === "bad");
  }

  // The banner carries the buttons that fix a problem; the status card explains it.
  const fixable = d.fix ? d : null;
  $("ts-banner").hidden = !fixable;
  $("ts-banner").classList.toggle("warn", d.kind !== "off");
  $("ts-banner").classList.toggle("bad", d.kind === "bad");
  if (fixable) setText($("ts-text"), d.fix);
  $("rotate-banner").hidden = !s?.rotating_token;
  $("btn-start-service").hidden = !fixable?.start;
  if (fixable?.start) setText($("btn-start-service"), fixable.start);
  const stopped = s?.spool_state === "stopped";
  $("btn-restart").hidden = !s || stopped;
  const toggle = $("btn-start-stop");
  toggle.hidden = !s;
  setText(toggle, stopped ? "Start spool" : "Stop spool");
  toggle.classList.toggle("ghost", !stopped);
  // An update always finishes first.
  toggle.disabled = s?.spool_state === "updating";
  $("btn-ts-signin").hidden = !fixable?.signin;
  $("btn-ts-setup").hidden = !fixable?.setup;
  setText($("btn-ts-setup"), fixable?.setup || "");
  $("btn-ts-funnel").hidden = !fixable?.funnel;
  $("btn-ts-recheck").hidden = !fixable?.recheck;
  $("btn-raise-limit").hidden = !fixable?.limit;

  const m = s?.metrics;
  const l = s?.lifetime;
  setValue("t-phones", m && num(m.connections));
  setValue("t-convs", m && num(m.conversations));
  setText($("t-stored"), m ? `of ${num(s.max_conversations)} · ${bytes(m.stored_bytes)} stored` : "");
  setValue("t-received", m && num(m.messages_received));
  setText($("t-received-all"), l ? `${num(l.messages_received)} all time` : "");
  setValue("t-delivered", m && num(m.messages_delivered));
  setText($("t-delivered-all"), l ? `${num(l.messages_delivered)} all time` : "");
  setValue("t-sent", m && bytes(m.bytes_sent));
  setText($("t-sent-all"), l ? `${bytes(l.bytes_sent)} all time` : "");
  setValue("t-memory", s?.memory_bytes && bytes(s.memory_bytes));
  setText($("t-disk"), m?.store_file_bytes != null ? `${bytes(m.store_file_bytes)} on disk` : "");

  const u = s?.update;
  let text = u?.last_result || "Spool updates are checked once a day.";
  // Installing includes a trial run of the new version, about a minute with nothing to count.
  const busyNow = u?.state === "downloading" || u?.state === "installing";
  if (u?.state === "installing") text += " This takes about a minute, and phones reconnect by themselves.";
  $("update-bar").hidden = !busyNow;
  if (busyNow) setProgress($("update-bar"), u.percent);
  $("btn-check-updates").disabled = busyNow;
  if (!busyNow && u?.last_checked) text += ` Last checked ${date(u.last_checked)}.`;
  setText($("update-text"), text);
  const newer = u?.latest_version && s?.spool_version && u.latest_version !== s.spool_version;
  $("btn-install-update").hidden = !(newer && !stopped && (u.state === "waiting" || u.state === "error"));
  $("btn-spool-new").hidden = !newer;
  if (newer) setText($("btn-install-update"), `Install ${u.latest_version} now`);
}

async function serviceStatus() {
  return invoke("service_status").catch(() => ({ status: null, down: null }));
}

async function refresh(checkTailscale = false) {
  ({ status, down } = await serviceStatus());
  if (status?.public_host) {
    try { conn = await invoke("connectivity", { refresh: checkTailscale }); } catch { conn = null; }
  } else {
    conn = null;
  }
  renderStatus();
}

// Waits for a restart that was just asked for to finish, and returns the state it ended in.
async function settled() {
  for (let i = 0; i < 100; i++) {
    await refresh();
    if (status && !["starting", "restarting", "updating"].includes(status.spool_state)) return status.spool_state;
    await pause(1000);
  }
  return null;
}

$("btn-raise-limit").addEventListener("click", async () => {
  show("settings");
  await loadSettings();
  $("s-conversations").focus();
  $("s-conversations").scrollIntoView({ block: "center" });
});
$("btn-rotate-open").addEventListener("click", () => show("share", true));
$("btn-start-service").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try {
      await invoke("start_service");
      toast("The service is running");
    } catch (err) {
      toast(errText(err), true);
    }
    await refresh(true);
  })
);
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
    toast({ ok: "Phones can get through", starting: "Not ready yet", blocked: "Still not reachable" }[conn?.reach?.state] || "Couldn't check just now");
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

let setupKnown = false; // whether the service has said if setup is finished
async function poll() {
  await refresh();
  if (setupKnown || !status) return;
  setupKnown = true;
  if (!status.setup_complete && $("wizard").hidden) openWizard("welcome");
}

function startPolling() {
  clearInterval(pollTimer);
  poll();
  pollTimer = setInterval(poll, 3000);
}

$("btn-restart").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("restart_spool"); toast("Restarting the spool…"); } catch (err) { toast(errText(err), true); }
  })
);
$("btn-start-stop").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    const start = status?.spool_state === "stopped";
    try {
      await invoke(start ? "start_spool" : "stop_spool");
      await refresh();
      if (start) toast("Starting the spool…");
      else if (status?.spool_state === "stopped") toast("The spool is stopped");
      else toast(status?.spool_state === "updating" ? "The spool will stop once the update is finished" : "Stopping the spool…");
    } catch (err) {
      toast(errText(err), true);
      await refresh();
    }
  }).then(renderStatus)
);
$("btn-copy-host").addEventListener("click", () => status?.public_address && copy(status.public_address, "Address"));
$("btn-check-updates").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("check_updates"); toast("Checking for spool updates…"); } catch (err) { toast(errText(err), true); }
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
$("btn-copy-url").addEventListener("click", () => connection && copy(connection.url, "Address with access key"));
$("btn-share-setup").addEventListener("click", () => openWizard("tailscale"));
$("btn-rotate").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    try { await invoke("rotate_token"); await loadConnection(); toast("New access key created"); } catch (err) { toast(errText(err), true); }
  })
);
$("btn-finish-rotate").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  if ((await ask("ask-finish-rotate")) !== "yes") return;
  await busy(btn, async () => {
    try {
      await invoke("finish_token_rotation");
      await loadConnection();
      toast("Turning off the old key…");
      const state = await settled();
      if (state === "running" || state === "stopped") toast("The old key no longer works");
      else toast("The old key was removed, but the spool hasn't started again yet. See the Overview.", true);
    } catch (err) { toast(errText(err), true); }
  });
});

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

// Shows what's wrong at the top, or right above the field that has to change, and moves there. No
// text clears it.
function settingsError(text, field) {
  const box = $("settings-error");
  document.querySelectorAll("#view-settings [aria-invalid]").forEach((f) => f.removeAttribute("aria-invalid"));
  box.hidden = !text;
  box.textContent = text || "";
  if (!text) return;
  (field?.closest("label") || document.querySelector("#view-settings .card")).before(box);
  if (field) {
    field.setAttribute("aria-invalid", "true");
    const group = field.closest("details");
    if (group) group.open = true;
  }
  (field || box).focus({ preventScroll: true });
  box.scrollIntoView({ block: "center" });
  say(text, true);
}

// What the form holds, to tell whether anything was changed since it was loaded or saved.
let savedForm = null;
const form = () => JSON.stringify([...document.querySelectorAll("#view-settings :is(input, select, textarea)")].map((f) => (f.type === "checkbox" ? f.checked : f.value)));
const unsaved = () => savedForm !== null && form() !== savedForm;

// Closing the window asks first while there are unsaved changes, so the app has to know.
let toldUnsaved = false;
function tellUnsaved() {
  const now = !$("view-settings").hidden && unsaved();
  if (now === toldUnsaved) return;
  toldUnsaved = now;
  invoke("set_unsaved", { unsaved: now }).catch(() => {});
}
$("view-settings").addEventListener("input", tellUnsaved);

// Asks what to do with unsaved changes. False: stay on the page.
async function canLeaveSettings() {
  if ($("view-settings").hidden || !unsaved()) return true;
  const answer = await ask("ask-leave");
  if (answer === "save") return !!(await saveSettings(document.querySelector(".btn-save")));
  if (answer !== "discard") return false;
  savedForm = null;
  tellUnsaved();
  return true;
}
tauri.event.listen("close-asked", async () => {
  if (await canLeaveSettings()) return invoke("close_window");
  // The app lets the next try through, unless it's told again.
  toldUnsaved = false;
  tellUnsaved();
});

async function loadSettings() {
  savedForm = null;
  settingsError(null);
  $("s-theme").value = document.documentElement.dataset.theme || "";
  try {
    settings = await invoke("get_settings");
  } catch (e) {
    settingsError(errText(e));
    return;
  }
  $("s-awake").checked = settings.keep_awake;
  $("s-auto").checked = settings.auto_update;
  selectValue($("s-soak"), settings.soak_days);
  selectValue($("s-storage"), settings.storage_mb);
  selectValue($("s-conversations"), settings.max_conversations);
  selectValue($("s-heap"), settings.heap_mb);
  $("s-port").value = settings.port;
  $("s-pow").value = settings.pow_bits;
  $("s-extra").value = extraToText(settings.extra_env);
  showAddress();
  $("s-autostart").checked = await invoke("autostart_enabled");
  savedForm = form();
  tellUnsaved();
}

function showAddress() {
  $("s-host").textContent = publicAddress(settings) || "Not set up";
  $("btn-unpublish").hidden = !settings.public_host;
}

// Light or dark, or an empty string to follow Windows. theme.js applies it when the window opens.
function setTheme(theme) {
  if (theme) {
    localStorage.setItem("theme", theme);
    document.documentElement.dataset.theme = theme;
  } else {
    localStorage.removeItem("theme");
    delete document.documentElement.dataset.theme;
  }
  invoke("set_theme", { theme }).catch(() => {}); // the window's title bar
}

// Returns whether everything was saved.
const saveSettings = (btn) =>
  busy(btn, async () => {
    settingsError(null);
    let field = null;
    const sent = form();
    try {
      setTheme($("s-theme").value);
      for (const [id, text] of [
        ["s-port", "The local port must be a number from 1024 to 65535."],
        ["s-pow", "Proof of work must be a number from 0 to 28."],
      ]) {
        field = $(id);
        if (!field.value || !field.checkValidity()) throw new Error(text);
      }
      field = $("s-extra");
      const extra = textToExtra(field.value);
      field = null;
      const next = {
        ...settings,
        keep_awake: $("s-awake").checked,
        auto_update: $("s-auto").checked,
        soak_days: Number($("s-soak").value),
        storage_mb: Number($("s-storage").value),
        max_conversations: Number($("s-conversations").value),
        heap_mb: Number($("s-heap").value),
        port: Number($("s-port").value),
        pow_bits: Number($("s-pow").value),
        extra_env: extra,
      };
      // A new port has to be published again, which needs a running spool.
      if (next.port !== settings.port && next.public_host && status?.spool_state === "stopped") {
        field = $("s-port");
        throw new Error("Start the spool on the Overview before you change its port.");
      }
      await invoke("save_settings", { settings: next });
      await invoke("set_autostart", { enabled: $("s-autostart").checked });
      if (next.port !== settings.port && next.public_host) {
        toast("Port changed: re-publishing with Tailscale…");
        const { changed } = await publish();
        await loadSettings();
        if (changed) {
          toast(ADDRESS_CHANGED, true);
          return true;
        }
      } else {
        settings = next;
        savedForm = sent;
        tellUnsaved();
      }
      toast("Settings saved");
      return true;
    } catch (err) {
      settingsError(errText(err), field);
      return false;
    }
  });
document.querySelectorAll(".btn-save").forEach((b) => b.addEventListener("click", () => saveSettings(b)));
$("btn-rerun-ts").addEventListener("click", async () => (await canLeaveSettings()) && openWizard("tailscale"));
$("btn-rerun-setup").addEventListener("click", async () => (await canLeaveSettings()) && openWizard("welcome"));
$("btn-unpublish").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  if ((await ask("ask-unpublish")) !== "yes") return;
  await busy(btn, async () => {
    try {
      await invoke("tailscale_unpublish");
      // Only this changed; the rest of the form may hold unsaved changes.
      settings = await invoke("get_settings");
      showAddress();
      toast("Public address turned off");
    } catch (err) {
      toast(errText(err), true);
    }
  });
});

// ---------- logs ----------

async function loadLogs(announce = false) {
  try {
    const logs = await invoke("get_logs", { lines: 400 });
    const lines = logs[logKind] || [];
    $("logs").textContent = lines.length ? lines.join("\n") : "Nothing logged yet.";
    $("logs").scrollTop = $("logs").scrollHeight;
    if (announce) say(lines.length ? `${plural(lines.length, "line")}, newest last` : "Nothing logged yet.");
  } catch (e) {
    $("logs").textContent = errText(e);
    say(errText(e), true);
  }
}
document.querySelectorAll(".seg-btn").forEach((b) =>
  b.addEventListener("click", () => {
    logKind = b.dataset.log;
    document.querySelectorAll(".seg-btn").forEach((x) => (x.ariaPressed = String(x === b)));
    loadLogs(true);
  })
);
$("btn-refresh-logs").addEventListener("click", () => loadLogs(true));
$("btn-copy-logs").addEventListener("click", () => copy($("logs").textContent, "Log"));

// ---------- about and app updates ----------

async function loadAbout() {
  const info = await invoke("app_info");
  $("about-app").textContent = info.version;
  $("about-service").textContent = status?.service_version || "—";
  $("about-spool").textContent = status?.spool_version || "—";
}
let installingApp = null; // the version being downloaded and installed
// The banner on the Overview and About pages. `version` is null when the app is up to date.
function showAppUpdate(version) {
  if (installingApp) return;
  const isNew = !!version && document.querySelector(".app-update").hidden;
  document.querySelectorAll(".app-update").forEach((b) => (b.hidden = !version));
  showAppUpdate.version = version;
  if (!version) return;
  $("app-check-result").textContent = "";
  appUpdateText(`Knit Spool app ${version} is available. Windows will ask for permission to install it.`);
  if (isNew) say(`Knit Spool app ${version} is available.`);
}
function appUpdateText(text) {
  document.querySelectorAll(".app-update-text").forEach((t) => setText(t, text));
}
// Shows the download in place of the buttons. `percent` can be null; `version` null ends it.
function showAppDownload(version, text, percent) {
  installingApp = version;
  document.querySelectorAll(".btn-app-update").forEach((b) => (b.hidden = !!version));
  document.querySelectorAll(".app-update progress").forEach((bar) => {
    bar.hidden = !version;
    setProgress(bar, percent);
  });
  if (version) appUpdateText(text);
}
tauri.event.listen("app-update-progress", ({ payload: percent }) => {
  if (installingApp) showAppDownload(installingApp, `Downloading Knit Spool app ${installingApp}…${typeof percent === "number" ? ` ${percent}%` : ""}`, percent);
});
tauri.event.listen("app-update-downloaded", () => {
  const text = "The update is downloaded. Windows will ask for permission: choose Yes. This window closes, and the app opens again once it's updated.";
  if (!installingApp) return;
  showAppDownload(installingApp, text, null);
  say(text);
});
async function checkAppUpdate(manual) {
  const note = (text) => { if (manual) $("app-check-result").textContent = text; };
  note("Checking…");
  try {
    const v = await invoke("check_app_update");
    showAppUpdate(v);
    note(v ? "" : "You have the latest version of the app.");
  } catch (e) {
    note(errText(e));
  }
}
$("btn-check-app").addEventListener("click", (e) => busy(e.currentTarget, () => checkAppUpdate(true)));
document.querySelectorAll(".btn-app-update").forEach((b) =>
  b.addEventListener("click", (e) =>
    busy(e.currentTarget, async () => {
      const version = showAppUpdate.version;
      const text = `Downloading Knit Spool app ${version}…`;
      showAppDownload(version, text, null);
      say(text);
      try {
        await invoke("install_app_update");
      } catch (err) {
        toast(errText(err), true);
      }
      showAppDownload(null);
      showAppUpdate(version);
    })
  )
);
// The tray also checks in the background while the window is open.
tauri.event.listen("app-update", (e) => showAppUpdate(e.payload));

// ---------- first-run setup ----------

const STEPS = ["welcome", "service", "tailscale", "phone", "done"];

function openWizard(step = "welcome") {
  // Every step needs a running spool.
  if (status?.spool_state === "stopped") invoke("start_spool").catch((e) => toast(errText(e), true));
  // Someone who has finished setup before can leave it at any step, and keeps their choices.
  const again = !!status?.setup_complete;
  $("w-close").hidden = !again;
  addressReady = false;
  movedOn = false;
  if (again) invoke("autostart_enabled").then((on) => ($("w-autostart").checked = on)).catch(() => {});
  invoke("get_settings").then((s) => ($("w-awake").checked = s.keep_awake)).catch(() => {});
  $("wizard").hidden = false;
  $("shell").hidden = true;
  goStep(step);
}
function closeWizard() {
  $("wizard").hidden = true;
  $("shell").hidden = false;
  show("overview", true);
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
    li.ariaCurrent = i === idx ? "step" : null;
  });
  $("wizard-position").textContent = `Step ${idx + 1} of ${STEPS.length}`;
  document.title = "Setup – Knit Spool";
  $("wizard").scrollTop = 0;
  heading()?.focus();
  if (step === "service") checkService();
  if (step === "tailscale") checkTailscale();
  if (step === "phone") loadWizardPhone();
  if (step === "phone" || step === "done") followAddress();
}
document.querySelectorAll("[data-next]").forEach((b) => b.addEventListener("click", () => goStep(b.dataset.next)));

async function checkService() {
  const line = $("w-service");
  const update = (text) => {
    if (line.lastElementChild.textContent !== text) say(text);
    setText(line.lastElementChild, text);
  };
  setDot(line.querySelector(".dot"), "busy");
  $("w-service-next").disabled = true;
  for (let i = 0; i < 40; i++) {
    await refresh();
    if (status && status.spool_state === "running") {
      setDot(line.querySelector(".dot"), "ok");
      update(`The spool is running (version ${status.spool_version}).`);
      $("w-service-help").textContent = "It runs as a background Windows service with its own restricted account, separate from yours.";
      $("w-service-next").disabled = false;
      return;
    }
    update(status ? `The spool is ${describe(status).title.toLowerCase()}` : "Waiting for the background service…");
    setText($("w-service-help"), status?.message || "");
    await new Promise((r) => setTimeout(r, 1500));
  }
  setDot(line.querySelector(".dot"), "bad");
  $("w-service-help").textContent = (status?.message || "The service didn't start.") + " Check Logs after closing setup, or reinstall.";
  say($("w-service-help").textContent, true);
}

function tsLine(id, kind, showBtn) {
  setDot($(id).querySelector(".dot"), kind);
  const btn = $(id).querySelector(".btn");
  if (btn) btn.hidden = !showBtn;
}

const pause = (ms) => new Promise((r) => setTimeout(r, ms));
const lineText = (id, text) => {
  const t = $(id).children[1];
  if (t.textContent === text) return;
  t.textContent = text;
  say(text);
};

// The sign-in line for each state Tailscale reports. `button` is null when there's nothing to click.
function signInStep(ts, waiting) {
  if (!ts.installed) return { kind: "", text: "Sign in to Tailscale (a free personal account works)", button: null };
  if (!ts.answered || ts.backend_state === "NoState" || ts.backend_state === "Starting") return { kind: "busy", text: "Waiting for Tailscale to start…", button: null };
  switch (ts.backend_state) {
    case "Running": return { kind: "ok", text: ts.account ? `Signed in to Tailscale as ${ts.account}` : "Signed in to Tailscale", button: null };
    case "NeedsMachineAuth": return { kind: "busy", text: "Signed in. This PC still has to be approved in Tailscale.", button: "Approve", approve: true };
    case "Stopped": return { kind: "", text: "Tailscale is switched off", button: "Turn on" };
  }
  return waiting
    ? { kind: "busy", text: "Waiting for you to sign in, in your browser or in Tailscale's own window", button: "Open the page again" }
    : { kind: "", text: "Sign in to Tailscale (a free personal account works)", button: "Sign in" };
}

let tsCheck = 0;
let signingIn = false;
let signIn = null;

// How long to wait for a published address to answer before moving on to the phones.
const ADDRESS_WAIT = 20000;
let addressReady = false; // whether the public address answered when it was last checked
let movedOn = false; // setup went on to the phones by itself, so it doesn't do that again after Back

// Follows Tailscale for as long as its step is on screen, so signing in through Tailscale's own
// window counts too. Continue needs a published spool. If its address doesn't answer yet, setup goes
// on to the phones after a short wait, because phones keep trying by themselves.
async function checkTailscale() {
  const check = ++tsCheck;
  const onScreen = () => check === tsCheck && !$("wizard").hidden && !document.querySelector('.step[data-step="tailscale"]').hidden;
  const next = $("w-ts-next");
  let reached = null; // the address that was reached
  let since = null; // when checking that address began
  next.disabled = true;
  $("w-ts-switch-ask").hidden = true;
  for (; onScreen(); await pause(3000)) {
    let ts;
    try {
      ts = await invoke("tailscale_setup");
    } catch (e) {
      if (onScreen()) { next.disabled = true; note(errText(e), true); }
      continue;
    }
    if (!onScreen()) return;
    const running = ts.backend_state === "Running";
    if (running && signingIn) {
      signingIn = false;
      note("");
    }
    tsLine("w-ts-install", ts.installed ? "ok" : "", !ts.installed);
    $("w-ts-install").querySelector(".link").hidden = ts.installed;
    signIn = signInStep(ts, signingIn);
    lineText("w-ts-login", signIn.text);
    tsLine("w-ts-login", signIn.kind, !!signIn.button);
    if (signIn.button) $("w-ts-login-btn").textContent = signIn.button;
    $("w-ts-switch").hidden = !(running || ts.backend_state === "NeedsMachineAuth");
    lineText("w-ts-publish", ts.published ? `Published at ${ts.published}` : "Publish the spool with Funnel");
    tsLine("w-ts-publish", ts.published ? "ok" : "", running && !ts.published);
    if (!ts.published) {
      reached = null;
      since = null;
      next.disabled = true;
      lineText("w-ts-verify", "Check it's reachable from the internet");
      tsLine("w-ts-verify", "", false);
      continue;
    }
    if (reached === ts.published) continue;
    reached = null;
    next.disabled = !movedOn;
    if (!since) lineText("w-ts-verify", "Checking it's reachable from the internet…");
    since ??= Date.now();
    tsLine("w-ts-verify", "busy", false);
    let problem = null;
    try {
      await invoke("verify_public");
    } catch (e) {
      problem = errText(e);
    }
    if (!onScreen()) return;
    addressReady = !problem;
    if (!problem) {
      reached = ts.published;
      since = null;
      lineText("w-ts-verify", "Reachable from the internet");
      tsLine("w-ts-verify", "ok", false);
      next.disabled = false;
      continue;
    }
    lineText("w-ts-verify", `${problem} A new address can take up to 10 minutes. Still checking…`);
    if (!movedOn && Date.now() - since >= ADDRESS_WAIT) {
      movedOn = true;
      goStep("phone");
      return;
    }
  }
}

let addressCheck = 0;
// Says on the last two steps whether phones can connect already, and changes when they can.
async function followAddress() {
  const check = ++addressCheck;
  const steps = ["phone", "done"].map((s) => document.querySelector(`.step[data-step="${s}"]`));
  const onScreen = () => check === addressCheck && !$("wizard").hidden && steps.some((s) => !s.hidden);
  let waited = !addressReady;
  // `why`: a problem that waiting won't fix.
  const render = (why) => {
    const phone = $("w-phone-note");
    const before = phone.textContent;
    phone.hidden = addressReady && !waited;
    phone.classList.toggle("warn", !!why);
    phone.textContent = addressReady ? "Your spool is ready. Phones can connect now."
      : why ? `${why} You can add your phones anyway. They connect by themselves once this is fixed.`
      : "Your spool is still starting up, and you can connect your phones while you wait. Knit may say \"Cannot be reached\" at first. That's fine: it keeps trying and connects by itself.";
    if (!phone.hidden && phone.textContent !== before) say(phone.textContent);
    const done = $("w-done-pending");
    done.hidden = addressReady;
    done.classList.toggle("warn", !!why);
    done.textContent = why || "Your spool is still starting up. The Overview says Running once it's ready, and the phones you've added connect by themselves.";
    $("w-done-title").textContent = addressReady ? "You're all set" : "Almost done";
  };
  render(null);
  while (onScreen() && !addressReady) {
    const ok = await invoke("verify_public").then(() => true, () => false);
    let why = null;
    if (!ok) {
      const now = await invoke("connectivity", { refresh: false }).catch(() => null);
      const ts = now?.tailscale?.state;
      if (now?.reach?.state === "blocked" || (ts && ts !== "ok" && ts !== "expiring_soon")) {
        conn = now;
        const fresh = (await serviceStatus()).status;
        why = fresh && problem(fresh)?.msg;
      }
    }
    if (!onScreen()) return;
    addressReady = ok;
    render(why);
    if (!ok) await pause(5000);
  }
}

function note(text, warn = false) {
  const n = $("w-ts-note");
  if (n.textContent !== text) say(text, warn);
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
  if (text.textContent !== INSTALL_STEPS[p.step] || p.step === "preparing") say(INSTALL_STEPS[p.step]);
  setText(text, INSTALL_STEPS[p.step]);
  const known = typeof p.percent === "number";
  $("w-ts-progress-percent").textContent = known ? `${p.percent}%` : "";
  setProgress($("w-ts-progress-bar"), p.percent);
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
    checkTailscale();
  })
);
$("w-ts-login-btn").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    if (signIn?.approve) {
      await invoke("open_page", { page: "tailscale_admin" }).catch((err) => note(errText(err), true));
      return;
    }
    note("");
    try {
      await invoke("tailscale_login");
      signingIn = signIn?.button !== "Turn on";
      if (signingIn) note("If your browser picks the wrong account, choose another one on the sign-in page, or close it and open it again here. Setup continues by itself once you're signed in.");
    } catch (err) {
      note(errText(err), true);
    }
    checkTailscale();
  })
);
$("w-ts-switch").addEventListener("click", () => {
  $("w-ts-switch-ask").hidden = false;
  $("w-ts-switch-ask").focus();
});
$("w-ts-switch-no").addEventListener("click", () => {
  $("w-ts-switch").focus();
  $("w-ts-switch-ask").hidden = true;
});
$("w-ts-switch-yes").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    note("");
    signingIn = false;
    try {
      await invoke("tailscale_sign_out");
      note("Signed out. Select Sign in to use a different account.");
    } catch (err) {
      note(errText(err), true);
    }
    checkTailscale();
  })
);
$("w-ts-publish-btn").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    note("Turning on Funnel…");
    try {
      const { changed } = await publish();
      if (changed) note(ADDRESS_CHANGED, true);
      else if (!$("w-ts-note").classList.contains("warn")) note("");
    } catch (err) {
      note(errText(err), true);
    }
    checkTailscale();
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
      await invoke("save_settings", { settings: { ...s, keep_awake: $("w-awake").checked, setup_complete: true } });
      await invoke("set_autostart", { enabled: $("w-autostart").checked });
      closeWizard();
    } catch (err) {
      toast(errText(err), true);
    }
  })
);

// ---------- start ----------

tauri.event.listen("navigate", (e) => {
  if ($("wizard").hidden) go(e.payload);
});

(async function init() {
  setTheme(document.documentElement.dataset.theme || "");
  await refresh(true);
  setupKnown = !!status;
  if (status && !status.setup_complete) {
    openWizard("welcome");
  } else {
    $("shell").hidden = false;
    show("overview");
  }
  startPolling();
  checkAppUpdate(false);
})();
