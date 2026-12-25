const text = {
  ok: "✓ Connected. nocturne has your YouTube Music session.",
  "signed-out": "YouTube says you are signed out. Open YouTube Music, sign in, then click this icon again.",
  "no-app": "nocturne is not set up. Run “nocturne.exe login” in a terminal, then click this icon again.",
};
const open = document.getElementById("open");
open.onclick = () => chrome.tabs.create({ url: "https://music.youtube.com/" });

chrome.runtime.sendMessage("send", (state) => {
  document.getElementById("text").textContent = text[state] ?? "Something went wrong. Reload the extension and retry.";
  open.hidden = state !== "signed-out";
});
