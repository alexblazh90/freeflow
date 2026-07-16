// FreeFlow island renderer. Rust pushes state via ExecuteScript calling
// ff.set(state, level) ~22x/sec. Drag is reported back to Rust over the
// WebView2 message channel; Rust repositions the window using the real cursor.

const READY = 0, HOLD = 1, TOGGLE = 2, PROCESSING = 3, ERROR = 4, PAUSED = 5;

const pill = document.getElementById('pill');
const bars = Array.from(document.querySelectorAll('#bars i'));
const lottieMount = document.getElementById('lottie');

let state = READY;
let level = 0;
let lottieAnim = null;

const CLASS = { [READY]: 'ready', [HOLD]: 'recording', [TOGGLE]: 'recording',
                [PROCESSING]: 'processing', [ERROR]: 'error', [PAUSED]: 'paused' };

function apply(s) {
  pill.className = 'pill ' + (CLASS[s] || 'ready');
  if (s === PROCESSING) startLottie(); else stopLottie();
}

// Called from Rust every timer tick.
window.ff = {
  set(s, lvl) {
    level = lvl || 0;
    if (s !== state) { state = s; apply(s); }
  },
};

// --- recording waveform: smooth per-bar oscillation driven by mic level ---
let frame = 0;
function tick() {
  if (state === HOLD || state === TOGGLE) {
    frame++;
    const amp = Math.min(1, level * 3.2);
    for (let i = 0; i < bars.length; i++) {
      const phase = i * 0.9 + frame * 0.28;
      const osc = 0.5 + 0.5 * Math.sin(phase);
      // base keeps the bars gently alive even in silence, like Wispr
      const h = 5 + (0.16 + amp * 0.84) * 28 * osc;
      bars[i].style.height = h.toFixed(1) + 'px';
    }
  }
  requestAnimationFrame(tick);
}
requestAnimationFrame(tick);

// --- processing: play Wispr's pulsing_circle Lottie authentically ---
function startLottie() {
  if (lottieAnim || typeof lottie === 'undefined') return;
  lottieAnim = lottie.loadAnimation({
    container: lottieMount,
    renderer: 'svg',
    loop: true,
    autoplay: true,
    path: 'https://freeflow.assets/lottie/pulsing_circle.json',
  });
}
function stopLottie() {
  if (lottieAnim) { lottieAnim.destroy(); lottieAnim = null; }
}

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
