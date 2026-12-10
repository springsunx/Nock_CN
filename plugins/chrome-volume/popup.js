const site = document.getElementById("site");
const toggle = document.getElementById("toggle");
const status = document.getElementById("status");

async function init() {
  const [tab] = await chrome.tabs.query({active: true, currentWindow: true});
  if (!/^https?:\/\//.test(tab?.url ?? "")) {
    site.textContent = "请打开要同步的播放器网页。";
    return;
  }
  const url = new URL(tab.url);
  const pattern = url.protocol + "//" + url.hostname + "/*";
  const {origins = []} = await chrome.storage.local.get("origins");
  let enabled = origins.includes(url.origin) && await chrome.permissions.contains({origins: [pattern]});
  site.textContent = url.origin;

  function render() {
    toggle.textContent = enabled ? "停用此网站" : "启用此网站";
    status.textContent = enabled ? "播放音频或视频后，Nock 会显示播放器音量。" : "";
    toggle.disabled = false;
  }

  toggle.onclick = async () => {
    toggle.disabled = true;
    try {
      if (!enabled && !await chrome.permissions.request({origins: [pattern]})) {
        render();
        return;
      }
      const result = await chrome.runtime.sendMessage({op: "site", origin: url.origin, enabled: !enabled});
      if (result.error) throw new Error(result.error);
      enabled = !enabled;
      render();
    } catch (error) {
      render();
      status.textContent = error.message;
    }
  };
  render();
  const result = await chrome.runtime.sendMessage({op: "status"});
  if (enabled && result.nativeError) {
    status.textContent = "本机连接失败。请运行压缩包里的 Install-Chrome-Volume.cmd，然后重新打开扩展。";
  }
}

init().catch(error => { status.textContent = error.message; });
