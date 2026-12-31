// The language menu: a small globe that opens a list of our own. The <select> it stands in for stays in the page, unseen:
// i18n.js fills it, listens to it and keeps the choice, so this only shows what it holds and changes it.
const GLOBE = '<svg viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="7.750"/><path d="M2.250 10h15.500M10 2.250c2.500 2.300 3.500 4.900 3.500 7.750s-1 5.450-3.500 7.750c-2.500-2.300-3.500-4.900-3.500-7.750s1-5.450 3.500-7.750z"/></svg>';
const TICK = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.200 8.500l3.100 3.100 6.500-7"/></svg>';
const make = (tag, props) => Object.assign(document.createElement(tag), props);

for (const select of document.querySelectorAll("select[data-language]")) {
  const button = make("button", { type: "button", className: "globe", innerHTML: GLOBE }), menu = make("div", { className: "languages", popover: "auto" });
  button.setAttribute("aria-haspopup", "menu"); button.setAttribute("aria-expanded", "false"); menu.setAttribute("role", "menu");
  const name = () => { button.title = select.getAttribute("aria-label"); button.ariaLabel = menu.ariaLabel = button.title; };
  const fill = () => menu.replaceChildren(...[...select.options].map((o) => {
    const [, words, beta] = o.textContent.match(/^(.*?)(?:\s*\((Beta)\))?$/), row = make("button", { type: "button", tabIndex: -1 });
    row.setAttribute("role", "menuitemradio"); row.setAttribute("aria-checked", String(o.value === select.value));
    if (o.value !== "auto") row.lang = o.value;
    row.append(make("span", { textContent: words })); if (beta) row.append(make("small", { textContent: beta }));
    row.insertAdjacentHTML("beforeend", TICK);
    row.onclick = () => { menu.hidePopover(); if (select.value !== o.value) { select.value = o.value; select.dispatchEvent(new Event("change")); } };
    return row;
  }));
  // Under the globe, and never past the window's edge.
  const place = () => {
    const b = button.getBoundingClientRect(), left = Math.min(b.left - 8, innerWidth - menu.offsetWidth - 8);
    menu.style.left = `${Math.max(8, left)}px`; menu.style.top = `${b.bottom + 8}px`;
  };
  button.popoverTargetElement = menu;
  menu.addEventListener("beforetoggle", (e) => { if (e.newState === "open") fill(); });
  menu.addEventListener("toggle", (e) => {
    const open = e.newState === "open"; button.setAttribute("aria-expanded", String(open));
    if (open) { place(); menu.querySelector("[aria-checked=true]")?.focus({ preventScroll: true, focusVisible: false }); }
  });
  menu.onkeydown = (e) => {
    const rows = [...menu.children], at = rows.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1 + rows.length, Home: 0, End: rows.length - 1 }[e.key];
    if (e.key === "Tab") menu.hidePopover();
    if (to === undefined) return;
    e.preventDefault(); rows[to % rows.length].focus({ focusVisible: true });
  };
  for (const [on, what] of [["scroll", () => menu.matches(":popover-open") && menu.hidePopover()], ["resize", () => menu.matches(":popover-open") && place()]]) addEventListener(on, what, { passive: true });
  document.addEventListener("i18nchange", name); name();
  select.hidden = true; select.after(button, menu);
}
