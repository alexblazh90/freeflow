# Wispr Flow design system — извлечено из app.asar (v1.6.30)

Источник: `.webpack/renderer/overlay/index.js` (островок) и `hub` (панель). Значения — точные из их SCSS-токенов. Используем для 1-в-1 визуала островка (Фаза 2) и панели (Фаза 3). Копируем значения, не их код.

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

## Состояния островка → наши STATE
- **READY (idle)**: тёмная пилюля sand-100, тонкая полоска/точка приглушённая (sand-700). Компактная.
- **RECORDING**: пилюля + rainbow-ring крутится (rainbow-pill-ring-spin), внутри waveform по уровню микрофона (`assets/lottie` не нужен — рисуем canvas-бары, но заливка баров = brand/accent).
- **PROCESSING**: `assets/lottie/pulsing_circle.json` (их спиннер) + shimmer-подпись.
- **ERROR**: destructive-400 #f87171, fade-out через 2с (pulse/fade).

## Не измерено в бандле (уточнить в Фазе 2 скриншотом реального островка)
- Точный размер маленькой диктовочной пилюли в px (composer 48px / recorder 52px — это большие элементы, не диктовочный островок).
- Отступы бара waveform, число полос, их ширина/зазор.
Метод: включить Wispr, снять островок в каждом состоянии, замерить пиксели.
