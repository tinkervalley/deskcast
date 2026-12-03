// open-airplay UI: the tray panel, the app's only window.
//
// Rendering is by region: each region's markup is rebuilt from state, and the DOM is touched only
// when that markup changed. Inputs live in static markup and are never re-created, so typing,
// focus and clicks survive status updates. Busy state and the mirroring clock are patched in place.
const T = window.__TAURI__;
const { invoke } = T.core;
const { listen } = T.event;
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const use = (id) => `<svg><use href="#${id}"/></svg>`;

// ---------- app preferences (saved by the Rust side in the app's config folder) ----------
// prefs.js: a failure at start keeps the defaults; after a change it is reported (see refreshAddedDevices).
const prefStore = OapPrefs.createPrefs(invoke);
const prefs = prefStore.values;
const loadPrefs = () => prefStore.load();

/** After a device is added or removed by address: reload the list of added devices (strictly: a
 *  failure rejects, and the add or remove step shows it) and redraw. */
const refreshAddedDevices = OapPrefs.refresher(prefStore, () => render());

async function savePrefs() {
  const p = await invoke("set_prefs", { startAtLogin: prefs.startAtLogin });
  prefs.startAtLogin = !!p.start_at_login;
}

// ---------- state ----------
const ui = {
  page: "home",             // "home" | "settings" | "cast" | "add-device"
  target: null,
  devices: [],
  scanned: false,
  scanning: false,
  scanError: null,
  lastScan: 0,              // when the device list was last refreshed (ms)
  panelSeen: false,         // the panel has been shown this run; until then nothing scans
  preferencesReady: false,
  showHidden: false,
  busy: new Set(),          // actions in flight; only their own controls show busy
  errors: {},               // action -> plain message shown next to its control
  settingsNote: null,       // { ok, text } under the settings form
};

function deviceIcon(d) {
  // No services at all: added by address and never answered a cast scan, so it's offered for mirroring.
  const audioOnly = d.services.length > 0 && !d.services.includes("AirPlay");
  if (audioOnly || /speaker|homepod|five/i.test(d.model || "")) return "i-speaker";
  if (/mac/i.test(d.model || "")) return "i-laptop";
  return "i-tv";
}
const deviceKind = (d) => ({ "i-tv": "Apple TV", "i-laptop": "Mac", "i-speaker": "Speaker" })[deviceIcon(d)];
const isSpeaker = (d) => deviceIcon(d) === "i-speaker";
/** A friendly type: the model's name, unless it's a model id (Mac17,9) or unknown. */
const friendlyType = (d) => (d.model && !/^[A-Za-z]+\d+,\d+$/.test(d.model) && !/unknown/i.test(d.model) ? d.model : deviceKind(d));
const canCast = (d) => d.services.includes("AirPlay") || d.services.includes("RAOP");
/** The Send to rows: scanned devices, joined with devices added by address when that code is present. */
const visibleRows = () => OapPrefs.visibleRows(AddDevice.merge(ui.devices, prefs.addedDevices), prefs.visibleDevices);
const isHidden = (device) => prefs.hiddenDevices.includes(device.identifier);
const sendRows = () => visibleRows().filter((device) => ui.showHidden || !isHidden(device));
/** A row's state line: what's being sent to it, else how it was added, else its type. */
function rowSub(d) {
  const mirror = OapMirror.rowStatus(d.address);
  if (mirror) return { html: mirror.html, cls: mirror.cls };
  const live = OapCast.rowStatus(d.identifier);
  if (live) return { html: live.kind === "busy" ? `<span class="oai-spinner is-small"></span>${esc(live.text)}` : `<span class="oai-dot is-live"></span>${esc(live.text)}`, cls: live.kind === "busy" ? "is-busy" : "is-live" };
  return { html: esc(isHidden(d) ? "Hidden" : d.added ? "Added by address" : friendlyType(d)), cls: "" };
}

// ---------- regions ----------
const shown = new Map();
/** Replaces a region's content only when its markup changed. */
function patch(id, html) {
  if (shown.get(id) === html) return false;
  shown.set(id, html);
  $(id).innerHTML = html;
  return true;
}

function devicesEmptyText() {
  if (ui.scanning) return '<span class="oai-spinner is-small"></span>Searching…';
  if (ui.scanError) return esc(ui.scanError);
  if (!ui.showHidden && visibleRows().some(isHidden)) return "Use More to show hidden devices.";
  if (prefs.visibleDevices.length && ui.scanned) return "No devices match your visibility list.";
  return ui.scanned ? "No AirPlay devices found on this network." : "Looking for Apple TVs and speakers…";
}

function devicesHtml() {
  // Rows carry the device's identifier, never its list position, so a click during a scan opens the right one.
  const list = sendRows();
  const rows = list.map((d) => {
    const sub = rowSub(d);
    return `<button class="oai-list-row" data-device="${esc(d.identifier)}"><span class="oai-ico">${use(deviceIcon(d))}</span><span class="oai-grow"><b>${esc(d.name)}</b><small class="${sub.cls}">${sub.html}</small></span><svg class="oai-chev"><use href="#i-chev"/></svg></button>`;
  }).join("");
  const empty = list.length && !ui.scanning ? "" : `<div class="devices-empty">${devicesEmptyText()}</div>`;
  // The "Add device by address…" row (add-device.js) ends the list.
  return `<div class="oai-list-label">Send to <button class="oai-icon-btn ${ui.scanning ? "is-spinning" : ""}" data-action="scan" aria-label="Find devices" title="Find devices">${use("i-refresh")}</button></div>${rows}${empty}${AddDevice.addRowHtml()}`;
}

/** The neutral header of a device page: back, the device, its type or what's being sent to it. */
function sendHeadHtml() {
  const d = ui.target, live = OapCast.rowStatus(d.identifier), mirror = OapMirror.rowStatus(d.address);
  const sub = mirror ? mirror.short : live ? (live.kind === "busy" ? `<span class="oai-spinner is-small"></span>${esc(live.text)}` : `<span class="oai-dot is-live"></span>${esc(live.short || live.text)}`) : esc(friendlyType(d));
  return `<button class="oai-icon-btn" data-action="home" aria-label="Back">${use("i-back")}</button><span class="oai-dico">${use(deviceIcon(d))}</span><div class="oai-tt"><div class="oai-t">${esc(d.name)}</div><div class="oai-s">${sub}</div></div>`;
}

/** What the sub-page header shows: an icon, a title and a subtitle. Home has its own header; a device page has send-head. */
function subHead() {
  if (ui.page === "settings") return { icon: "i-gear", title: "Settings", sub: "" };
  return null;
}

/** The Mirror sheet's header: back to where it was opened from, and what mirroring is doing. */
function mirrorHeadHtml() {
  const h = OapMirror.head();
  return `<button class="oai-icon-btn" data-action="back" aria-label="Back">${use("i-back")}</button><span class="oai-dico is-accent">${use("i-mirror")}</span><div class="oai-tt"><div class="oai-t">${esc(h.title)}</div><div class="oai-s">${h.sub}</div></div>`;
}

/** TVs the Mirror sheet offers: everything in Send to except speakers, joined by address. */
const mirrorTargets = () => sendRows().filter((d) => !isSpeaker(d) && d.address)
  .map((d) => ({ ip: d.address, identifier: d.identifier, port: d.port ?? null, name: d.name, type: friendlyType(d), icon: deviceIcon(d) }));

function syncBusy() {
  document.querySelectorAll("[data-action]").forEach((el) => {
    const busy = ui.busy.has(el.dataset.action);
    el.classList.toggle("is-busy", busy && el.classList.contains("oai-btn"));
    el.disabled = busy;
  });
}

function render() {
  if (ui.page === "cast" && !ui.target) ui.page = "home";
  for (const page of ["home", "settings", "cast", "mirror", "add-device"]) $("page-" + page).hidden = ui.page !== page;
  // Sub-pages swap the home header for back, an icon and a title, and drop the footer.
  // Send pages (a device page, the Mirror sheet) have their own header, send-head. The Add a device form carries its own header.
  const sendPage = ui.page === "cast" || ui.page === "mirror", head = subHead();
  $("panel-head").hidden = sendPage || !!head || ui.page === "add-device";
  $("panel-subhead").hidden = !head;
  $("send-head").hidden = !sendPage;
  $("panel-foot").hidden = sendPage || !!head || ui.page === "add-device";
  if (head) {
    patch("sub-ico", use(head.icon));
    if ($("sub-title").textContent !== head.title) $("sub-title").textContent = head.title;
    if ($("sub-sub").textContent !== head.sub) $("sub-sub").textContent = head.sub;
  }

  if (ui.page === "home") {
    patch("r-devices", devicesHtml());
    $("device-menu-error").textContent = ui.errors["hide-device"] || "";
  } else if (ui.page === "settings") {
    const note = ui.settingsNote;
    patch("r-settings-status", note ? `<span class="${note.ok ? "" : "is-bad"}">${esc(note.text)}</span>` : "");
    $("start-at-login").checked = prefs.startAtLogin;
    $("visible-devices").disabled = ui.busy.has("save-visible-devices");
  } else if (ui.page === "cast") {
    patch("send-head", sendHeadHtml());
    patch("device-extra", deviceExtraHtml());
  } else if (ui.page === "mirror") {
    patch("send-head", mirrorHeadHtml());
    OapMirror.render();
  }
  syncBusy();
  OapMirror.tick();
  reportHeight();
}

// ---------- the panel's size follows its content ----------
let reportedHeight = 0;
function reportHeight() {
  const body = $("pop-body"), cs = getComputedStyle(body);
  const pad = parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom);
  const height = (id) => $(id).getBoundingClientRect().height;   // fractional: the footer has a half-pixel border
  const h = Math.ceil(height("panel-head") + height("panel-subhead") + height("send-head") + height("pop-content") + pad + height("panel-foot"));
  if (Math.abs(h - reportedHeight) < 1) return;
  reportedHeight = h;
  invoke("panel_fit", { height: h }).catch(() => {});
}
new ResizeObserver(reportHeight).observe($("pop-content"));

function goTo(page) {
  ui.page = page;
  render();
}

// ---------- actions ----------
/** Runs one action: only its own control shows busy, and a failure is shown next to it. */
async function run(action, fn) {
  if (ui.busy.has(action)) return;
  ui.busy.add(action);
  delete ui.errors[action];
  render();
  try {
    return await fn();
  } catch (err) {
    ui.errors[action] = String(err);
  } finally {
    ui.busy.delete(action);
    render();
  }
}

// ---------- devices (casting itself lives in cast.js) ----------
const RESCAN_AFTER_MS = 60000;

async function scan() {
  if (ui.scanning) return;
  ui.scanning = true;
  ui.scanError = null;
  render();
  try {
    ui.devices = await OapCast.scan();
    ui.scanned = true;
    // Keep the open device page pointing at the fresh entry for the same device.
    if (ui.target) ui.target = sendRows().find((d) => d.identifier === ui.target.identifier) || ui.target;
  } catch (err) {
    ui.scanError = String(err);
  } finally {
    ui.scanning = false;
    ui.lastScan = Date.now();
    render();
  }
}

/** Devices appear by themselves: the first time the panel opens, when it opens again (if the list is
 *  old), and after a network change. A scan starts the cast sidecar, so nothing scans until the panel
 *  has been shown: a boot launch stays idle. */
function scanIfStale() {
  if (ui.preferencesReady && ui.panelSeen && Date.now() - ui.lastScan > RESCAN_AFTER_MS) scan();
}

function panelShown() {
  ui.panelSeen = true;
  scanIfStale();
}

function selectDevice(identifier) {
  const d = sendRows().find((x) => x.identifier === identifier);
  if (!d) return;
  ui.target = d;
  showDevicePage();
  goTo("cast");
}

// ---------- add device by address (add-device.js) ----------
$("page-add-device").innerHTML = AddDevice.pageHtml();
AddDevice.mount($("page-add-device"), {
  invoke,
  scanHosts: (host) => OapCast.scan([host]),
  open: () => goTo("add-device"),
  done: () => goTo("home"),
  refresh: refreshAddedDevices,
});

/** Fills the device page. The Mirror screen tile comes from the mirror code (window.OapMirror) for a
 *  device that can take a mirror; until that code is present the page is Cast media alone. */
function showDevicePage() {
  const d = ui.target;
  const mirrorTile = !isSpeaker(d) && window.OapMirror && OapMirror.tile ? OapMirror.tile(d) : null;
  // A device that can't take a cast clears the cast part, so nothing (a drop) still goes to the last one.
  if (canCast(d)) OapCast.show(d, { speaker: isSpeaker(d), mirrorTile });
  else OapCast.show(null);
  $("cast-media").hidden = !canCast(d);
}

/** Below the cast part: the Mirror tile alone for a device that can mirror but not cast (added by
 *  address, and no cast scan answered), then Remove for a device added by address. */
function deviceExtraHtml() {
  const d = ui.target;
  const mirrorOnly = !canCast(d) && !isSpeaker(d) && window.OapMirror && OapMirror.tile;
  return (mirrorOnly ? `<div class="send-body"><div class="oai-tiles">${OapMirror.tile(d)}</div></div>` : "") + AddDevice.removeHtml(d);
}

/** Opens the Mirror sheet from the open device page. */
function openMirror() {
  ui.mirrorFrom = ui.page;
  OapMirror.open(ui.target);
  goTo("mirror");
}

/** Back goes up one level: the Mirror sheet returns to the page it was opened from. */
function back() {
  goTo(ui.page === "mirror" && ui.mirrorFrom === "cast" && ui.target ? "cast" : "home");
}

/** A mirror status change: refresh the open device's tile (it carries the live state), then render.
 *  Also while the sheet is open, so going back shows the tile as it is now. */
function mirrorChanged() {
  if (ui.target) showDevicePage();
  render();
}

// ---------- events ----------
document.addEventListener("click", (e) => {
  const dev = e.target.closest("[data-device]");
  if (dev) return selectDevice(dev.dataset.device);
  const action = e.target.closest("[data-action]");
  if (!action || action.disabled) return;
  const name = action.dataset.action;
  switch (name) {
    case "scan": return scan();
    case "home": return goTo("home");
    case "settings": return ui.page === "settings" ? goTo("home") : openSettings();
    case "back": return back();
    case "mirror": return openMirror();
    case "toggle-hidden":
      ui.showHidden = !ui.showHidden;
      action.textContent = ui.showHidden ? "Hide hidden devices" : "Show hidden devices";
      $("more-menu").hidePopover();
      return render();
    case "hide-device": {
      const { identifier } = action.dataset;
      const hidden = !prefs.hiddenDevices.includes(identifier);
      $("device-menu").hidePopover();
      return run("hide-device", async () => {
        prefs.hiddenDevices = await invoke("set_device_hidden", { identifier, hidden });
      });
    }
  }
});

document.addEventListener("contextmenu", (e) => {
  const row = e.target.closest("[data-device]");
  if (!row) return;
  e.preventDefault();
  const menu = $("device-menu");
  const item = menu.querySelector("button");
  item.dataset.identifier = row.dataset.device;
  item.textContent = prefs.hiddenDevices.includes(row.dataset.device) ? "Unhide device" : "Hide device";
  const bounds = row.getBoundingClientRect();
  menu.showPopover();
  menu.style.left = Math.max(0, Math.min(e.clientX || bounds.left, innerWidth - menu.offsetWidth)) + "px";
  menu.style.top = Math.max(0, Math.min(e.clientY || bounds.bottom, innerHeight - menu.offsetHeight)) + "px";
  item.focus();
});

document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (document.querySelector(":popover-open")) return;
  if (ui.page !== "home") back();
  else invoke("panel_hide").catch(() => {});
});

document.addEventListener("change", async (e) => {
  const key = e.target.dataset.pref;
  if (!key) return;
  const before = prefs[key];
  prefs[key] = e.target.checked;
  try {
    await savePrefs();
    ui.settingsNote = null;
  } catch (err) {
    prefs[key] = before;
    e.target.checked = before;
    ui.settingsNote = { ok: false, text: String(err) };
  }
  render();
});

function openSettings() {
  ui.settingsNote = null;
  $("visible-devices").value = prefs.visibleDevices.join("\n");
  goTo("settings");
}

$("visibility-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const input = $("visible-devices");
  await run("save-visible-devices", async () => {
    prefs.visibleDevices = await invoke("set_visible_devices", { devices: input.value.split(/\r?\n/) });
    input.value = prefs.visibleDevices.join("\n");
    ui.settingsNote = { ok: true, text: "Visible devices saved." };
  });
  if (ui.errors["save-visible-devices"]) {
    ui.settingsNote = { ok: false, text: ui.errors["save-visible-devices"] };
    render();
  }
});

listen("panel-shown", panelShown);
listen("network-changed", () => { ui.lastScan = 0; scanIfStale(); });

OapCast.mount($("cast-media"), render, { shown: () => ui.page === "cast" });
OapMirror.mount($("mirror-sheet"), { changed: mirrorChanged, devices: mirrorTargets, back });
MirrorAdvanced.mount($("mirror-sheet").querySelector('[data-slot="mirror-advanced"]'));

(async () => {
  await loadPrefs();
  ui.preferencesReady = true;
  render();
  scanIfStale();
  // A manual launch may have shown the panel before "panel-shown" was listened for.
  if (await invoke("panel_visible").catch(() => false)) panelShown();
})();
