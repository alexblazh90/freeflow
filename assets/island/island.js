// FreeFlow island renderer (overlay ported from Handy, MIT). Rust pushes state
// via ExecuteScript calling ff.set(state, level) ~22x/sec. Drag is reported back
// to Rust over the WebView2 message channel.

const READY = 0, HOLD = 1, TOGGLE = 2, PROCESSING = 3, ERROR = 4, PAUSED = 5;
const CLASS = { [READY]: 'idle', [HOLD]: 'recording', [TOGGLE]: 'recording',
                [PROCESSING]: 'working', [ERROR]: 'error', [PAUSED]: 'paused' };

const pill = document.getElementById('pill');
const bars = Array.from(document.querySelectorAll('#wave i'));

// Bell-shaped envelope so the centre bars reach higher than the edges — the
// classic Handy/Wispr waveform silhouette.
const N = bars.length;
const ENV = bars.map((_, i) => {
  const t = (i - (N - 1) / 2) / ((N - 1) / 2); // -1..1
  return 0.35 + 0.65 * Math.cos(t * 1.35);      // ~0.35 edges → 1.0 centre
});
const smooth = new Array(N).fill(0);

let state = READY;
let level = 0;
let frame = 0;

window.ff = {
  set(s, lvl) {
    level = lvl || 0;
    if (s !== state) { state = s; pill.className = 'scard ' + (CLASS[s] || 'idle'); }
  },
};

function tick() {
  if (state === HOLD || state === TOGGLE) {
    frame++;
    const amp = Math.min(1, level * 3.0);
    for (let i = 0; i < N; i++) {
      // per-bar wobble keeps the wave alive even in near-silence
      const wob = 0.6 + 0.4 * Math.sin(frame * 0.22 + i * 0.7);
      const target = Math.max(0.05, amp * ENV[i] * wob);
      smooth[i] += (target - smooth[i]) * 0.4;           // exponential smoothing
      bars[i].style.height = (3 + smooth[i] * 16).toFixed(1) + 'px';
    }
  }
  requestAnimationFrame(tick);
}
requestAnimationFrame(tick);

// --- drag: forward pointer gestures to Rust ---
function post(msg) {
  if (window.chrome && window.chrome.webview) {
    window.chrome.webview.postMessage(JSON.stringify(msg));
  }
}
let dragging = false;
pill.addEventListener('pointerdown', (e) => {
  dragging = true;
  pill.setPointerCapture(e.pointerId);
  post({ t: 'down' });
});
pill.addEventListener('pointermove', () => { if (dragging) post({ t: 'move' }); });
pill.addEventListener('pointerup', (e) => {
  if (!dragging) return;
  dragging = false;
  pill.releasePointerCapture(e.pointerId);
  post({ t: 'up' });
});
