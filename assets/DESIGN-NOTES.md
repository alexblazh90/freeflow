# Wispr Flow design system — извлечено из app.asar (v1.6.30)

Источник: `.webpack/renderer/status/index.js` (это и есть островок — в их коде
называется "Flow Status Indicator"; папка `overlay/` — не он, это отдельные
всплывающие панели расширений/тура, к островку отношения не имеют) и `hub`
(панель настроек). Значения — точные из их SCSS-токенов. Используем для 1-в-1
визуала островка (Фаза 2) и панели (Фаза 3). Копируем значения, не их код.

**Важно (проверено 16.07 по исходникам их главного процесса):** островок у
Wispr **никогда не скрывается сам по себе**. У него есть состояние `RESTING`
(тонкая полупрозрачная полоска, всегда на экране) и отдельное состояние
`HIDDEN` — но в `HIDDEN` он уходит только если пользователь сам выключил
островок в настройках или поставил его на паузу («snooze»). Есть даже
сторожевой код: если островок оказался невидим без такой явной причины, это
логируется как ошибка и он принудительно возвращается на экран.

## Шрифты
- **Figtree** — базовый UI-шрифт (sans). Есть в `assets/fonts/`.
- **Manrope** — вторичный sans. Есть в `assets/fonts/`.
- EB Garamond — serif-заголовки (не тащим, не нужен).
- Google Sans Code — моно (не тащим).
- Базовый: `font-family: Figtree, sans-serif`.

## Палитра (dark / light пары — берём dark, островок тёмный)

### Sand (нейтральные — фон, границы, текст)
| токен | dark | light |
|---|---|---|
| sand-50 | #141414 | #fcfcfb |
| sand-100 | #1a1a1a | #faf9f7 |
| sand-200 | #1f1f1e | #f8f7f3 |
| sand-300 | #292928 | #f7f6f2 |
| sand-400 | #2e2e2c | #f6f5f1 |
| sand-500 | #333331 | #f5f4f0 |
| sand-600 (border) | #464544 | #eeebe3 |
| sand-700 | #71716e | #c5c0b3 |
| sand-800 | #9d9c98 | #a39d8e |
| sand-900 | #736e62 | #b3b2ad |
| sand-950 | #4d4a42 | #c8c8c2 |

- **Фон островка (dark): sand-100 `#1a1a1a`**. Граница: sand-600 `#464544`.

### Brand (фирменный фиолетовый)
- brand-500: dark #a26ec1 / light #f0d7ff
- chord: dark #7232a6 / light #c48fdf
- dawn: dark #a26ec1 / light #f0d7ff

### Destructive (ошибка, красный)
- 400 #f87171 · 500 #ee6a6a · 700 #bc3d3d (dark)

### Accent
- `--accent: #fff`

## Радиусы
- **Пилюля: `border-radius: 22.5px`** (главное!)
- full 9999px · lg 12px · md 8px · sm 6px · xs 3px

## Тени (шкала как Tailwind, токены $shadow-light/medium/dark)
- shadow-light = rgba(0,0,0,0.04-0.06); shadow-medium = rgba(26,26,26,0.1) / rgba(0,0,0,0.1); shadow-dark = rgba(26,26,26,0.25)
- sm: `0 1px 2px 0` light
- base: `0 1px 3px 0, 0 1px 2px -1px` medium
- md: `0 4px 6px -1px, 0 2px 4px -2px` medium
- lg: `0 10px 15px -3px, 0 4px 6px -4px` medium
- xl: `0 20px 25px -5px, 0 8px 10px -6px` medium
- 2xl: `0 25px 50px -12px` dark

## Фирменные градиенты
- **Rainbow ring (conic)** — кольцо вокруг пилюли при записи:
  `conic-gradient(from 0deg, #f0d7ff, #ffbcf2, #ff6c4c, #ffa946, #7232a6, ...loop)`
  ring-width **1px**, gradient-size 400px, внутренняя заливка = фон (punch-out через `::after` inset).
- **Rainbow wave (linear)** — бегущая заливка текста:
  `linear-gradient(90deg, #FFD5A4, #FFAB9A, #FFC1F4, #DBA0FF, #FFD5A4)`
- **Shimmer text (linear)** — серо-белый проблеск на «processing»-подписи:
  `linear-gradient(90deg, #6f6f76 0%, #6f6f76 35%, #fff 50%, #6f6f76 65%, #6f6f76 100%)`

## Анимации (точные keyframes)
```css
@keyframes rainbow-pill-ring-spin { from{transform:translate(-50%,-50%) rotate(0)} to{transform:translate(-50%,-50%) rotate(360deg)} }
@keyframes rainbow-gradient-wave  { 0%{background-position:100% 50%} 100%{background-position:0% 50%} }   /* 3s linear infinite */
@keyframes shimmer-sweep          { from{background-position:150% 0} to{background-position:-150% 0} }
@keyframes spin                   { 0%{transform:rotate(0)} 100%{transform:rotate(360deg)} }
@keyframes pulse                  { 50%{opacity:.05} }
@keyframes fade-in                { 0%{opacity:0} 100%{opacity:1} }
@keyframes fade-out               { from{opacity:1} to{opacity:0} }
```
- Дефолтный переход: `transition: opacity 280ms ease-in-out`.
- **Spring-easing** (для «прыжка» пилюли — движение/масштаб):
  `linear(0, 0.005, 0.019 1.8%, 0.079 3.9%, 0.476 13.5%, 0.663 19.1%, 0.738 22%, 0.8 25.1%, 0.852 28.4%, 0.894 32%, 0.928 36%, 0.953 40.5%, 0.972 45.6%, 0.985 51.6%, 0.997 67.3%, 1)`

## Состояния островка → наши STATE (bottom dock, точные значения)
Реализовано в `src/island.rs` + `src/island_render.rs` (слоёное окно,
софтверный рендер с попиксельной прозрачностью; WebView2 для островка
выкинут — его «прозрачный» фон поверх рабочего стола на деле рисовался
чёрным).

- **READY = RESTING**: `40×8px, bg rgba(0,0,0,0.5), border 1px
  rgba(255,255,255,0.5), radius 6px`. Всегда на экране. (Вертикальный док у
  них 8×40 — нам не нужен.)
- **RECORDING (activePtt)**: `73×30px` (toggle/activePopo: `103×30`),
  `%pill-base`: bg #000, radius 22.5px (на 30px высоты = капсула), border 1px
  neutral-700 #b3b2ad. Внутри waveform: **10 баров**, ширина 2px, зазор 2px,
  radius 0.5px, белые; высота = `2px × audio-scale × height-scale × keyframe`,
  где height-scale = `max(0, 1 − m²/48)`, m = |4.5 − i| (горб к центру);
  задержка анимации бара: `0.1·i` (первая половина) / `0.1·(i−10)` (вторая);
  keyframe `wave`: scaleY 1 → 1.2 (20%) → 1.5 (40%) → 1.1 (80%) → 1.3 (90%) → 1,
  1s infinite ease-in-out.
- **PROCESSING**: `98×30px` + пульсирующие точки.
- **ERROR**: `91×30px`, рамка destructive-400 #f87171, сброс в resting через ~2с.
- **Морфинг состояний**: `all 0.1s cubic-bezier(0.05, 0.6, 0.4, 0.95)` —
  полоска плавно раскрывается в капсулу и обратно.

## Не измерено в бандле (уточнить скриншотом реального островка)
- Отступы бара waveform, число полос, их ширина/зазор.
Метод: включить Wispr, снять островок в каждом состоянии, замерить пиксели.
