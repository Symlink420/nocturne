// Hands your YouTube cookies to nocturne.exe through the browser's native messaging:
// a direct pipe to that one program on this PC.

// Visiting YouTube Music renews an ageing session, without needing an open tab.
const refresh = () => fetch("https://music.youtube.com/", { credentials: "include" }).catch(() => {});

function toApp(message) {
  return new Promise((resolve) => {
    chrome.runtime.sendNativeMessage("com.nocturne.cookies", message, (reply) => {
      const error = chrome.runtime.lastError;
      resolve(error ? { error: error.message } : reply);
    });
  });
}

// A mark on the icon: a tick when nocturne has your session, "!" when it does not.
function badge(good, title) {
  chrome.action.setBadgeText({ text: good ? "✓" : "!" });
  chrome.action.setBadgeBackgroundColor({ color: good ? "#2e9e5b" : "#c2410c" });
  chrome.action.setTitle({ title: "nocturne: " + title });
}

async function send(verify = false) {
  const all = await chrome.cookies.getAll({ domain: "youtube.com" });
  const mine = all.filter((c) => c.domain === ".youtube.com" || c.domain === "music.youtube.com");
  let state = "signed-out";
  if (mine.some((c) => c.name === "LOGIN_INFO")) {
    const cookie = mine.map((c) => `${c.name}=${c.value}`).join("; ");
    const reply = await toApp({ cookie, verify });
    if (reply.error) state = "no-app";
    else if (!reply.ok || reply.signedIn === false) state = "signed-out";
    else state = "ok";
  }
  badge(state === "ok", { ok: "connected", "signed-out": "sign in to YouTube Music", "no-app": "run nocturne first" }[state]);
  return state;
}

// Cookies change in bursts: wait for them to settle (the alarm survives worker sleep).
const soon = () => chrome.alarms.create("soon", { delayInMinutes: 0.5 });

async function renewAndSend(verify) {
  await refresh();
  return send(verify);
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.alarms.create("regular", { periodInMinutes: 5 });
  renewAndSend();
});
chrome.runtime.onStartup.addListener(() => renewAndSend());
chrome.alarms.onAlarm.addListener(() => send());
chrome.cookies.onChanged.addListener(({ cookie }) => {
  if (cookie.domain.endsWith("youtube.com") && cookie.name.includes("PSID")) soon();
});
// The popup asks for a checked send, so what it shows is true.
chrome.runtime.onMessage.addListener((_message, _sender, reply) => {
  renewAndSend(true).then(reply);
  return true;
});
