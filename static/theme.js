// Тема до первой отрисовки (без вспышки). Подключается синхронно в <head>.
(function () {
  try {
    var t = localStorage.getItem("hf-theme");
    if (!t) t = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    document.documentElement.dataset.theme = t;
    if (localStorage.getItem("hf-compact") === "1") document.documentElement.dataset.density = "compact";
  } catch (e) {}
})();
