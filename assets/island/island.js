// FreeFlow island renderer — ported 1:1 from Handy (github.com/cjpais/Handy, MIT).
// Rust pushes state via ExecuteScript calling ff.set(state, level) ~22x/sec and
// hides the window at rest, so there is no idle pill. Drag is forwarded to Rust.

const READY = 0, HOLD = 1, TOGGLE = 2, PROCESSING = 3, ERROR = 4, PAUSED = 5;
const CLASS = { [HOLD]: 'recording', [TOGGLE]: 'recording', [PROCESSING]: 'working',
                [ERROR]: 'error', [PAUSED]: 'paused', [READY]: 'recording' };
const LABEL = { [ERROR]: 'Ошибка', [PAUSED]: 'Пауза' };

const pill = document.getElementById('pill');
const label = document.getElementById('label');
const bars = Array.from(document.querySelectorAll('#wave i'));
const N = bars.length;                        // 9, like Handy (WAVE_BARS)
const smooth = new Array(N).fill(0);

let state = HOLD;
let level = 0;
let frame = 0;

window.ff = {
  set(s, lvl) {
    level = lvl || 0;
    if (s !== state) {
      state = s;
      pill.className = 'scard compact ' + (CLASS[s] || 'recording');
      label.textContent = LABEL[s] || '';
    }
  },
};

function tick() {
  if (state === HOLD || state === TOGGLE) {
    frame++;
    for (let i = 0; i < N; i++) {
      // Spread the single mic level into a lively per-bar value, then apply
      // Handy's exact bar-height curve: max(3, min(18, 3 + v^0.7 * 15)).
      const wob = 0.55 + 0.45 * Math.sin(frame * 0.25 + i * 0.8);
      const v = Math.min(1, Math.max(0, level * 2.6 * wob));
      smooth[i] = smooth[i] * 0.7 + v * 0.3;              // Handy's 70/30 smoothing
      const h = Math.max(3, Math.min(18, 3 + Math.pow(smooth[i], 0.7) * 15));
      bars[i].style.height = h.toFixed(1) + 'px';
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
