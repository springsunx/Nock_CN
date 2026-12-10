const HOST = "com.nock.chrome_volume";
const SCRIPT = "nock-volume";
let native;
let selected;
let nativeError = "";
let scheduled;
let polling = false;
let retryAt = 0;
let pending;
let lastReport;

function originOf(url) {
  try {
    return new URL(url).origin;
  } catch {
    return "";
  }
}

function patternFor(origin) {
  const url = new URL(origin);
  return url.protocol + "//" + url.hostname + "/*";
}

async function origins() {
  return (await chrome.storage.local.get("origins")).origins ?? [];
}

async function selectPlayer(allowed) {
  const [tabs, audible] = await Promise.all([
    chrome.tabs.query({url: [...new Set(allowed.map(patternFor))]}),
    chrome.tabs.query({audible: true}),
  ]);
  const candidates = (await Promise.all(tabs.map(async tab => {
    const origin = originOf(tab.url);
    if (!allowed.includes(origin)) return null;
    const state = await chrome.tabs.sendMessage(tab.id, {op: "read", origin}, {frameId: 0})
      .catch(() => null);
    return state && {id: tab.id, origin, ...state};
  }))).filter(Boolean);
  if (candidates.some(candidate => candidate.ambiguous)) return null;
  const playing = candidates.filter(candidate => candidate.playing);
  const target = playing.length === 1 ? playing[0] : playing.length ? null
    : candidates.find(candidate => candidate.id === selected?.id && candidate.token === selected?.token);
  return target && !audible.some(tab => tab.id !== target.id) ? target : null;
}

function connect() {
  if (native || Date.now() < retryAt) return;
  const port = chrome.runtime.connectNative(HOST);
  native = port;
  lastReport = undefined;
  port.onMessage.addListener(message => {
    if (!Array.isArray(message) || message.length !== 3) return;
    const [token, level, mute] = message;
    if (token !== selected?.token || !Number.isInteger(level) || level < -1 || level > 1000
        || ![-1, 0, 1].includes(mute)) return;
    pending = {
      token,
      level: level < 0 && pending?.token === token ? pending.level : level,
      mute: mute < 0 && pending?.token === token ? pending.mute : mute,
    };
    schedule(0);
  });
  port.onDisconnect.addListener(() => {
    if (native !== port) return;
    nativeError = chrome.runtime.lastError?.message ?? "";
    native = undefined;
    retryAt = Date.now() + 3000;
  });
}

function schedule(delay = 300) {
  clearTimeout(scheduled);
  scheduled = setTimeout(() => void poll(), delay);
}

async function poll() {
  if (polling) return;
  polling = true;
  let keepPolling = true;
  try {
    const allowed = await origins();
    if (!allowed.length) {
      keepPolling = false;
      const port = native;
      native = selected = pending = undefined;
      port?.disconnect();
      return;
    }
    selected = await selectPlayer(allowed);
    connect();
    const change = pending;
    pending = undefined;
    if (change && selected && change.token === selected.token) {
      const state = await chrome.tabs.sendMessage(selected.id,
        {op: "set", origin: selected.origin, ...change}, {frameId: 0}).catch(() => null);
      if (state?.token === selected.token) {
        selected = {...selected, ...state};
      } else {
        selected = null;
      }
    }
    const report = selected ? [selected.token, selected.level, selected.muted] : [0, 0, false];
    // The native host expires readings if the browser stops responding.
    if (native) {
      native.postMessage(report);
      if (lastReport !== undefined) nativeError = "";
      lastReport = report;
    }
  } finally {
    polling = false;
    if (keepPolling) schedule(pending ? 0 : 300);
  }
}

async function setSite(origin, enabled) {
  const allowed = new Set(await origins());
  if (enabled) allowed.add(origin);
  else allowed.delete(origin);
  const all = [...allowed];
  const matches = [...new Set(all.map(patternFor))];
  const known = (await chrome.scripting.getRegisteredContentScripts({ids: [SCRIPT]})).length > 0;
  if (matches.length && known) {
    await chrome.scripting.updateContentScripts([{id: SCRIPT, matches}]);
  } else if (matches.length) {
    await chrome.scripting.registerContentScripts([{
      id: SCRIPT, matches, js: ["content.js"], runAt: "document_idle",
    }]);
  } else if (known) {
    await chrome.scripting.unregisterContentScripts({ids: [SCRIPT]});
  }
  await chrome.storage.local.set({origins: all});
  if (enabled) {
    const tabs = await chrome.tabs.query({url: [patternFor(origin)]});
    await Promise.all(tabs.filter(tab => originOf(tab.url) === origin).map(tab =>
      chrome.scripting.executeScript({target: {tabId: tab.id}, files: ["content.js"]}).catch(() => {})
    ));
  } else if (!matches.includes(patternFor(origin))) {
    await chrome.permissions.remove({origins: [patternFor(origin)]});
  }
  retryAt = 0;
  schedule(0);
}

chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (sender.url !== chrome.runtime.getURL("popup.html")) return;
  if (message.op === "status") {
    retryAt = 0;
    schedule(0);
    reply({nativeError});
  } else if (message.op === "site") {
    setSite(message.origin, message.enabled).then(() => reply({}), error => reply({error: error.message}));
    return true;
  }
});
chrome.runtime.onStartup.addListener(() => schedule(0));
chrome.tabs.onUpdated.addListener((_, change) => {
  if (change.status === "complete" || "audible" in change) schedule(0);
});
schedule(0);
