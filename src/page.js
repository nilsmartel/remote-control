(() => {
  const token = location.hash.slice(1);
  const button = document.getElementById("join");
  let ws = null;
  let ready = false;     // welcome received on the current socket
  let applied = false;   // user's html, css and js inserted
  let stopped = false;
  let lastSeen = 0;
  let session = null;
  try { session = localStorage.getItem("remote-control-session"); } catch {}

  window.RemoteControl = Object.freeze({
    sendData(data) {
      if (!ready || ws.readyState !== WebSocket.OPEN) return false;
      ws.send(typeof data === "string" ? data : JSON.stringify(data));
      return true;
    },
  });

  function apply({ html, css, js }) {
    if (applied) return;
    applied = true;
    const style = document.createElement("style");
    style.textContent = css;
    document.head.append(style);
    document.body.innerHTML = html;
    const script = document.createElement("script");
    script.textContent = js;
    document.body.append(script);
  }

  function stop(message) {
    stopped = true;
    document.body.textContent = message;
  }

  function connect() {
    if (stopped) return;
    const socket = new WebSocket(`wss://${location.host}/ws`);
    ws = socket;
    ready = false;
    lastSeen = Date.now();
    socket.onopen = () => socket.send(JSON.stringify({ token, session }));
    socket.onmessage = ({ data }) => {
      if (ws !== socket) return;
      lastSeen = Date.now();
      let message;
      try { message = JSON.parse(data); } catch { return; }
      if (message.type !== "welcome") return;
      session = message.session;
      try { localStorage.setItem("remote-control-session", session); } catch {}
      ready = true;
      apply(message);
    };
    socket.onclose = ({ code }) => {
      if (ws !== socket) return;
      ready = false;
      if (code === 4001) return stop("Opened in another tab.");
      if (code === 4003) return stop("Please scan the QR code again.");
      setTimeout(() => { if (ws === socket) connect(); }, 500);
    };
  }

  // Replace the socket without waiting for a slow close.
  function checkAlive() {
    if (!stopped && Date.now() - lastSeen > 3000) {
      const old = ws;
      connect();
      old.close();
    }
  }

  async function keepAwake() {
    try { await navigator.wakeLock.request("screen"); } catch {}
  }

  if (!token) return stop("Please scan the QR code again.");

  button.onclick = async () => {
    button.disabled = true;
    button.textContent = "Connecting…";
    // Must be called before the first await, or iOS rejects it.
    const requests = [window.DeviceOrientationEvent, window.DeviceMotionEvent]
      .filter((type) => typeof type?.requestPermission === "function")
      .map((type) => type.requestPermission());
    await Promise.allSettled(requests);
    keepAwake();
    connect();
    setInterval(checkAlive, 1000);
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState !== "visible") return;
      keepAwake();        // released whenever the page is hidden
      checkAlive();
    });
  };
})();
