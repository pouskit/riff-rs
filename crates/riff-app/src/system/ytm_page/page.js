// Runs in music.youtube.com before its own scripts. Requests go through the page's own network manager, only on the
// paths below, only when Riff asks. Raw answers go back to Riff, which reads them.
(() => {
  const bridge = window.chrome?.webview;
  if (location.origin !== "https://music.youtube.com" || window.top !== window || !bridge) return;
  const PATHS = ["/browse", "/like/like", "/like/dislike", "/like/removelike"];
  const stringify = JSON.stringify;
  const send = bridge.postMessage.bind(bridge);
  const post = (message) => send(stringify(message));
  const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
  const manager = () => document.querySelector("ytmusic-app")?.networkManager;
  bridge.addEventListener("message", async ({ data }) => {
    const { n, path, body } = data ?? {};
    if (!PATHS.includes(path)) return;
    try {
      const network = manager();
      if (!network?.fetch) return post({ n, error: "changed" });
      network.clearCache?.(); // Answers are cached: an old state would come back.
      post({ n, data: (await network.fetch(path, body)) ?? null });
    } catch (e) {
      post({ n, error: "failed", code: Number(e?.error?.code ?? e?.status) || 0 });
    }
  });
  (async () => {
    for (let tries = 0; tries < 250; tries++) {
      if (window.ytcfg?.get && manager()?.fetch) {
        const signed = window.ytcfg.get("LOGGED_IN") === true;
        return post({ ready: true, signed, account: signed ? String(window.ytcfg.get("DATASYNC_ID") ?? "") : "" });
      }
      await sleep(100);
    }
    post({ ready: false });
  })();
})();
