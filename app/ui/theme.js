// Applies the chosen colors before the page is drawn, so it never flashes in the wrong ones.
// Nothing is stored while the app follows Windows.
"use strict";
{
  const theme = localStorage.getItem("theme");
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
}
