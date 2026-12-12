"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const fmt = (n) => Number(n).toLocaleString("en-US");
const ICO_PLUS = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>';
const ICO_CHECK = '<svg class="ico-svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 12.5l5 5L19.5 7"/></svg>';
const ICO_CHEV_R = '<svg class="btn-ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 5.5L16 12l-6.5 6.5"/></svg>';
const ICO_SUN = '<svg class="theme-ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2.5v2.2M12 19.3v2.2M2.5 12h2.2M19.3 12h2.2M5 5l1.6 1.6M17.4 17.4L19 19M19 5l-1.6 1.6M6.6 17.4L5 19"/></svg>';
const ICO_MOON = '<svg class="theme-ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13.6A8.2 8.2 0 1 1 10.4 4a6.6 6.6 0 0 0 9.6 9.6z"/></svg>';
function themeBtnHTML(current) {
  return current === "light" ? ICO_MOON + "<span>Dark</span>" : ICO_SUN + "<span>Light</span>";
}
const fmtDur = (ms) => {
  if (!ms) return "";
  const sec = Math.round(ms / 1000);
  return Math.floor(sec / 60) + ":" + String(sec % 60).padStart(2, "0");
};

// Cover art goes through the backend's disk cache: the img starts on
// the logo placeholder and swaps to the cached copy when it lands.
async function hydrateArtwork(root) {
  root.querySelectorAll("img[data-art]").forEach(async (img) => {
    const url = img.getAttribute("data-art");
    try {
      img.src = await invoke("artwork", { url });
      img.removeAttribute("data-art");
    } catch (e) { /* no cover, the placeholder stays */ }
  });
}

let setup = null;
let settingsCache = null;
let session = { on: false, label: "Off", detail: "", track_name: null, minutes_today: 0, cap_minutes: 240 };
let picks = [];
let activeKind = "artist";
let loginUrl = null;
let catalogUrl = null;
let w3Settled = false;
let catSettled = false;
let loginPoll = null;
let playbackLoginUrl = null;
let playbackPoll = null;
let playbackBusy = false;
let catalogBusy = false;
let acctError = { playback: "", search: "" };
let acctFallbackOpen = { playback: false, search: false };

// ---------- splash ----------
function hideSplash() { $("splash").classList.add("gone"); }
$("splash").addEventListener("click", hideSplash);
setTimeout(hideSplash, 3450);

// ---------- copy buttons ----------
// The webview clipboard is denied on this origin, so the backend
// does the copying (wl-copy / xclip / pbcopy / clip). The web APIs
// stay as fallbacks for anywhere the backend cannot.
async function copyText(text) {
  try { await invoke("copy_text", { text }); return true; } catch (e) { /* fall through */ }
  try { await navigator.clipboard.writeText(text); return true; } catch (e) { /* fall through */ }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed"; ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.focus(); ta.select(); ta.setSelectionRange(0, text.length);
  let ok = false;
  try { ok = document.execCommand("copy"); } catch (e) { ok = false; }
  ta.remove();
  return ok;
}
document.querySelectorAll(".copy").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const text = btn.getAttribute("data-copy");
    if (!text) return;
    const ok = await copyText(text);
    const old = btn.dataset.label || btn.textContent;
    btn.dataset.label = old;
    btn.textContent = ok ? "Copied" : "Copy failed";
    btn.classList.toggle("copy-ok", ok);
    setTimeout(() => { btn.textContent = old; btn.classList.remove("copy-ok"); }, 1200);
  });
});

// ---------- wizard ----------
function showStep(n) {
  if (n !== 4 && loginPoll) { clearInterval(loginPoll); loginPoll = null; }
  window.scrollTo(0, 0);
  [1, 2, 3, 4].forEach((i) => $("wstep-" + i).classList.toggle("hidden", i !== n));
  const stepEl = $("wstep-" + n);
  const stepDir = n >= (showStep._last || 1) ? "step-enter-fwd" : "step-enter-back";
  showStep._last = n;
  stepEl.classList.remove("step-enter-fwd", "step-enter-back");
  void stepEl.offsetWidth;
  stepEl.classList.add(stepDir);
  $("wdone").classList.add("hidden");
  $("wizard-kicker").textContent = "0" + n + " / 04";
  if (n === 3) prepStep3();
  if (n === 4) prepStep4();
}
function showWizard() {
  $("shell").classList.add("hidden");
  $("wizard").classList.remove("hidden");
  // Re-running setup must not start from a blank ID field: the
  // stored one is prefilled, and Skip below keeps it.
  if (settingsCache && settingsCache.client_id) {
    $("client-id-input").value = settingsCache.client_id;
  }
  showStep(1);
}
function showDone() {
  window.scrollTo(0, 0);
  [1, 2, 3, 4].forEach((i) => $("wstep-" + i).classList.add("hidden"));
  $("wdone").classList.remove("hidden");
  $("wizard-kicker").textContent = "Done";
}
function showShell() {
  $("wizard").classList.add("hidden");
  $("shell").classList.remove("hidden");
  refreshSwitch();
  loadPlan();
}

$("risk-check").addEventListener("change", (e) => { $("w1-next").disabled = !e.target.checked; });
$("w1-next").addEventListener("click", () => showStep(2));
$("open-dashboard").addEventListener("click", () => invoke("open_url", { url: "https://developer.spotify.com/dashboard/create" }));
document.querySelectorAll("[data-back]").forEach((b) =>
  b.addEventListener("click", () => showStep(Number(b.getAttribute("data-back")))));

$("w2-next").addEventListener("click", async () => {
  const id = $("client-id-input").value.trim();
  $("w2-error").classList.add("hidden");
  try {
    setup = await invoke("save_client_id", { clientId: id });
    showStep(3);
  } catch (e) {
    $("w2-error").textContent = String(e);
    $("w2-error").classList.remove("hidden");
  }
});
$("w2-skip").addEventListener("click", async () => {
  try {
    if (settingsCache && settingsCache.client_id) {
      // Skip means "keep what I have", not "delete my client ID".
      showStep(3);
      return;
    }
    setup = await invoke("skip_client_id");
    showStep(4);
  } catch (e) {
    $("w2-error").textContent = String(e);
    $("w2-error").classList.remove("hidden");
  }
});

function w3SetStatus(text, cls) {
  const st = $("w3-status");
  if (!text) { st.textContent = ""; st.classList.add("hidden"); return; }
  st.textContent = text;
  st.className = "status-line" + (cls ? " " + cls : "");
}
function w3ShowConnect() {
  $("w3-link").classList.add("hidden");
  $("w3-test").classList.remove("hidden");
}
async function prepStep3() {
  setup = await invoke("get_setup_status");
  if (setup.catalog === "ready") {
    $("w3-link").classList.add("hidden");
    $("w3-test").classList.add("hidden");
    w3SetStatus("Catalog login is already done. Picking is unlocked.", "ok");
    $("w3-next").disabled = false;
  } else {
    w3ShowConnect();
    w3SetStatus(null);
    $("w3-next").disabled = true;
  }
}
$("w3-test").addEventListener("click", async () => {
  const st = $("w3-status");
  $("w3-test").disabled = true;
  w3Settled = false;
  try {
    if (setup && setup.catalog === "ready") {
      const res = await invoke("catalog_test");
      reportTest(res, st);
    } else {
      w3SetStatus(null);
      $("w3-test").classList.add("hidden");
      $("w3-link").classList.remove("hidden");
      $("w3-fallback").classList.add("hidden");
      const url = await invoke("catalog_login_begin");
      catalogUrl = url;
      $("w3-copy").setAttribute("data-copy", url);
      try { await invoke("open_url", { url }); } catch (e) { /* the recovery actions on screen cover a failed open */ }
      const res = await invoke("catalog_login_finish");
      if (!w3Settled) { w3Settled = true; reportTest(res, st); }
    }
  } catch (e) {
    if (!w3Settled) {
      w3Settled = true;
      w3ShowConnect();
      w3SetStatus("Sign-in failed: " + String(e), "bad");
    }
  }
  $("w3-test").disabled = false;
});
$("w3-paste-submit").addEventListener("click", async () => {
  const st = $("w3-status");
  const pasted = $("w3-paste").value.trim();
  if (!pasted) {
    w3SetStatus("Paste the full address from the browser tab first.", "bad");
    return;
  }
  try {
    const res = await invoke("catalog_login_submit", { pasted });
    if (!w3Settled) { w3Settled = true; reportTest(res, st); }
  } catch (e) {
    if (!w3Settled) {
      w3Settled = true;
      w3SetStatus("Sign-in failed: " + String(e), "bad");
    }
  }
});
$("w3-open").addEventListener("click", () => { if (catalogUrl) invoke("open_url", { url: catalogUrl }); });
$("w3-fallback-toggle").addEventListener("click", () => { $("w3-fallback").classList.toggle("hidden"); });
function reportTest(res, st) {
  if (res.in_flight) {
    w3SetStatus("Sign-in still in progress. Finish it in your browser.", "");
    return;
  }
  if (res.passed) {
    $("w3-link").classList.add("hidden");
    $("w3-test").classList.add("hidden");
    w3SetStatus("Passed. Artist search works, first hit: " + (res.sample_artist || "someone") + ".", "ok");
    $("w3-next").disabled = false;
  } else {
    w3ShowConnect();
    w3SetStatus("Failed: " + (res.reason || "unknown error"), "bad");
  }
}
$("w3-next").addEventListener("click", () => showStep(4));

// Step 4 paints from the same state as the account rows; the flow
// itself is startPlaybackSignIn, shared with Settings and the
// Switch screen, so the browser return works the same everywhere.
function paintWizardPlayback() {
  const st = $("w4-status");
  if (!st) return;
  const connected = !!setup && setup.playback === "signed_in";
  if (connected) {
    st.textContent = "Connected.";
    st.className = "status-line ok";
    $("w4-connect").classList.add("hidden");
    $("w4-login").classList.add("hidden");
    $("w4-next").disabled = false;
  } else if (playbackBusy) {
    st.textContent = "";
    st.className = "status-line";
    $("w4-connect").classList.add("hidden");
    $("w4-login").classList.remove("hidden");
    $("w4-next").disabled = true;
  } else {
    st.textContent = acctError.playback || "Not connected yet.";
    st.className = "status-line" + (acctError.playback ? " bad" : "");
    $("w4-connect").classList.remove("hidden");
    $("w4-connect").disabled = false;
    $("w4-login").classList.add("hidden");
    $("w4-next").disabled = true;
  }
}
async function prepStep4() {
  setup = await invoke("get_setup_status");
  paintWizardPlayback();
}
$("w4-connect").addEventListener("click", () => startPlaybackSignIn());
$("w4-open").addEventListener("click", () => { if (playbackLoginUrl) invoke("open_url", { url: playbackLoginUrl }); });
$("w4-fallback-toggle").addEventListener("click", () => { $("w4-fallback").classList.toggle("hidden"); });
$("w4-finish").addEventListener("click", async () => {
  const redirect = $("w4-redirect").value.trim();
  if (!redirect) { acctError.playback = "Paste the address your browser landed on first."; paintWizardPlayback(); return; }
  $("w4-finish").disabled = true;
  await submitPlaybackPaste(redirect);
  $("w4-finish").disabled = false;
});
$("w4-next").addEventListener("click", async () => {
  const st = $("w4-status");
  try {
    await invoke("complete_setup");
    showDone();
  } catch (e) {
    st.textContent = "Finishing setup failed: " + String(e);
    st.className = "status-line bad";
  }
});
$("done-open").addEventListener("click", showShell);

// ---------- shell nav ----------
// Four tabs carry the loop; Settings lives behind the header gear
// (cleanup pass, research section 6). One showScreen drives both.
const TAB_ORDER = ["switch", "picks", "plan", "larp"];
const ALL_SCREENS = ["switch", "picks", "plan", "larp", "settings"];
let currentScreen = "switch";
function showScreen(name) {
  const from = TAB_ORDER.indexOf(currentScreen);
  const to = TAB_ORDER.indexOf(name);
  const dir = (to === -1 ? TAB_ORDER.length : to) >= (from === -1 ? TAB_ORDER.length : from) ? "enter-fwd" : "enter-back";
  currentScreen = name;
  if (name !== "picks" && window.__previewStop) window.__previewStop();
  document.querySelectorAll(".tab").forEach((t) => t.classList.toggle("active", t.dataset.screen === name));
  $("settings-gear").classList.toggle("active", name === "settings");
  const glider = document.getElementById("tab-glider");
  if (glider) {
    glider.style.opacity = to === -1 ? "0" : "1";
    if (to !== -1) glider.style.transform = "translateX(" + to * 100 + "%)";
  }
  ALL_SCREENS.forEach((n) =>
    $("screen-" + n).classList.toggle("hidden", n !== name));
  window.scrollTo(0, 0);
  const screen = $("screen-" + name);
  screen.classList.remove("screen-enter", "enter-fwd", "enter-back");
  void screen.offsetWidth;
  screen.classList.add("screen-enter", dir);
  if (name === "picks") loadTopStuff();
  if (name === "plan") loadPlan();
  if (name === "larp") loadLarp();
  if (name === "settings") { $("settings-status").textContent = ""; loadSettings(); }
  if (name === "switch") refreshSwitch();
}
document.querySelectorAll(".tab").forEach((tab) => {
  tab.addEventListener("click", () => showScreen(tab.dataset.screen));
});
$("settings-gear").addEventListener("click", () => showScreen("settings"));
function goToScreen(name) {
  showScreen(name);
}
$("theme-toggle").addEventListener("click", async () => {
  const prev = document.documentElement.getAttribute("data-theme") === "light" ? "light" : "dark";
  const next = prev === "light" ? "dark" : "light";
  document.documentElement.classList.add("theme-anim");
  document.documentElement.setAttribute("data-theme", next);
  $("theme-toggle").innerHTML = themeBtnHTML(next);
  setTimeout(() => document.documentElement.classList.remove("theme-anim"), 420);
  try {
    const fresh = await invoke("get_settings");
    fresh.theme = next;
    settingsCache = await invoke("save_settings", { dto: fresh });
    if (window.__syncThemeCsel) window.__syncThemeCsel(next);
  } catch (e) {
    // The stored theme did not change; put the window back to match.
    document.documentElement.setAttribute("data-theme", prev);
    $("theme-toggle").innerHTML = themeBtnHTML(prev);
  }
});

// ---------- switch ----------
let wasOn = false;
// The logo follows the switch: off is the plain Spotify logo,
// on drops the mask. Mask drop finishing hands the logo over to
// the quiet larping loop while playing, or the still masked
// state while armed (starting, paused for you, waiting).
$("switch-logo").querySelector(".mask").addEventListener("animationend", (e) => {
  const logoEl = $("switch-logo");
  if (e.target === e.currentTarget && logoEl.classList.contains("is-dropping") && session.on) {
    logoEl.classList.remove("is-dropping");
    logoEl.classList.add(session.state === "playing" ? "is-larping" : "is-masked");
  }
});

// The hero screen carries one status line and one quiet read-out.
// The rotating joke lines, the session clock, and the device strip
// came off in the cleanup pass: one joke per screen, and this screen's
// joke is the status line.
const GENERIC_OFF_DETAIL = "Flip on when you go to bed or step away.";
function renderSession() {
  const btn = $("big-switch");
  const st = session.state || (session.on ? "playing" : "off");
  // Green is earned: only a track observed actually playing gets it.
  // Starting, paused, and waiting hold the knob over in dim green.
  btn.classList.toggle("on", st === "playing");
  btn.classList.toggle("held", st === "starting" || st === "paused" || st === "waiting");
  const status = $("switch-status");
  const now = $("switch-now");
  if (st === "playing") {
    status.textContent = "On. Nobody can tell.";
    now.textContent = session.minutes_today + " of " + session.cap_minutes + " min today.";
  } else if (st === "starting") {
    status.textContent = "Starting.";
    now.textContent = session.detail || "Loading your first track.";
  } else if (st === "paused" || st === "waiting") {
    status.textContent = (session.label || "Paused") + ".";
    // Player card carries his track and device; detail keeps only
    // the wait, no duplicate song line above the card.
    const detail = session.detail || "";
    const tail = detail.indexOf("Larber ");
    now.textContent = session.track_name && tail > 0 ? detail.slice(tail) : detail;
  } else if (st === "halted") {
    status.textContent = /[.!?]$/.test(session.label || "") ? session.label : (session.label || "Halted") + ".";
    now.textContent = session.detail || "";
  } else if (session.label && session.label !== "Off") {
    // A refusal with a headline of its own.
    status.textContent = /[.!?]$/.test(session.label) ? session.label : session.label + ".";
    now.textContent = session.detail || "";
  } else {
    // Off. A refusal carries its reason in detail; the generic
    // guidance line and an empty detail both mean a plain off.
    const reason = session.detail && session.detail !== GENERIC_OFF_DETAIL
      ? session.detail : "";
    status.textContent = reason || "Off. Total silence.";
    now.textContent = "";
  }
  $("switch-start-anyway").classList.toggle(
    "hidden", !(st === "paused" || st === "waiting"));
  $("switch-nopicks").classList.toggle("hidden", picks.length > 0 || session.on);
  const logoEl = $("switch-logo");
  // Mask on whenever the session is armed (playing, starting,
  // paused for you, waiting - the knob is over in all of them),
  // off only when fully off or halted. Flip-on drops it in,
  // flip-off lifts it off via the CSS transition.
  if (session.on && !wasOn) {
    logoEl.classList.remove("is-larping", "is-masked");
    logoEl.classList.add("is-dropping");
  } else if (st === "playing") {
    logoEl.classList.remove("is-dropping", "is-masked");
    logoEl.classList.add("is-larping");
  } else if (session.on) {
    if (!logoEl.classList.contains("is-dropping")) {
      logoEl.classList.remove("is-larping");
      logoEl.classList.add("is-masked");
    }
  } else {
    logoEl.classList.remove("is-dropping", "is-larping", "is-masked");
  }
  const flippedOn = session.on && !wasOn;
  wasOn = session.on;
  if (flippedOn && window.__previewStop) window.__previewStop();
  renderNowCard(st);
}
// Now playing card: queue track while larping, his track and device
// while paused for him, hidden when off. Progress moves on a one
// second tick from the last backend anchor, no animation loop, and
// the tick does nothing while the window is hidden.
let nowAnchor = null;
function fmtClock(ms) {
  const t = Math.max(0, Math.floor(ms / 1000));
  return Math.floor(t / 60) + ":" + String(t % 60).padStart(2, "0");
}
let nowShownKey = "";
function renderNowCard(st) {
  const card = $("now-card");
  const live = (st === "playing" || st === "paused") && session.track_name;
  const name = live ? session.track_name : session.last_track_name;
  card.classList.toggle("hidden", !name);
  if (!name) { nowAnchor = null; nowShownKey = ""; return; }
  const stateLabel = st === "playing" ? "Larping"
    : st === "paused" ? (session.now_device ? "Yours, on " + session.now_device : "Yours")
    : "Last played";
  const artist = live ? (session.now_artist || "") : (session.last_artist || "");
  const image = live ? session.now_image : session.last_image;
  const key = name + "|" + stateLabel + "|" + (image || "");
  if (key !== nowShownKey) {
    nowShownKey = key;
    $("now-title").textContent = name;
    $("now-state").textContent = stateLabel;
    $("now-sub").textContent = artist;
    const art = $("now-art");
    const src = image || "assets/logo.svg";
    if (!art.src.endsWith(src)) art.src = src;
    // One quiet fade on track change, transform and opacity only.
    card.classList.remove("now-swap"); void card.offsetWidth; card.classList.add("now-swap");
  }
  card.classList.toggle("is-playing", st === "playing" || st === "paused");
  const duration = live ? session.now_duration_ms : session.last_duration_ms;
  // Backend progress is coarse and can sit at 0; resetting the anchor
  // on every poll pinned elapsed at 0:00. Keep a running anchor for
  // the same track unless the backend is clearly ahead of it.
  const backendProgress = live ? session.now_progress_ms : null;
  const localElapsed = nowAnchor && nowAnchor.key === key
    ? nowAnchor.progress + (nowAnchor.playing ? Date.now() - nowAnchor.at : 0) : null;
  if (duration && localElapsed != null && st === "playing"
      && (backendProgress == null || backendProgress <= localElapsed + 2000)) {
    nowAnchor = { key, at: Date.now(), progress: Math.min(localElapsed, duration), duration, playing: true };
  } else if (duration && live && backendProgress != null) {
    nowAnchor = { key, at: Date.now(), progress: backendProgress, duration, playing: st === "playing" };
  } else {
    nowAnchor = duration ? { key, at: Date.now(), progress: 0, duration, playing: false } : null;
  }
  paintNowProgress();
}

function paintNowProgress() {
  if (!nowAnchor) { $("now-fill").style.width = "0"; $("now-elapsed").textContent = ""; $("now-total").textContent = ""; return; }
  const elapsed = Math.min(nowAnchor.duration,
    nowAnchor.progress + (nowAnchor.playing ? Date.now() - nowAnchor.at : 0));
  $("now-fill").style.width = (elapsed / nowAnchor.duration * 100) + "%";
  $("now-elapsed").textContent = fmtClock(elapsed);
  $("now-total").textContent = fmtClock(nowAnchor.duration);
}
setInterval(() => { if (!document.hidden && nowAnchor) paintNowProgress(); }, 1000);
// Pause every infinite animation while hidden or unfocused.
function syncWinIdle() {
  document.body.classList.toggle("win-idle", document.hidden || !document.hasFocus());
}
document.addEventListener("visibilitychange", syncWinIdle);
window.addEventListener("blur", syncWinIdle);
window.addEventListener("focus", syncWinIdle);
syncWinIdle();
$("switch-nopicks").addEventListener("click", () => goToScreen("picks"));
async function refreshSwitch() {
  try {
    session = await invoke("get_session");
    renderSession();
  } catch (e) {
    // Never leave a stale green switch up on a failed read.
    $("switch-status").textContent = "State unknown.";
    $("switch-now").textContent = "Could not read the session: " + String(e);
  }
  refreshSetup();
}
$("big-switch").addEventListener("click", async () => {
  $("big-switch").disabled = true;
  try {
    session = session.on ? await invoke("switch_off") : await invoke("switch_on");
    renderSession();
  } catch (e) {
    // The backend may still be running; re-read instead of
    // fabricating an off/halted DTO with invented numbers.
    await refreshSwitch();
    $("switch-now").textContent = String(e);
  }
  $("big-switch").disabled = false;
});
$("switch-start-anyway").addEventListener("click", async () => {
  $("switch-start-anyway").disabled = true;
  try {
    session = await invoke("switch_start_anyway");
    renderSession();
  } catch (e) {
    await refreshSwitch();
    $("switch-now").textContent = String(e);
  }
  $("switch-start-anyway").disabled = false;
});
listen("session-status", (event) => { session = event.payload; renderSession(); })
  .catch((e) => console.warn("session events unavailable, polling instead", e));
// Live updates must not depend on the event channel alone. It was
// silently denied by the Tauri ACL (no capability granted
// core:event), the listen promise rejected unheard, and the Switch
// screen only refreshed when a tab switch re-read the session.
// Poll the backend truth once a second while the Switch screen is
// up or a session is running, rendering only on change, so
// Starting, green, track names, and minutes all move in place
// even if events break again.
let lastSessionJson = "";
setInterval(async () => {
  if (currentScreen !== "switch" && !session.on) return;
  try {
    const fresh = await invoke("get_session");
    const key = JSON.stringify(fresh);
    if (key !== lastSessionJson) {
      lastSessionJson = key;
      session = fresh;
      renderSession();
    }
  } catch (e) { /* next tick retries; refreshSwitch reports */ }
}, 1000);


// ---------- accounts: one row component, everywhere ----------
// Playback and Search are the same thing twice, so they render from
// one function with one vocabulary, in Settings and on the Switch
// screen alike. Connected is quiet: a dot, the word, and Sign out as
// a small text action. Signed out is an invitation: one Sign in
// button. Waiting says one calm line and finishes on its own through
// the loopback return; pasting a link lives only behind the
// "Browser did not come back?" disclosure.
const ACCTS = {
  playback: { name: "Playback", sub: "Plays while you sleep",
    hint: "Your Spotify sign-in for playing. This is the one that counts minutes." },
  search: { name: "Search", sub: "Finds artists and albums",
    hint: "Your Spotify sign-in for finding songs and mixing in your library." },
};
function acctConnected(kind) {
  if (!setup) return false;
  return kind === "playback" ? setup.playback === "signed_in" : setup.catalog === "ready";
}
function acctBusy(kind) { return kind === "playback" ? playbackBusy : catalogBusy; }
function acctRowHTML(kind) {
  const a = ACCTS[kind];
  const connected = acctConnected(kind);
  const busy = acctBusy(kind);
  const err = acctError[kind];
  let side;
  if (busy) {
    side = `<span class="acct-waiting"><span class="wait-dot"></span>Waiting</span>`;
  } else if (connected) {
    side = `<span class="acct-done"><span class="acct-dot"></span>Connected</span>
      <button class="acct-signout" data-acct-action="signout" data-acct="${kind}">Sign out</button>`;
  } else if (kind === "search" && setup && setup.catalog === "not_configured") {
    // No client ID yet: Sign in here could only error. Offer the
    // step that actually unblocks it.
    side = `<button class="btn small acct-signin" data-acct-action="addclient" data-acct="${kind}">Add client ID</button>`;
  } else if (kind === "search" && setup && setup.catalog === "error") {
    side = `<span class="acct-waiting">Store unavailable</span>`;
  } else {
    side = `<button class="btn small acct-signin" data-acct-action="signin" data-acct="${kind}">Sign in</button>`;
  }
  let extra = "";
  if (busy) {
    extra = `<div class="acct-extra">
      <p class="acct-wait-line">Approve in your browser. This finishes on its own.</p>
      <p class="quiet-row">
        <button class="text-action" data-acct-action="open" data-acct="${kind}">Open the page again</button>
        <button class="text-action" data-acct-action="fallback" data-acct="${kind}">Browser did not come back?</button>
      </p>
      <div class="acct-fallback${acctFallbackOpen[kind] ? "" : " hidden"}">
        <input type="text" data-acct-paste="${kind}" placeholder="Paste the address your browser landed on" autocomplete="off" spellcheck="false">
        <button class="btn small" data-acct-action="finish" data-acct="${kind}">Finish sign-in</button>
      </div>
    </div>`;
  } else if (err) {
    extra = `<p class="acct-error">${esc(err)}</p>`;
  } else if (kind === "search" && setup && setup.catalog === "error") {
    extra = `<p class="acct-error">The sign-in store could not be read. Unlock your keyring, then reopen the app.</p>`;
  }
  return `<div class="acct" data-acct-row="${kind}" title="${a.hint}">
    <div class="acct-line">
      <span class="acct-main"><span class="acct-name">${a.name}</span><span class="acct-sub">${a.sub}</span></span>
      <span class="acct-side">${side}</span>
    </div>${extra}
  </div>`;
}
function renderAccounts() {
  // Keep anything typed into a paste field across the re-render.
  const typed = {};
  document.querySelectorAll("[data-acct-paste]").forEach((el) => {
    if (el.value) typed[el.getAttribute("data-acct-paste")] = el.value;
  });
  const rows = $("acct-rows");
  if (rows) rows.innerHTML = acctRowHTML("playback") + acctRowHTML("search");
  const card = $("switch-signin");
  if (card) {
    const missing = ["playback", "search"].filter(
      (k) => !acctConnected(k) || acctBusy(k) || acctError[k]);
    card.innerHTML = missing.map(acctRowHTML).join("");
    card.classList.toggle("hidden", missing.length === 0);
    $("screen-switch").classList.toggle("has-signin", missing.length > 0);
  }
  document.querySelectorAll("[data-acct-paste]").forEach((el) => {
    const v = typed[el.getAttribute("data-acct-paste")];
    if (v) el.value = v;
  });
  paintWizardPlayback();
}
async function refreshSetup() {
  try { setup = await invoke("get_setup_status"); } catch (e) { /* keep the last known state */ }
  renderAccounts();
}
document.addEventListener("click", (e) => {
  const btn = e.target.closest("[data-acct-action]");
  if (!btn) return;
  const kind = btn.getAttribute("data-acct");
  const action = btn.getAttribute("data-acct-action");
  if (action === "addclient") {
    showScreen("settings");
    const field = $("set-client-id");
    if (field) { field.scrollIntoView({ block: "center" }); field.focus(); }
  } else if (action === "signin") {
    if (kind === "playback") startPlaybackSignIn(); else startCatalogSignIn();
  } else if (action === "signout") {
    signOutAcct(kind);
  } else if (action === "open") {
    const url = kind === "playback" ? playbackLoginUrl : catalogUrl;
    if (url) invoke("open_url", { url });
  } else if (action === "fallback") {
    acctFallbackOpen[kind] = !acctFallbackOpen[kind];
    renderAccounts();
  } else if (action === "finish") {
    const input = btn.closest(".acct").querySelector("[data-acct-paste]");
    const pasted = input ? input.value.trim() : "";
    if (!pasted) { acctError[kind] = "Paste the address your browser landed on first."; renderAccounts(); return; }
    if (kind === "playback") submitPlaybackPaste(pasted); else submitCatalogPaste(pasted);
  }
});
async function signOutAcct(kind) {
  try {
    await invoke(kind === "playback" ? "sign_out_playback" : "sign_out_catalog");
    acctError[kind] = "";
  } catch (e) {
    acctError[kind] = "Sign-out failed: " + String(e);
  }
  await refreshSetup();
  await refreshSwitch();
  if (currentScreen === "settings") loadSettings();
}
// Playback sign-in: the browser returns to the app's own loopback
// listener (127.0.0.1:8898) and the row flips by itself. Polling
// runs until it lands or fails, never stops at the link.
async function startPlaybackSignIn() {
  if (playbackBusy) return;
  stopPlaybackPoll();
  playbackBusy = true;
  playbackLoginUrl = null;
  acctError.playback = "";
  acctFallbackOpen.playback = false;
  renderAccounts();
  try {
    const res = await invoke("playback_login_start");
    if (res.state === "signed_in") { playbackBusy = false; await refreshSetup(); return; }
    if (res.state === "failed") { playbackSignInFailed(res.error); return; }
    let opened = false;
    playbackPoll = setInterval(async () => {
      let poll;
      try { poll = await invoke("playback_login_poll"); } catch (e) { return; }
      if (poll.url && !opened) {
        opened = true;
        playbackLoginUrl = poll.url;
        try { await invoke("open_url", { url: poll.url }); } catch (e) { /* the row offers Open again */ }
      }
      if (poll.state === "signed_in") {
        stopPlaybackPoll();
        playbackBusy = false;
        await refreshSetup();
      } else if (poll.state === "failed") {
        playbackSignInFailed(poll.error);
      }
    }, 900);
  } catch (e) {
    playbackBusy = false;
    acctError.playback = "Could not start sign-in: " + String(e);
    renderAccounts();
  }
}
function stopPlaybackPoll() {
  if (playbackPoll) { clearInterval(playbackPoll); playbackPoll = null; }
}
function playbackSignInFailed(err) {
  stopPlaybackPoll();
  playbackBusy = false;
  acctError.playback = "Sign-in failed: " + (err || "the sign-in helper stopped early.");
  renderAccounts();
}
async function submitPlaybackPaste(pasted) {
  try {
    await invoke("playback_login_submit", { redirectUrl: pasted });
    stopPlaybackPoll();
    playbackBusy = false;
    acctError.playback = "";
    await refreshSetup();
  } catch (e) {
    acctError.playback = "Sign-in failed: " + String(e);
    renderAccounts();
  }
}
// Search sign-in: same shape. The loopback listener on
// 127.0.0.1:8973 catches the return; catalog_login_finish resolves
// when it lands.
async function startCatalogSignIn() {
  if (catalogBusy) return;
  catalogBusy = true;
  catalogUrl = null;
  acctError.search = "";
  acctFallbackOpen.search = false;
  catSettled = false;
  renderAccounts();
  try {
    const url = await invoke("catalog_login_begin");
    catalogUrl = url;
    try { await invoke("open_url", { url }); } catch (e) { /* the row offers Open again */ }
    const res = await invoke("catalog_login_finish");
    if (!catSettled) { catSettled = true; catalogSignInDone(res); }
  } catch (e) {
    if (!catSettled) {
      catSettled = true;
      catalogBusy = false;
      acctError.search = "Sign-in failed: " + String(e);
      renderAccounts();
    }
  }
}
async function catalogSignInDone(res) {
  catalogBusy = false;
  if (res && res.passed) {
    acctError.search = "";
  } else if (res && res.in_flight) {
    acctError.search = "Sign-in still in progress. Finish it in your browser.";
  } else {
    acctError.search = "Sign-in failed: " + ((res && res.reason) || "unknown error");
  }
  // Refresh either way: a token can land while the test fails, and
  // the row must match the backend, not the last paint.
  await refreshSetup();
}
async function submitCatalogPaste(pasted) {
  catSettled = false;
  try {
    const res = await invoke("catalog_login_submit", { pasted });
    if (!catSettled) { catSettled = true; catalogSignInDone(res); }
  } catch (e) {
    if (!catSettled) {
      catSettled = true;
      catalogBusy = false;
      acctError.search = "Sign-in failed: " + String(e);
      renderAccounts();
    }
  }
}

// ---------- track previews ----------
// A preview is a public 30 second sample, played NATIVELY by the
// backend (rodio). It used to play through a webview audio element;
// WebKitGTK's media pipeline froze the whole desktop twice, so the
// webview never touches preview audio now. It never goes through
// the listening engine, never touches the Spotify account, and
// never counts as a play. One at a time: starting a second stops
// the first, leaving Picks or flipping The Switch stops it too.
// Visible rows warm their clip into the backend disk cache
// (download only, no audio device), so a tap plays instantly.
const ICO_PLAY = '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M8 5.5v13l11-6.5z"/></svg>';
const ICO_PAUSE = '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="6.5" y="5" width="3.6" height="14" rx="1"/><rect x="13.9" y="5" width="3.6" height="14" rx="1"/></svg>';
const previewWarmed = {};
let previewEndTimer = null;
let previewStartedAt = 0;
let previewDurationMs = 30000;
function warmPreview(track, url) {
  if (!url || previewWarmed[track.id]) return;
  previewWarmed[track.id] = true;
  invoke("preview_warm", { trackId: track.id, url }).catch(() => {
    previewWarmed[track.id] = false;
  });
}
let previewCache = {};
const previewState = { id: null, status: "idle" };
window.__preview = previewState;

function normText(t) {
  return String(t || "").toLowerCase().replace(/[^a-z0-9 ]+/g, " ").replace(/\s+/g, " ").trim();
}
function firstArtistOf(track) {
  return String(track.subtitle || "").split(" - ")[0].split(",")[0].trim();
}
async function itunesPreview(track) {
  // Returns undefined when the lookup itself failed, so nothing is
  // cached and a later tap can try again; null when the lookup ran
  // fine and there is no preview to be had.
  const term = encodeURIComponent(track.name + " " + firstArtistOf(track));
  let res;
  try {
    res = await fetch("https://itunes.apple.com/search?term=" + term + "&media=music&entity=song&limit=8");
  } catch (e) { return undefined; }
  if (!res.ok) return undefined;
  const data = await res.json().catch(() => null);
  if (!data || !Array.isArray(data.results)) return undefined;
  const want = normText(track.name);
  const wantArtist = normText(firstArtistOf(track));
  const usable = data.results.filter((r) => r.previewUrl && normText(r.trackName) === want);
  const hit = usable.find((r) => !wantArtist
    || normText(r.artistName).includes(wantArtist)
    || wantArtist.includes(normText(r.artistName))) || usable[0] || null;
  return hit ? hit.previewUrl : null;
}
async function resolvePreview(track) {
  if (track.preview_url) return track.preview_url;
  if (Object.prototype.hasOwnProperty.call(previewCache, track.id)) return previewCache[track.id];
  const url = await itunesPreview(track);
  if (url !== undefined) {
    previewCache[track.id] = url;
    invoke("cache_preview", { trackId: track.id, url }).catch(() => {});
  }
  return url || null;
}
// The cover is the play button. A small glyph sits on the art of
// tracks that have a preview; long titles keep the full row width.
function coverHasPreview(it) {
  return it.kind === "track" && !!(it.preview_url || previewCache[it.id]);
}
function coverPreviewKnown(it) {
  return it.kind === "track"
    && (it.preview_url || Object.prototype.hasOwnProperty.call(previewCache, it.id));
}
function coverGlyphHTML(it) {
  if (it.kind !== "track") return "";
  const known = coverHasPreview(it);
  if (!known && previewCache[it.id] === null) return "";
  return `<span class="cover-glyph" data-cover-glyph${known ? "" : " hidden"}>${ICO_PLAY}</span>`;
}
function paintPreview() {
  document.querySelectorAll("[data-cover-preview]").forEach((cover) => {
    const active = previewState.id === cover.getAttribute("data-cover-preview") && previewState.status !== "idle";
    const playing = active && previewState.status === "playing";
    const glyph = cover.querySelector("[data-cover-glyph]");
    if (glyph) glyph.innerHTML = active ? ICO_PAUSE : ICO_PLAY;
    cover.classList.toggle("is-playing", playing);
    cover.classList.toggle("is-loading", active && previewState.status === "loading");
    cover.setAttribute("aria-label", active ? "Stop preview" : "Play preview");
    const row = cover.closest(".row");
    if (row) row.classList.toggle("playing", playing);
    const chip = cover.closest(".pick-row");
    if (chip) chip.classList.toggle("playing", playing);
  });
  paintPreviewProgress();
}
function paintPreviewProgress() {
  const bar = document.querySelector(".row.playing .art-prog i, .pick-row.playing .art-prog i");
  if (!bar || previewState.status !== "playing") return;
  const f = Math.min(1, (Date.now() - previewStartedAt) / previewDurationMs);
  bar.style.width = (f * 100).toFixed(1) + "%";
}
setInterval(() => { if (!document.hidden) paintPreviewProgress(); }, 250);
function stopPreview() {
  if (previewEndTimer) { clearTimeout(previewEndTimer); previewEndTimer = null; }
  const wasActive = previewState.status !== "idle";
  previewState.id = null;
  previewState.status = "idle";
  paintPreview();
  // Callers that start a new preview must await this: an unawaited
  // stop can land after the play command and kill it half a second in.
  return wasActive ? invoke("preview_stop").catch(() => {}) : Promise.resolve();
}
window.__previewStop = stopPreview;
async function togglePreview(track) {
  if (previewState.id === track.id && previewState.status !== "idle") { stopPreview(); return; }
  await stopPreview();
  previewState.id = track.id;
  const knownUrl = track.preview_url || previewCache[track.id];
  // The playing state lands on the click, not when audio starts.
  previewState.status = knownUrl ? "playing" : "loading";
  previewStartedAt = Date.now();
  paintPreview();
  const url = knownUrl || await resolvePreview(track);
  if (previewState.id !== track.id || previewState.status === "idle") return;
  if (!url) { stopPreview(); return; }
  try {
    const durationMs = await invoke("preview_play", { trackId: track.id, url });
    if (previewState.id !== track.id) return;
    previewDurationMs = durationMs || 30000;
    previewStartedAt = Date.now();
    previewState.status = "playing";
    previewEndTimer = setTimeout(() => {
      if (previewState.id === track.id) stopPreview();
    }, previewDurationMs + 250);
  } catch (e) {
    if (previewState.id === track.id) stopPreview();
    return;
  }
  paintPreview();
}
function armPreviews(container, items) {
  container.querySelectorAll("[data-cover-preview]").forEach((cover) => {
    const item = items.find((x) => x.kind === "track" && x.id === cover.getAttribute("data-cover-preview"));
    if (!item) return;
    cover.addEventListener("click", (e) => {
      // No preview anywhere: the cover is just part of the row, so
      // the click falls through and picks the track like the rest.
      if (previewCache[item.id] === null && !item.preview_url) return;
      e.stopPropagation();
      togglePreview(item);
    });
    cover.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") e.stopPropagation();
    });
  });
  items.filter((x) => x.kind === "track").forEach((item, idx) => {
    const known = item.preview_url || previewCache[item.id];
    if (known && idx < 8) warmPreview(item, known);
    if (coverPreviewKnown(item)) return;
    resolvePreview(item).then((url) => {
      if (url && idx < 8) warmPreview(item, url);
      container.querySelectorAll("[data-cover-preview]").forEach((cover) => {
        if (cover.getAttribute("data-cover-preview") !== item.id) return;
        const glyph = cover.querySelector("[data-cover-glyph]");
        if (glyph) glyph.hidden = !url;
        cover.classList.toggle("has-preview", !!url);
      });
    });
  });
  paintPreview();
}

// ---------- picks ----------
function pickKey(p) { return p.kind + ":" + p.id; }
const KIND_PLURAL = { artist: "artists", track: "tracks", album: "albums" };
const ICO_CHEV_U = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 14.5L12 8l6.5 6.5"/></svg>';
const ICO_CHEV_D = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 9.5L12 16l6.5-6.5"/></svg>';
const ICO_X = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>';
function renderPicks() {
  const counts = { artist: 0, track: 0, album: 0 };
  picks.forEach((p) => { counts[p.kind] = (counts[p.kind] || 0) + 1; });
  document.querySelectorAll("[data-ptab-n]").forEach((el) => {
    el.textContent = (counts[el.getAttribute("data-ptab-n")] || 0) + "/5";
  });
  const n = counts[activeKind] || 0;
  $("picks-title").textContent = "your top " + KIND_PLURAL[activeKind];
  $("picks-sub").textContent = n >= 5
    ? "five. solid taste."
    : n + " of 5 picked, order is weight";
  const pool = surprisePool();
  $("pick-surprise").classList.toggle("hidden", !(n < 5 && pool.length > 0));
  const list = picks.map((p, i) => ({ p, i })).filter(({ p }) => p.kind === activeKind);
  $("pick-chips").innerHTML = list.length === 0
    ? '<p class="pick-empty">No picks yet. Search below.</p>'
    : list.map(({ p, i }, rank) => `
    <div class="pick-row">
      <span class="pick-rank${rank === 0 ? " first" : ""}">${rank + 1}</span>
      ${p.kind === "track"
        ? `<button type="button" class="pick-cover${coverHasPreview(p) ? " has-preview" : ""}" data-cover-preview="${esc(p.id)}" aria-label="Play preview">${p.image_url ? `<img class="pick-art" data-art="${esc(p.image_url)}" src="assets/logo.svg" alt="">` : `<span class="pick-art pick-art-ph"><img src="assets/logo.svg" alt=""></span>`}${coverGlyphHTML(p)}</button>`
        : p.image_url ? `<img class="pick-art" data-art="${esc(p.image_url)}" src="assets/logo.svg" alt="">` : `<span class="pick-art pick-art-ph"><img src="assets/logo.svg" alt=""></span>`}
      <span class="pick-meta"><span class="pick-name">${esc(p.name)}</span>${p.subtitle ? `<span class="pick-sub">${esc(p.subtitle)}</span>` : ""}</span>
      <span class="pick-moves">
        <button data-chip-move="${i}:-1" aria-label="Move up"${rank === 0 ? " disabled" : ""}>${ICO_CHEV_U}</button>
        <button data-chip-move="${i}:1" aria-label="Move down"${rank === list.length - 1 ? " disabled" : ""}>${ICO_CHEV_D}</button>
      </span>
      <button class="pick-x" data-chip-remove="${i}" aria-label="Remove pick">${ICO_X}</button>
    </div>`).join("");
  hydrateArtwork($("pick-chips"));
  armPreviews($("pick-chips"), picks);
  $("pick-chips").querySelectorAll("[data-chip-remove]").forEach((b) =>
    b.addEventListener("click", async () => {
      const prev = picks.slice();
      picks.splice(Number(b.getAttribute("data-chip-remove")), 1);
      renderPicks();
      renderResultsRefresh();
      await savePicksOrRevert(prev);
    }));
  $("pick-chips").querySelectorAll("[data-chip-move]").forEach((b) =>
    b.addEventListener("click", async () => {
      const [idx, dir] = b.getAttribute("data-chip-move").split(":").map(Number);
      // Weight order lives inside each kind: swap with the nearest
      // pick of the same kind, never across kinds.
      let j = idx + dir;
      while (j >= 0 && j < picks.length && picks[j].kind !== picks[idx].kind) j += dir;
      if (j < 0 || j >= picks.length) return;
      const prev = picks.slice();
      [picks[idx], picks[j]] = [picks[j], picks[idx]];
      renderPicks();
      await savePicksOrRevert(prev);
    }));
}
// Surprise me fills the open slots of the active category from the
// user's own top lists (the Netflix escape hatch, research section 2).
function surprisePool() {
  if (!topCache || !topCache.available) return [];
  const src = activeKind === "artist" ? topCache.artists
    : activeKind === "track" ? topCache.tracks : [];
  const have = new Set(picks.map(pickKey));
  return (src || []).filter((it) => !have.has(it.kind + ":" + it.id));
}
$("pick-surprise").addEventListener("click", async () => {
  const prev = picks.slice();
  const have = new Set(picks.map(pickKey));
  let n = picks.filter((p) => p.kind === activeKind).length;
  for (const it of surprisePool()) {
    if (n >= 5) break;
    if (have.has(it.kind + ":" + it.id)) continue;
    have.add(it.kind + ":" + it.id);
    picks.push({ kind: it.kind, id: it.id, name: it.name, subtitle: it.subtitle, image_url: it.image_url, duration_ms: it.duration_ms, preview_url: it.preview_url || null, artist: it.artist || null });
    n += 1;
  }
  renderPicks();
  renderResultsRefresh();
  await savePicksOrRevert(prev);
});
function picksNote(text) {
  const n = $("picks-note");
  n.textContent = text;
  n.classList.remove("hidden");
}
function clearPicksNote() { $("picks-note").classList.add("hidden"); }
async function savePicksOrRevert(prev) {
  try {
    await invoke("save_picks", { picks });
    clearPicksNote();
    return true;
  } catch (e) {
    picks = prev;
    picksNote("Could not save your picks: " + String(e));
    renderPicks();
    renderResultsRefresh();
    return false;
  }
}
function renderResultsRefresh() {
  if (lastResultsDto) renderResults(lastResultsDto);
  renderTopStuff();
}
function resultRow(it, have) {
  const added = have.has(it.kind + ":" + it.id);
  const art = it.image_url
    ? `<img class="art" data-art="${esc(it.image_url)}" src="assets/logo.svg" alt="">`
    : `<span class="artph"><img src="assets/logo.svg" alt=""></span>`;
  const cover = it.kind === "track"
    ? `<button type="button" class="artwrap cover${coverHasPreview(it) ? " has-preview" : ""}" data-cover-preview="${esc(it.id)}" aria-label="Play preview">
        ${art}
        <span class="art-check">${ICO_CHECK}</span>
        <span class="art-eq" aria-hidden="true"><i></i><i></i><i></i></span>
        <span class="art-prog" aria-hidden="true"><i></i></span>
        ${coverGlyphHTML(it)}
      </button>`
    : `<span class="artwrap">${art}<span class="art-check">${ICO_CHECK}</span></span>`;
  return `
    <div class="row ${added ? "added" : ""}" data-add="${esc(it.kind)}:${esc(it.id)}" role="button" tabindex="0" aria-pressed="${added}">
      ${cover}
      <span class="meta"><span class="title">${esc(it.name)}</span><span class="artist">${esc(it.subtitle)}</span></span>
      <span class="row-add" aria-hidden="true">${added ? ICO_CHECK : ICO_PLUS}</span>
    </div>`;
}
function bindAdds(container, items, rerender) {
  container.querySelectorAll("[data-add]").forEach((b) => {
    const toggle = async () => {
      const [kind, id] = b.getAttribute("data-add").split(/:(.+)/).filter(Boolean);
      const item = items.find((x) => x.kind === kind && x.id === id);
      if (!item) return;
      const at = picks.findIndex((p) => p.kind === kind && p.id === id);
      const adding = at < 0;
      if (adding && picks.filter((p) => p.kind === kind).length >= 5) {
        picksNote("You already have 5 " + kind + "s. Remove one first.");
        return;
      }
      const prev = picks.slice();
      if (at >= 0) picks = picks.filter((p) => !(p.kind === kind && p.id === id));
      else picks.push({ kind: item.kind, id: item.id, name: item.name, subtitle: item.subtitle, image_url: item.image_url, duration_ms: item.duration_ms, preview_url: item.preview_url || null, artist: item.artist || null });
      renderResultsRefresh();
      renderPicks();
      const saved = await savePicksOrRevert(prev);
      if (!saved) return;
      if (adding) {
        const row = container.querySelector(`[data-add="${CSS.escape(kind)}:${CSS.escape(id)}"]`);
        if (row) {
          row.classList.add("just-added");
          row.addEventListener("animationend", () => row.classList.remove("just-added"), { once: true });
        }
      }
    };
    b.addEventListener("click", toggle);
    b.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") { e.preventDefault(); toggle(); }
    });
  });
}

let lastResultsDto = null;
function renderResults(dto) {
  lastResultsDto = dto;
  const locked = $("search-locked");
  if (dto.locked) {
    locked.textContent = dto.message || "Search is locked.";
    locked.classList.remove("hidden");
    $("search-results").innerHTML = "";
    return;
  }
  locked.classList.add("hidden");
  const have = new Set(picks.map(pickKey));
  $("search-results").innerHTML = dto.items.map((it) => resultRow(it, have)).join("");
  bindAdds($("search-results"), dto.items, () => renderResults(dto));
  hydrateArtwork($("search-results"));
  armPreviews($("search-results"), dto.items);
}

// ---------- your top stuff ----------
let topCache = null;
async function loadTopStuff() {
  try { topCache = await invoke("get_top_stuff"); }
  catch (e) { topCache = null; }
  renderTopStuff();
}
function renderTopStuff() {
  const wrap = $("top-stuff");
  if (!topCache || !topCache.available) { wrap.classList.add("hidden"); return; }
  wrap.classList.remove("hidden");
  const have = new Set(picks.map(pickKey));
  $("top-artists").innerHTML = topCache.artists.map((it) => resultRow(it, have)).join("");
  $("top-tracks").innerHTML = topCache.tracks.map((it) => resultRow(it, have)).join("");
  bindAdds($("top-artists"), topCache.artists, renderTopStuff);
  bindAdds($("top-tracks"), topCache.tracks, renderTopStuff);
  hydrateArtwork(wrap);
  armPreviews($("top-artists"), topCache.artists);
  armPreviews($("top-tracks"), topCache.tracks);
}
let searchTimer = null;
let searchSeq = 0;
$("search-input").addEventListener("input", (e) => {
  clearTimeout(searchTimer);
  const q = e.target.value;
  const my = ++searchSeq;
  searchTimer = setTimeout(async () => {
    if (!q.trim()) { $("search-results").innerHTML = ""; return; }
    try {
      const res = await invoke("search", { kind: activeKind, query: q });
      if (my !== searchSeq) return;
      renderResults(res);
    } catch (err) {
      if (my !== searchSeq) return;
      renderResults({ locked: true, message: String(err), items: [] });
    }
  }, 400);
});
document.querySelectorAll(".ptab").forEach((t) =>
  t.addEventListener("click", () => {
    document.querySelectorAll(".ptab").forEach((x) => x.classList.toggle("active", x === t));
    activeKind = t.dataset.kind;
    searchSeq += 1;
    $("search-input").placeholder = "Search " + KIND_PLURAL[activeKind];
    $("search-results").innerHTML = "";
    lastResultsDto = null;
    renderPicks();
    const q = $("search-input").value;
    if (q.trim()) $("search-input").dispatchEvent(new Event("input"));
  }));

// ---------- plan ----------
// One number, one slider, one progress line. The pace is a sentence,
// never a second input; everything else sits behind Details.
async function loadPlan() {
  const plan = await invoke("get_plan");
  if (plan.recommended_pace_total) goalTick = plan.recommended_pace_total;
  const tag = $("plan-tag");
  const statusWords = { feasible: "On pace", stretched: "Stretched", above_limit: "Above the limit" };
  tag.textContent = statusWords[plan.status] || plan.status.replace(/_/g, " ");
  tag.className = "plan-status" + (plan.status === "stretched" ? " stretched" : plan.status === "above_limit" ? " above" : "");
  $("plan-daily").textContent = fmt(plan.per_day ?? 0) + " min a day. " + plan.headline;
  const total = plan.logged + plan.remaining;
  $("plan-bar-fill").style.width = (total > 0 ? Math.min(100, (plan.logged / total) * 100) : 0) + "%";
  $("plan-progress-line").textContent = fmt(plan.logged) + " done. " + fmt(plan.remaining) + " to go.";
  $("plan-body").textContent = plan.body;
  $("plan-window").textContent = plan.opens_in_days > 0
    ? `Pacing to the ${plan.window_label} window. It opens in ${plan.opens_in_days} days; playing now still counts as listening.`
    : `Pacing to the ${plan.window_label} window.`;
  $("stat-days").textContent = fmt(plan.active_days);
  $("stat-max").textContent = fmt(plan.ceiling_total);
  $("target-input").value = plan.target;
  if (window.__goalSync) window.__goalSync();
}
async function applyTarget(v) {
  if (!Number.isFinite(v) || v < 0) return;
  try {
    await invoke("set_target", { targetMinutes: v });
  } catch (e) {
    // The goal did not save; put the stored goal back on screen
    // instead of leaving the unsaved number up.
    await loadPlan();
    return;
  }
  await loadPlan();
  const el = $("plan-daily");
  el.classList.remove("is-updated");
  void el.offsetWidth;
  el.classList.add("is-updated");
  el.addEventListener("animationend", () => el.classList.remove("is-updated"), { once: true });
}
$("plan-details-toggle").addEventListener("click", () => {
  const open = $("plan-details").classList.toggle("hidden") === false;
  $("plan-details-toggle").setAttribute("aria-expanded", String(open));
  $("plan-details-toggle").textContent = open ? "Hide details" : "Details";
});

// ---------- settings controls ----------
// Custom select: the app's own face for a one-of-N choice, so no
// native control leaks into either theme. Arrows move, Enter or
// Space opens and picks, Escape closes.
const MARKET_CODES = ["US", "GB", "CA", "AU", "NZ", "DE", "FR", "ES", "IT", "PT", "NL", "BE", "SE", "NO", "DK", "FI", "IE", "AT", "CH", "PL", "CZ", "SK", "HU", "GR", "TR", "IL", "EG", "SA", "AE", "QA", "KW", "IN", "PK", "BD", "JP", "KR", "TW", "HK", "SG", "MY", "ID", "TH", "VN", "PH", "BR", "MX", "AR", "CL", "CO", "PE", "ZA", "NG", "KE", "GH", "MA", "RU", "UA"];
const csels = {};
function makeCsel(id, options, value, onChange) {
  const root = $(id);
  root.innerHTML = "";
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "csel-btn";
  btn.setAttribute("aria-haspopup", "listbox");
  const label = document.createElement("span");
  label.className = "csel-label";
  const chev = document.createElement("span");
  chev.className = "csel-chev";
  chev.innerHTML = ICO_CHEV_D;
  btn.append(label, chev);
  const list = document.createElement("div");
  list.className = "csel-list hidden";
  list.setAttribute("role", "listbox");
  root.append(btn, list);
  const api = { value, options, _close: null,
    get() { return api.value; },
    set(v) { api.value = v; paint(); },
    setOptions(opts, v) { api.options = opts; if (v !== undefined) api.value = v; build(); paint(); },
  };
  function build() {
    list.innerHTML = "";
    api.options.forEach((opt) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "csel-opt";
      b.textContent = opt.label;
      b.setAttribute("role", "option");
      b.addEventListener("click", () => {
        api.set(opt.value);
        close();
        btn.focus();
        if (onChange) onChange(opt.value);
      });
      list.appendChild(b);
    });
  }
  function paint() {
    const cur = api.options.find((o) => o.value === api.value);
    label.textContent = cur ? cur.label : String(api.value);
    btn.setAttribute("aria-expanded", String(!list.classList.contains("hidden")));
    list.querySelectorAll(".csel-opt").forEach((el, i) => {
      const sel = !!(api.options[i] && api.options[i].value === api.value);
      el.classList.toggle("sel", sel);
      el.setAttribute("aria-selected", String(sel));
    });
  }
  function openList() {
    closeAllCsels(root);
    list.classList.remove("hidden");
    paint();
    const sel = list.querySelector(".csel-opt.sel") || list.querySelector(".csel-opt");
    if (sel) sel.focus();
  }
  function close() { list.classList.add("hidden"); paint(); }
  api._close = close;
  btn.addEventListener("click", () => {
    if (list.classList.contains("hidden")) openList(); else close();
  });
  btn.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ") { e.preventDefault(); openList(); }
    else if (e.key === "Escape") close();
  });
  list.addEventListener("keydown", (e) => {
    const opts = Array.from(list.querySelectorAll(".csel-opt"));
    const i = opts.indexOf(document.activeElement);
    if (e.key === "ArrowDown") { e.preventDefault(); (opts[i + 1] || opts[0]).focus(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); (opts[i - 1] || opts[opts.length - 1]).focus(); }
    else if (e.key === "Escape") { close(); btn.focus(); }
  });
  build();
  paint();
  csels[id] = api;
  return api;
}
function closeAllCsels(except) {
  Object.keys(csels).forEach((id) => {
    if ($(id) !== except && csels[id]._close) csels[id]._close();
  });
}
document.addEventListener("click", (e) => {
  if (!e.target.closest(".csel")) closeAllCsels(null);
});
window.__syncThemeCsel = (v) => { if (csels["set-theme"]) csels["set-theme"].set(v); };

// Quantity sliders: the value sits beside the slider, in the Plan
// family's type. A stored value above the slider range stays whole:
// the readout shows the real number and saving keeps it, instead of
// the slider quietly clamping it down.
function fmtHours(mins) {
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  if (!h) return m + " min";
  return m ? h + " hr " + m + " min" : h + " hr";
}
function hourLabel(h) {
  return (h % 12 || 12) + " " + (h < 12 ? "AM" : "PM");
}
function paintHoursSummary() {
  const el = $("set-hours-summary");
  if (!el || !csels["set-window-hour"] || !csels["set-window-minute"]) return;
  const h = Number(csels["set-window-hour"].get());
  el.textContent = hourLabel(h).replace(" ", ":" + csels["set-window-minute"].get() + " ")
    + " for " + fmtHours(qtyValue("set-window-minutes"));
}
function wireQty(id, unit) {
  const el = $(id);
  if (!el) return;
  const paint = () => {
    const val = $(id + "-val");
    if (val) val.textContent = id === "set-window-minutes"
      ? fmtHours(qtyValue(id)) : fmt(qtyValue(id)) + " " + unit;
    if (id === "set-window-minutes") paintHoursSummary();
  };
  el.addEventListener("input", () => { delete el.dataset.actual; paint(); });
  el._qtyPaint = paint;
}
function qtyValue(id) {
  const el = $(id);
  if (el.dataset.actual !== undefined) return Number(el.dataset.actual) || 0;
  return Number(el.value) || 0;
}
function setQty(id, v) {
  const el = $(id);
  if (!el) return;
  const min = Number(el.min), max = Number(el.max), step = Number(el.step) || 1;
  // A stored value the slider cannot represent (below min, above
  // max, off step, fractional) is kept whole in dataset.actual and
  // written back untouched; only a real drag replaces it. Loading
  // Settings must never rewrite a value by itself.
  const representable = v >= min && v <= max
    && Math.abs((v - min) / step - Math.round((v - min) / step)) < 1e-9;
  if (representable) { delete el.dataset.actual; el.value = v; }
  else { el.dataset.actual = String(v); el.value = Math.min(max, Math.max(min, v)); }
  if (el._qtyPaint) el._qtyPaint();
}
{ const units = { "set-window-minutes": "min", "set-volume": "%", "set-mix": "%", "set-jitter": "min", "set-afk": "sec", "set-already": "min" };
  Object.keys(units).forEach((id) => wireQty(id, units[id])); }

// ---------- settings ----------
async function loadSettings() {
  settingsCache = await invoke("get_settings");
  setup = await invoke("get_setup_status");
  const s = settingsCache;
  $("set-device").value = s.device_name;
  setQty("set-volume", s.volume_percent);
  $("set-client-id").value = s.client_id || "";
  const marketList = MARKET_CODES.slice();
  if (s.market && !marketList.includes(s.market)) marketList.unshift(s.market);
  const marketOptions = marketList.map((c) => ({ value: c, label: c }));
  if (csels["set-market"]) csels["set-market"].setOptions(marketOptions, s.market);
  else makeCsel("set-market", marketOptions, s.market, () => autosaveSettings());
  $("set-target").value = s.target_minutes;
  if (window.__goalSync) window.__goalSync();
  const parts = (s.window_start || "20:00").split(":");
  const pad2 = (n) => String(n).padStart(2, "0");
  const hourOpts = Array.from({ length: 24 }, (_, i) => ({ value: pad2(i), label: hourLabel(i) }));
  const minOpts = Array.from({ length: 60 }, (_, i) => ({ value: pad2(i), label: pad2(i) }));
  if (csels["set-window-hour"]) csels["set-window-hour"].set(parts[0] || "20");
  else makeCsel("set-window-hour", hourOpts, parts[0] || "20",
    () => { paintHoursSummary(); autosaveSettings(); });
  if (csels["set-window-minute"]) csels["set-window-minute"].set(parts[1] || "00");
  else makeCsel("set-window-minute", minOpts, parts[1] || "00",
    () => { paintHoursSummary(); autosaveSettings(); });
  setQty("set-window-minutes", s.window_minutes);
  paintHoursSummary();
  setQty("set-jitter", s.jitter_minutes);
  setQty("set-mix", s.library_mix_percent);
  setQty("set-afk", s.afk_delay_secs);
  const themeOpts = [{ value: "dark", label: "Dark" }, { value: "light", label: "Light" }];
  if (csels["set-theme"]) csels["set-theme"].set(s.theme);
  else makeCsel("set-theme", themeOpts, s.theme, (v) => {
    document.documentElement.setAttribute("data-theme", v);
    autosaveSettings();
  });
  setQty("set-already", s.already_listened_minutes);
  $("set-already-note").textContent = s.already_stale
    ? "Last window's typed figure no longer counts. Type this window's again."
    : "";
  const srcText = { import: " (mainly your import)", manual: " (mainly typed in by you)", app: " (played by this app)" }[s.logged_source] || "";
  $("set-logged").textContent = fmt(s.logged_minutes) + " min" + srcText;
  // The mode row follows the same fact as the sign-in rows below.
  $("set-playback-mode").textContent = !setup ? (s.client_id ? "Hybrid" : "Playback only")
    : setup.client_id === "present" ? "Hybrid"
    : setup.client_id === "malformed" ? "Client ID looks wrong"
    : "Playback only";
  // Sign out is only offered while there is something to sign out
  // of, and Connect only while there is something to connect.
  renderAccounts();
  $("theme-toggle").innerHTML = themeBtnHTML(s.theme);
  $("set-goal-value").textContent = fmt(s.target_minutes) + " min";
  $("import-status").textContent = s.import_minutes != null
    ? "Imported: " + fmt(s.import_minutes) + " min in this window" + (s.import_latest ? ", newest play " + s.import_latest : "") + "."
    : "";
}
// Settings autosave: every control writes through on change, the
// way a user expects. Sliders debounce and save on release, selects
// and toggles immediately, text on blur. A failed save reverts the
// controls to what is stored and says so; never silent.
let autosaveChain = Promise.resolve();
let autosaveTimer = null;
function collectSettingsDto() {
  return {
    theme: csels["set-theme"] ? csels["set-theme"].get() : settingsCache.theme,
    device_name: $("set-device").value.trim() || "Spotifylarped",
    volume_percent: qtyValue("set-volume"),
    window_start: (csels["set-window-hour"] ? csels["set-window-hour"].get() : "20")
      + ":" + (csels["set-window-minute"] ? csels["set-window-minute"].get() : "00"),
    window_minutes: qtyValue("set-window-minutes"),
    jitter_minutes: qtyValue("set-jitter"),
    library_mix_percent: qtyValue("set-mix"),
    afk_delay_secs: qtyValue("set-afk"),
    market: csels["set-market"] ? csels["set-market"].get() : settingsCache.market,
    client_id: settingsCache.client_id,
    target_minutes: Number($("set-target").value) || 0,
    already_listened_minutes: qtyValue("set-already"),
    already_stale: false,
    logged_minutes: settingsCache.logged_minutes,
    logged_source: settingsCache.logged_source,
    import_minutes: settingsCache.import_minutes,
    import_latest: settingsCache.import_latest,
  };
}
function autosaveSettings() {
  if (!settingsCache) return;
  const run = async () => {
    const st = $("settings-status");
    try {
      // Fields this screen does not own (the Plan target above all)
      // come from a fresh read, never the cache: a full-DTO save
      // from a stale snapshot would revert a Plan change.
      const fresh = await invoke("get_settings");
      const dto = collectSettingsDto();
      dto.target_minutes = fresh.target_minutes;
      dto.client_id = fresh.client_id;
      settingsCache = await invoke("save_settings", { dto });
      const cid = $("set-client-id").value.trim();
      if (cid !== (settingsCache.client_id || "")) {
        try {
          if (cid) {
            setup = await invoke("save_client_id", { clientId: cid });
            settingsCache.client_id = cid;
          } else {
            // The field was cleared on purpose: drop the saved ID
            // instead of silently keeping it.
            setup = await invoke("skip_client_id");
            settingsCache.client_id = null;
          }
          renderAccounts();
        } catch (e) {
          st.textContent = "Settings saved, but the client ID was not: " + String(e);
          st.className = "status-line bad";
          await loadSettings();
          st.textContent = "Settings saved, but the client ID was not: " + String(e);
          st.className = "status-line bad";
          return;
        }
      }
      document.documentElement.setAttribute("data-theme", settingsCache.theme);
      $("theme-toggle").innerHTML = themeBtnHTML(settingsCache.theme);
      if (window.__syncThemeCsel) window.__syncThemeCsel(settingsCache.theme);
      st.textContent = "Saved.";
      st.className = "status-line ok";
    } catch (e) {
      st.textContent = "Save failed: " + String(e) + " Put back what was stored.";
      st.className = "status-line bad";
      await loadSettings();
      st.textContent = "Save failed: " + String(e) + " Put back what was stored.";
      st.className = "status-line bad";
    }
  };
  autosaveChain = autosaveChain.then(run, run);
  return autosaveChain;
}
function autosaveSoon() {
  clearTimeout(autosaveTimer);
  autosaveTimer = setTimeout(autosaveSettings, 400);
}
["set-volume", "set-window-minutes", "set-jitter", "set-mix", "set-afk", "set-already"]
  .forEach((id) => {
    const el = $(id);
    if (!el) return;
    el.addEventListener("input", autosaveSoon);
    el.addEventListener("change", () => { clearTimeout(autosaveTimer); autosaveSettings(); });
  });
["set-device", "set-client-id"].forEach((id) => {
  const el = $(id);
  if (!el) return;
  el.addEventListener("change", autosaveSettings);
});
function reportConnect(res, st) {
  if (res.in_flight) {
    st.textContent = "Sign-in still in progress. Finish it in the browser, or use the sign-in fallback.";
    st.className = "status-line";
    return;
  }
  st.textContent = res.passed ? "Connected. Artist search works." : "Failed: " + (res.reason || "");
  st.className = "status-line " + (res.passed ? "ok" : "bad");
}
$("set-paste-submit").addEventListener("click", () => {
  const pasted = $("set-paste").value.trim();
  if (!pasted) {
    const st = $("settings-status");
    st.textContent = "Paste the full address from the browser tab first.";
    st.className = "status-line bad";
    return;
  }
  submitCatalogPaste(pasted);
});
$("shuffle-rhythm").addEventListener("click", async () => {
  const st = $("settings-status");
  try {
    await invoke("shuffle_rhythm");
    st.textContent = "New rhythm generated.";
    st.className = "status-line ok";
  } catch (e) {
    st.textContent = "Generating a new rhythm failed: " + String(e);
    st.className = "status-line bad";
  }
});
$("import-run").addEventListener("click", () => { $("import-files").click(); });
$("import-files").addEventListener("change", async () => {
  const st = $("import-status");
  const files = $("import-files").files;
  if (!files || files.length === 0) return;
  try {
    const contents = [];
    for (const f of files) contents.push(await f.text());
    const res = await invoke("import_spotify_data", { contents });
    st.textContent = "Imported: " + fmt(res.minutes) + " min in the " + res.window_year + " window, newest play " + res.latest + ".";
    loadSettings();
    loadPlan();
  } catch (e) {
    st.textContent = "Import failed: " + String(e);
  }
  $("import-files").value = "";
});
$("run-setup").addEventListener("click", showWizard);
$("set-goal-row").addEventListener("click", () => goToScreen("plan"));
$("adv-toggle").addEventListener("click", () => {
  const open = $("adv-fold").classList.toggle("hidden") === false;
  $("adv-toggle").setAttribute("aria-expanded", String(open));
  $("adv-toggle").classList.toggle("open", open);
});

// ---------- spotify larp ----------
const LARP_ARCHETYPES = {
  NightOwl: ["Night Owl", "Does most of their best listening between 2 AM and sunrise with the monitor off."],
  RepeaterComfortExploiter: ["Creature of Habit", "Found four songs in January and decided the year was basically done."],
  BackgroundLeanBack: ["Silent Partner", "Never skips, never complains, and never actually hears the track."],
  FocusedDailyRegular: ["Clockwork Sleeper", "Logs the same 90 minutes every night like clocking in for a shift."],
  ExplorerHunter: ["Sleepwalker", "Somehow discovers new tracks while horizontal in a dark room."],
  SpecialistExplorer: ["Deep-Cut Ghost", "Quietly racks up obscure B-sides while doing absolutely nothing."],
  OccasionalWeekend: ["Weekend Alibi", "Takes five nights off, then makes up the numbers by Sunday morning."],
};
const LARP_PALETTES = {
  void: { bg: "#111111", ink: "#F6F6F0", mut: "#8E8E8A", accent: "#1ED760", block: "#181818" },
  green: { bg: "#1ED760", ink: "#06130A", mut: "#0F3B1E", accent: "#000000", block: "#F6F6F0" },
  cream: { bg: "#F6F6F0", ink: "#111111", mut: "#5C5C58", accent: "#1ED760", block: "#FFFFFF" },
  indigo: { bg: "#25337A", ink: "#F6F6F0", mut: "#B8C0E8", accent: "#1ED760", block: "#192359" },
  amber: { bg: "#F5B749", ink: "#111111", mut: "#4A350C", accent: "#111111", block: "#F6F6F0" },
};
const MASK_PATH = "M -194 -8 C -192 -31, -158 -48, -96 -48 C -46 -48, -22 -33, 0 -33 C 22 -33, 46 -48, 96 -48 C 158 -48, 192 -31, 194 -8 C 196 15, 182 33, 154 40 C 114 50, 56 46, 24 22 C 13 14, 6 9, 0 9 C -6 9, -13 14, -24 22 C -56 46, -114 50, -154 40 C -182 33, -196 15, -194 -8 Z";
const SLIT_L = "M -126 -3 C -96 -14, -56 -13, -36 0 C -56 10, -96 10, -126 -3 Z";
const SLIT_R = "M 36 0 C 56 -13, 96 -14, 126 -3 C 96 10, 56 10, 36 0 Z";
const ARC_PATHS = [
  { d: "M -82 10 Q 0 -15 82 10", w: 25, dy: 56 },
  { d: "M -110 13 Q 0 -20 110 13", w: 29, dy: 4 },
  { d: "M -138 17 Q 0 -26 138 17", w: 33, dy: -52 },
];
const MASK_SVG = `<svg viewBox="-200 -60 400 120" aria-hidden="true"><path d="${MASK_PATH}" fill="#000000"/><g transform="translate(0, -3)"><path d="${SLIT_L}" fill="#1ED760"/><path d="${SLIT_R}" fill="#1ED760"/></g></svg>`;

function fmtPct(p) {
  return Number.isInteger(p) ? String(p) : p.toFixed(1);
}

// Draws the Black Masked logo with its center at (cx, cy), `size` px wide.
function drawLogo(ctx, cx, cy, size) {
  const k = size / 800;
  ctx.save();
  ctx.translate(cx - 400 * k, cy - 400 * k);
  ctx.scale(k, k);
  ctx.beginPath();
  ctx.arc(400, 400, 210, 0, Math.PI * 2);
  ctx.fillStyle = "#1ED760";
  ctx.fill();
  ctx.save();
  ctx.translate(400, 434);
  ctx.rotate((8 * Math.PI) / 180);
  ctx.strokeStyle = "#000000";
  ctx.lineCap = "round";
  for (const a of ARC_PATHS) {
    ctx.save();
    ctx.translate(0, a.dy);
    ctx.lineWidth = a.w;
    ctx.stroke(new Path2D(a.d));
    ctx.restore();
  }
  ctx.restore();
  ctx.save();
  ctx.translate(400, 294);
  ctx.fillStyle = "#000000";
  ctx.fill(new Path2D(MASK_PATH));
  ctx.translate(0, -3);
  ctx.fillStyle = "#1ED760";
  ctx.fill(new Path2D(SLIT_L));
  ctx.fill(new Path2D(SLIT_R));
  ctx.restore();
  ctx.restore();
}
// Draws just the bandit mask, centered at (cx, cy), `w` px wide.
function drawMask(ctx, cx, cy, w) {
  const k = w / 388;
  ctx.save();
  ctx.translate(cx, cy);
  ctx.scale(k, k);
  ctx.fillStyle = "#000000";
  ctx.fill(new Path2D(MASK_PATH));
  ctx.translate(0, -3);
  ctx.fillStyle = "#1ED760";
  ctx.fill(new Path2D(SLIT_L));
  ctx.fill(new Path2D(SLIT_R));
  ctx.restore();
}
function wrapText(ctx, text, maxWidth, maxLines) {
  const words = String(text).split(/\s+/);
  const lines = [];
  let line = "";
  for (const word of words) {
    const next = line ? line + " " + word : word;
    if (ctx.measureText(next).width > maxWidth && line) {
      lines.push(line);
      line = word;
    } else {
      line = next;
    }
  }
  if (line) lines.push(line);
  if (lines.length <= maxLines) return lines;
  const kept = lines.slice(0, maxLines);
  let last = kept[maxLines - 1];
  while (last.length > 1 && ctx.measureText(last + "...").width > maxWidth) last = last.slice(0, -1);
  kept[maxLines - 1] = last.replace(/[\s,]+$/, "") + "...";
  return kept;
}
function drawCardFrame(ctx, card, total) {
  const pal = LARP_PALETTES[card.palette];
  ctx.fillStyle = pal.bg;
  ctx.fillRect(0, 0, 1080, 1920);
  ctx.fillStyle = pal.mut;
  ctx.font = "700 34px 'Source Code Pro', monospace";
  ctx.textAlign = "left";
  ctx.textBaseline = "alphabetic";
  ctx.fillText("SPOTIFYLARP " + card.year, 96, 130);
  ctx.textAlign = "right";
  ctx.fillText(String(card.index).padStart(2, "0") + " / " + String(total).padStart(2, "0"), 984, 130);
  ctx.textAlign = "left";
  ctx.font = "700 34px 'Source Code Pro', monospace";
  ctx.fillText(card.kicker, 96, 226);
  drawLogo(ctx, 117, 1796, 42);
  ctx.fillStyle = pal.ink;
  ctx.font = "600 30px 'Source Code Pro', monospace";
  ctx.fillText("SPOTIFYLARPED", 152, 1807);
}
function drawHeadline(ctx, card, y, size) {
  const pal = LARP_PALETTES[card.palette];
  ctx.fillStyle = pal.ink;
  ctx.font = `800 ${size}px Montserrat, sans-serif`;
  const lines = wrapText(ctx, card.headline, 888, 3);
  lines.forEach((ln, i) => ctx.fillText(ln, 96, y + i * size * 1.22));
  ctx.fillStyle = pal.mut;
  ctx.font = "500 44px Montserrat, sans-serif";
  const subLines = wrapText(ctx, card.sub, 888, 3);
  const subY = y + lines.length * size * 1.22 + 78;
  subLines.forEach((ln, i) => ctx.fillText(ln, 96, subY + i * 56));
}

let larpData = null;
let larpDeck = [];
let larpIndex = 0;

function buildLarpDeck(d) {
  const year = d ? d.year : new Date().getFullYear();
  if (!d || !d.has_data) {
    return [{
      empty: true, palette: "void", year, index: 1,
      kicker: `SPOTIFYLARP ${year} // NO DATA`,
      anchorHTML: `<div style="text-align:center"><img class="larp-logo-empty" src="assets/logo.svg" alt=""><div class="larp-bignum is-muted" style="margin-top:26px">0</div></div>`,
      headline: "Nothing to report. Yet.",
      sub: "Flip the switch and go to bed.",
      draw(ctx) {
        drawCardFrame(ctx, this, 1);
        drawLogo(ctx, 540, 520, 280);
        ctx.fillStyle = "#8E8E8A";
        ctx.font = "700 196px 'Source Code Pro', monospace";
        ctx.textAlign = "center";
        ctx.fillText("0", 540, 925);
        ctx.textAlign = "left";
        drawHeadline(ctx, this, 1120, 74);
      },
    }];
  }
  const mins = fmt(d.total_minutes);
  const artist = d.top_artist_name || "Nobody yet";
  const trackName = d.top_track_name;
  const trackArtist = d.top_track_artist || artist;
  const pct = fmtPct(d.percent);
  const [archName, archDesc] = LARP_ARCHETYPES[d.archetype] || [d.archetype || "Unknown", "A rhythm of its own. Nobody has named it yet."];
  const cards = [
    {
      palette: "void", year, index: 1,
      kicker: `SPOTIFYLARP ${year} // 01`,
      anchorHTML: `<div class="larp-rules"><div class="larp-bignum">${mins}</div></div>`,
      headline: `${mins} minutes larped this window.`,
      sub: "Your speakers made noise for 0 of them.",
      draw(ctx) {
        drawCardFrame(ctx, this, 6);
        ctx.fillStyle = "#242424";
        ctx.fillRect(96, 520, 888, 4);
        ctx.fillRect(96, 800, 888, 4);
        ctx.fillStyle = "#1ED760";
        ctx.font = `700 ${mins.length > 7 ? 156 : 196}px 'Source Code Pro', monospace`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(mins, 540, 665);
        ctx.textBaseline = "alphabetic";
        ctx.textAlign = "left";
        drawHeadline(ctx, this, 1010, 74);
      },
    },
    {
      palette: "green", year, index: 2,
      kicker: "TOP LARPED ARTIST // 02",
      artistImage: d.top_artist_image,
      anchorHTML: d.top_artist_image
        ? `<img class="larp-portrait" data-art="${esc(d.top_artist_image)}" src="assets/logo.svg" alt="">`
        : `<span class="larp-portrait-ph"><img src="assets/logo.svg" alt=""></span>`,
      headline: `${artist}, played ${fmt(d.top_artist_plays)} times.`,
      sub: "You were asleep for almost all of them.",
      draw(ctx, imgs) {
        drawCardFrame(ctx, this, 6);
        ctx.beginPath();
        ctx.arc(552, 562, 210, 0, Math.PI * 2);
        ctx.fillStyle = "#000000";
        ctx.fill();
        ctx.save();
        ctx.beginPath();
        ctx.arc(540, 550, 210, 0, Math.PI * 2);
        ctx.clip();
        if (imgs.artistImg) {
          ctx.drawImage(imgs.artistImg, 330, 340, 420, 420);
        } else {
          ctx.fillStyle = "#181818";
          ctx.fillRect(330, 340, 420, 420);
          drawLogo(ctx, 540, 550, 231);
        }
        ctx.restore();
        ctx.beginPath();
        ctx.arc(540, 550, 210, 0, Math.PI * 2);
        ctx.lineWidth = 8;
        ctx.strokeStyle = "#000000";
        ctx.stroke();
        drawHeadline(ctx, this, 1010, 74);
      },
    },
    {
      palette: "cream", year, index: 3,
      kicker: "TOP LARPED TRACK // 03",
      trackImage: d.top_track_image,
      anchorHTML: `<span class="larp-cover-wrap">${d.top_track_image
        ? `<img class="larp-cover" data-art="${esc(d.top_track_image)}" src="assets/logo.svg" alt="">`
        : `<span class="larp-cover-ph"><img src="assets/logo.svg" alt=""></span>`}<span class="larp-badge">#1</span></span>`,
      headline: trackName
        ? `${trackName} by ${trackArtist}, played ${fmt(d.top_track_plays)} times.`
        : `${trackArtist}, played ${fmt(d.top_track_plays)} times.`,
      sub: "It carried your top five while you did nothing.",
      draw(ctx, imgs) {
        drawCardFrame(ctx, this, 6);
        ctx.fillStyle = "#000000";
        ctx.fillRect(324, 334, 460, 460);
        if (imgs.trackImg) {
          ctx.drawImage(imgs.trackImg, 310, 320, 460, 460);
        } else {
          ctx.fillStyle = "#181818";
          ctx.fillRect(310, 320, 460, 460);
          drawLogo(ctx, 540, 550, 253);
        }
        ctx.lineWidth = 8;
        ctx.strokeStyle = "#000000";
        ctx.strokeRect(310, 320, 460, 460);
        ctx.fillStyle = "#1ED760";
        ctx.fillRect(280, 296, 110, 64);
        ctx.lineWidth = 6;
        ctx.strokeRect(280, 296, 110, 64);
        ctx.fillStyle = "#06130A";
        ctx.font = "800 40px Montserrat, sans-serif";
        ctx.textAlign = "center";
        ctx.fillText("#1", 335, 343);
        ctx.textAlign = "left";
        drawHeadline(ctx, this, 1010, 74);
      },
    },
    {
      palette: "indigo", year, index: 4,
      kicker: "NIGHT SHIFT // 04",
      anchorHTML: `<div class="larp-stats">
        <div class="larp-stat"><div class="num is-accent">${fmt(d.sessions)}</div><div class="lab">NIGHTS ON THE CLOCK</div></div>
        <div class="larp-stat"><div class="num">${fmt(d.longest_session_minutes)} MIN</div><div class="lab">LONGEST SESSION</div></div>
      </div>`,
      headline: `${fmt(d.sessions)} nights of work, longest session ${fmt(d.longest_session_minutes)} minutes.`,
      sub: "Zero missed shifts. Barely conscious for any of them.",
      draw(ctx) {
        drawCardFrame(ctx, this, 6);
        const blocks = [
          { y: 360, num: fmt(d.sessions), col: "#1ED760", lab: "NIGHTS ON THE CLOCK" },
          { y: 660, num: fmt(d.longest_session_minutes) + " MIN", col: "#F6F6F0", lab: "LONGEST SESSION" },
        ];
        for (const b of blocks) {
          ctx.fillStyle = "#000000";
          ctx.fillRect(108, b.y + 12, 888, 260);
          ctx.fillStyle = "#192359";
          ctx.fillRect(96, b.y, 888, 260);
          ctx.lineWidth = 6;
          ctx.strokeStyle = "#000000";
          ctx.strokeRect(96, b.y, 888, 260);
          ctx.fillStyle = b.col;
          ctx.font = "700 120px 'Source Code Pro', monospace";
          ctx.fillText(b.num, 140, b.y + 128);
          ctx.fillStyle = "#B8C0E8";
          ctx.font = "700 32px Montserrat, sans-serif";
          ctx.fillText(b.lab, 140, b.y + 198);
        }
        drawHeadline(ctx, this, 1090, 74);
      },
    },
    {
      palette: "amber", year, index: 5,
      kicker: "YEARLY TARGET // 05",
      anchorHTML: `<div style="width:100%"><div class="larp-bignum is-ink" style="text-align:left">${pct}%</div><div class="larp-bar"><div class="larp-bar-fill" style="width:${Math.min(d.percent, 100)}%${d.percent > 0 ? ";border-right:6px solid #1ED760" : ""}"></div></div></div>`,
      headline: `${pct}% of the ${fmt(d.target_minutes)} minute goal, reached while asleep.`,
      sub: d.percent >= 100
        ? "Goal cleared. Time to actually sleep."
        : "Reached while asleep. All of it.",
      draw(ctx) {
        drawCardFrame(ctx, this, 6);
        ctx.fillStyle = "#111111";
        ctx.font = "700 220px 'Source Code Pro', monospace";
        ctx.textBaseline = "middle";
        ctx.fillText(pct + "%", 96, 450);
        ctx.textBaseline = "alphabetic";
        ctx.fillStyle = "#000000";
        ctx.fillRect(108, 632, 888, 64);
        ctx.fillStyle = "#F6F6F0";
        ctx.fillRect(96, 620, 888, 64);
        const fillW = (888 * Math.min(d.percent, 100)) / 100;
        if (fillW > 0) {
          ctx.fillStyle = "#111111";
          ctx.fillRect(96, 620, fillW, 64);
          ctx.fillStyle = "#1ED760";
          ctx.fillRect(96 + fillW - 12, 620, 12, 64);
        }
        ctx.lineWidth = 6;
        ctx.strokeStyle = "#000000";
        ctx.strokeRect(96, 620, 888, 64);
        drawHeadline(ctx, this, 900, 74);
      },
    },
    {
      palette: "indigo", year, index: 6,
      kicker: "LISTENER PERSONA // 06",
      anchorHTML: `<span class="larp-badge-circle">${MASK_SVG}</span>`,
      headline: `Your persona: ${archName}.`,
      sub: archDesc,
      draw(ctx) {
        drawCardFrame(ctx, this, 6);
        ctx.beginPath();
        ctx.arc(552, 672, 240, 0, Math.PI * 2);
        ctx.fillStyle = "#000000";
        ctx.fill();
        ctx.beginPath();
        ctx.arc(540, 660, 240, 0, Math.PI * 2);
        ctx.fillStyle = "#192359";
        ctx.fill();
        ctx.lineWidth = 6;
        ctx.strokeStyle = "#000000";
        ctx.stroke();
        drawMask(ctx, 540, 660, 500);
        drawHeadline(ctx, this, 1090, 74);
      },
    },
  ];
  return cards;
}

function renderLarpCard(dir) {
  const stage = $("larp-stage");
  const card = larpDeck[larpIndex];
  if (!card) return;
  stage.className = "pal-" + card.palette;
  stage.dataset.dir = dir || "next";
  $("larp-card").innerHTML = `
    <div class="larp-kicker">${esc(card.kicker)}</div>
    <div class="larp-anchor">${card.anchorHTML}</div>
    ${card.midHTML || ""}
    <div class="larp-headline">${esc(card.headline)}</div>
    <div class="larp-sub">${esc(card.sub)}</div>
    ${card.extraHTML || ""}
    <div class="larp-foot"><img src="assets/logo.svg" alt="">SPOTIFYLARPED</div>`;
  hydrateArtwork($("larp-card"));
  const prog = $("larp-progress");
  if (card.empty) {
    prog.innerHTML = "";
    $("larp-nav").classList.add("hidden");
    $("larp-go-switch").classList.remove("hidden");
    $("larp-save").classList.remove("primary");
  } else {
    $("larp-nav").classList.remove("hidden");
    $("larp-go-switch").classList.add("hidden");
    prog.innerHTML = larpDeck.map((c, i) =>
      `<span class="larp-seg ${i < larpIndex ? "done" : i === larpIndex ? "active" : ""}" data-seg="${i}"><span class="seg-fill"></span></span>`).join("");
    prog.querySelectorAll(".larp-seg").forEach((seg) =>
      seg.addEventListener("click", (e) => {
        e.stopPropagation();
        const to = Number(seg.getAttribute("data-seg"));
        if (to !== larpIndex) {
          const dir = to > larpIndex ? "next" : "prev";
          larpIndex = to;
          renderLarpCard(dir);
        }
      }));
    $("larp-counter").textContent =
      String(larpIndex + 1).padStart(2, "0") + " / " + String(larpDeck.length).padStart(2, "0");
    $("larp-next").innerHTML = "<span>" + (larpIndex === larpDeck.length - 1 ? "Start over" : "Next") + "</span>" + ICO_CHEV_R;
    // Save is the primary action only on the verdict card (the last
    // one); on every other card it sits quiet (research section 6).
    $("larp-save").classList.toggle("primary", larpIndex === larpDeck.length - 1);
  }
  stage.classList.remove("is-entering");
  void stage.offsetWidth;
  stage.classList.add("is-entering");
}
function larpGo(delta) {
  if (larpDeck.length < 2) return;
  larpIndex = (larpIndex + delta + larpDeck.length) % larpDeck.length;
  renderLarpCard(delta >= 0 ? "next" : "prev");
}
async function loadLarp() {
  try { larpData = await invoke("get_larp"); }
  catch (e) { larpData = null; }
  larpDeck = buildLarpDeck(larpData);
  larpIndex = 0;
  $("larp-saved").textContent = "";
  renderLarpCard("next");
}
$("larp-close").addEventListener("click", (e) => {
  e.stopPropagation();
  goToScreen("switch");
});
$("larp-next").addEventListener("click", () => larpGo(1));
$("larp-prev").addEventListener("click", () => larpGo(-1));
$("larp-go-switch").addEventListener("click", () => goToScreen("switch"));
$("larp-stage").addEventListener("click", (e) => {
  if (e.target.closest(".larp-seg")) return;
  if (larpDeck.length < 2) return;
  const rect = $("larp-stage").getBoundingClientRect();
  const frac = (e.clientX - rect.left) / rect.width;
  larpGo(frac < 0.3 ? -1 : 1);
});
document.addEventListener("keydown", (e) => {
  if ($("screen-larp").classList.contains("hidden")) return;
  const tag = (document.activeElement && document.activeElement.tagName) || "";
  if (["INPUT", "TEXTAREA", "SELECT"].includes(tag)) return;
  if (e.code === "ArrowRight") { e.preventDefault(); larpGo(1); }
  else if (e.code === "ArrowLeft") { e.preventDefault(); larpGo(-1); }
  else if (e.code === "Space" && tag !== "BUTTON") { e.preventDefault(); larpGo(1); }
  else if (e.code === "KeyS") { $("larp-save").click(); }
});

async function loadArtImage(url) {
  try {
    const uri = await invoke("artwork", { url });
    const img = new Image();
    await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = uri; });
    return img;
  } catch (e) { return null; }
}
function bufToB64(buf) {
  const bytes = new Uint8Array(buf);
  let bin = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
  }
  return btoa(bin);
}
$("larp-save").addEventListener("click", async () => {
  const card = larpDeck[larpIndex];
  if (!card) return;
  const btn = $("larp-save");
  btn.disabled = true;
  const saveLabel = btn.querySelector("span");
  if (saveLabel) saveLabel.textContent = "Saving...";
  $("larp-saved").textContent = "";
  try {
    await document.fonts.ready;
    const [artistImg, trackImg] = await Promise.all([
      card.artistImage ? loadArtImage(card.artistImage) : null,
      card.trackImage ? loadArtImage(card.trackImage) : null,
    ]);
    const canvas = document.createElement("canvas");
    canvas.width = 1080;
    canvas.height = 1920;
    const ctx = canvas.getContext("2d");
    card.draw(ctx, { artistImg, trackImg });
    const blob = await new Promise((res) => canvas.toBlob(res, "image/png"));
    if (!blob) throw new Error("could not render the card");
    const name = card.empty
      ? `spotifylarped-${card.year}-empty.png`
      : `spotifylarped-${card.year}-card-${String(card.index).padStart(2, "0")}.png`;
    const path = await invoke("save_larp_card", {
      filename: name,
      data: bufToB64(await blob.arrayBuffer()),
    });
    $("larp-saved").textContent = "Saved to " + path;
    if (saveLabel) saveLabel.textContent = "Saved";
  } catch (e) {
    $("larp-saved").textContent = "Save failed: " + String(e);
    if (saveLabel) saveLabel.textContent = "Save image";
  }
  btn.disabled = false;
  setTimeout(() => { if (saveLabel) saveLabel.textContent = "Save image"; }, 1600);
});

// ---------- init ----------
(async function init() {
  try {
    settingsCache = await invoke("get_settings");
    document.documentElement.setAttribute("data-theme", settingsCache.theme);
    $("theme-toggle").innerHTML = themeBtnHTML(settingsCache.theme);
    setup = await invoke("get_setup_status");
    previewCache = (await invoke("get_preview_cache").catch(() => null)) || {};
    picks = await invoke("get_picks");
    renderPicks();
    renderAccounts();
    loadTopStuff();
    // setup_complete alone is not a state: signed out of both
    // accounts means the wizard is the honest first screen again.
    const anySignedIn = setup.playback === "signed_in" || setup.catalog === "ready";
    if (setup.setup_complete && anySignedIn) showShell();
    else showWizard();
  } catch (e) {
    document.body.insertAdjacentHTML("beforeend", "<p style='padding:24px'>Startup failed: " + esc(String(e)) + "</p>");
  }
})();

// ---------- goal slider (portrait design pass) ----------
// The number input stays the source of truth; the slider and the big
// readout mirror it. Typing an exact value can pass the slider max,
// the slider just pins at the end. Nothing here clamps the goal.
const GOAL_MAX = 200000;
let goalTick = 76500; // fallback until the first plan loads: 240 min a day over the 319 day window
function goalPos(v) {
  const f = Math.max(0, Math.min(1, v / GOAL_MAX));
  return `calc(14px + (100% - 28px) * ${f})`;
}
function wireGoal(ctl) {
  const input = document.getElementById(ctl.dataset.input);
  const slider = ctl.querySelector("[data-goal-slider]");
  const readout = ctl.querySelector("[data-goal-readout]");
  const valueEl = ctl.querySelector("[data-goal-value]");
  const note = ctl.querySelector("[data-goal-note]");
  const tick = ctl.querySelector("[data-goal-tick]");
  const cap = ctl.querySelector("[data-goal-tickcap]");
  if (!input || !slider || !readout) return;
  tick.style.left = goalPos(goalTick);
  cap.style.left = goalPos(goalTick);
  const render = (v) => {
    valueEl.textContent = fmt(v);
    note.classList.toggle("hidden", !(v > goalTick));
    tick.style.left = goalPos(goalTick);
    cap.style.left = goalPos(goalTick);
    slider.value = Math.min(v, GOAL_MAX);
    ctl.querySelectorAll("[data-goal-chip]").forEach((chip) =>
      chip.classList.toggle("active", Number(chip.getAttribute("data-goal-chip")) === v));
  };
  const isPlan = input.id === "target-input";
  slider.addEventListener("input", () => {
    input.value = slider.value;
    render(Number(slider.value) || 0);
  });
  if (isPlan) {
    slider.addEventListener("change", () => applyTarget(Number(input.value) || 0));
  }
  ctl.querySelectorAll("[data-goal-chip]").forEach((chip) =>
    chip.addEventListener("click", () => {
      const v = Number(chip.getAttribute("data-goal-chip")) || 0;
      input.value = v;
      render(v);
      if (isPlan) applyTarget(v);
    }));
  ctl.querySelectorAll("[data-goal-step]").forEach((stepBtn) =>
    stepBtn.addEventListener("click", () => {
      const v = Math.max(0, (Number(input.value) || 0) + (Number(stepBtn.getAttribute("data-goal-step")) || 0));
      input.value = v;
      render(v);
      if (isPlan) applyTarget(v);
    }));
  readout.addEventListener("click", () => {
    readout.classList.add("hidden");
    input.classList.remove("hidden");
    input.focus();
    input.select();
  });
  const commit = () => {
    const v = Math.round(Number(input.value));
    if (Number.isFinite(v) && v >= 0) {
      render(v);
      if (isPlan) applyTarget(v);
    }
    input.classList.add("hidden");
    readout.classList.remove("hidden");
  };
  input.addEventListener("change", commit);
  input.addEventListener("blur", commit);
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") input.blur(); });
  ctl.__goalRender = render;
}
document.querySelectorAll("[data-goalctl]").forEach(wireGoal);
window.__goalSync = () => {
  document.querySelectorAll("[data-goalctl]").forEach((ctl) => {
    const input = document.getElementById(ctl.dataset.input);
    if (input && ctl.__goalRender) ctl.__goalRender(Number(input.value) || 0);
  });
};
