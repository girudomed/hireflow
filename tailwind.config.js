// Сборка Tailwind выполняется в Dockerfile (стадия css) — CDN в проде не используется.
// Цвета завязаны на CSS-переменные (static/app.css): одна и та же разметка работает в светлой и тёмной теме.
const v = (n) => `rgb(var(--${n}) / <alpha-value>)`;
const scale = (p, shades) => Object.fromEntries(shades.map((s) => [s, v(`${p}-${s}`)]));
module.exports = {
  darkMode: ['selector', '[data-theme="dark"]'],
  content: ['./templates/**/*.html', './static/app.js', './src/**/*.rs'],
  theme: {
    extend: {
      fontFamily: { sans: ['"Inter Variable"', 'Inter', 'ui-sans-serif', 'system-ui', '-apple-system', '"Segoe UI"', 'Roboto', 'sans-serif'] },
      colors: {
        page: v('page'), surface: v('surface'), ink: v('ink'), accent: v('accent'),
        slate: scale('slate', [50, 100, 200, 300, 400, 500, 600, 700, 800, 900]),
        brand: scale('brand', [50, 100, 500, 600, 700]),
        rose: scale('rose', [50, 100, 200, 500, 600, 700, 800]),
        emerald: scale('emerald', [50, 100, 200, 500, 600, 700, 800]),
        amber: scale('amber', [50, 100, 200, 500, 600, 700, 800]),
        indigo: scale('indigo', [50, 100, 200, 500, 600, 700, 800]),
        violet: scale('violet', [50, 100, 200, 500, 600, 700, 800]),
      },
      boxShadow: { card: '0 1px 2px rgb(15 23 42 / .04), 0 1px 1px rgb(15 23 42 / .03)', pop: '0 12px 32px rgb(15 23 42 / .18)' },
    },
  },
};
