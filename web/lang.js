// Which language the page speaks, without wasm: the texts are pkg/texts.js, which `cargo xtask web-texts` makes from
// the catalogs. A classic script in the head, so that nothing is ever painted in another language first.
(function run() {
  // the texts of the language shown, always the same object
  const t = {};
  let tables = {};
  let choice = "";
  let lang = "en";

  const known = (tag) => Object.keys(tables).find((id) => id.toLowerCase() === String(tag).toLowerCase());

  // as oxnote_i18n::resolve: the first preferred tag of which a shorter form is a language, else English
  function preferred() {
    for (const tag of navigator.languages?.length ? navigator.languages : [navigator.language]) {
      let part = String(tag).replaceAll("_", "-");
      for (;;) {
        const id = known(part);
        if (id && id !== "pseudo") return id;
        const cut = part.lastIndexOf("-");
        if (cut < 0) break;
        part = part.slice(0, cut);
      }
    }
    return "en";
  }

  function stored() {
    try {
      return JSON.parse(localStorage.getItem("oxnote-settings"))?.language;
    } catch {}
  }

  // the first text of the element itself, so that icons, inputs and links in it stay
  function write(el, text) {
    let node = el.firstChild;
    while (node && !(node.nodeType === 3 && (node.data.trim() || node.marked))) node = node.nextSibling;
    if (!node) node = el.insertBefore(document.createTextNode(""), el.firstChild);
    node.marked = true;
    node.data = (/^\s/.test(node.data) ? " " : "") + text + (/\s$/.test(node.data) ? " " : "");
  }

  const say = (el) => (el.textContent = typeof el.say === "function" ? el.say() : el.say); // i18n-ok: type name

  // every element of `root` that names a text gets it
  /** @param {any} [root] */
  function apply(root = document) {
    // no texts: the page says that they did not load
    if (!window.oxText) return;
    for (const el of root.querySelectorAll("[data-i18n]")) write(el, t[el.dataset.i18n]);
    for (const el of root.querySelectorAll("[data-i18n-hint]")) {
      el.dataset.hint = t[el.dataset.i18nHint];
      if (el.hasAttribute("aria-label") && !el.dataset.i18nAria) el.setAttribute("aria-label", el.dataset.hint);
    }
    for (const el of root.querySelectorAll("[data-i18n-aria]")) el.setAttribute("aria-label", t[el.dataset.i18nAria]);
    for (const el of root.querySelectorAll("[data-i18n-description]")) {
      el.setAttribute("aria-description", t[el.dataset.i18nDescription]);
    }
    for (const el of root.querySelectorAll("[data-i18n-placeholder]")) el.placeholder = t[el.dataset.i18nPlaceholder];
    for (const el of root.querySelectorAll("[data-i18n-words]")) {
      const key = el.dataset.i18nWords;
      el.dataset.words = `${t[key]} ${tables.en[key]}`;
    }
    for (const el of root.querySelectorAll("[data-live]")) say(el);
    document.documentElement.lang = lang === "pseudo" ? "en" : lang;
  }

  // the setting, "" to follow the browser; true if the page speaks another language now
  function use(next) {
    choice = known(next) ?? "";
    const now = choice || preferred();
    if (now === lang && t.cancel !== undefined) return false;
    lang = now;
    Object.assign(t, tables[lang]);
    return true;
  }

  function change(next) {
    if (!use(next)) return;
    apply();
    window.dispatchEvent(new Event("oxnote-language"));
  }

  // pkg/texts.js ran (again)
  function load() {
    tables = window.oxText?.tables ?? {};
    lang = "";
    use(stored());
  }

  load();
  window.addEventListener("languagechange", () => change(choice));
  window.oxLang = {
    // what ran: the page runs a newer one of the server again
    source: String(run),
    t,
    apply,
    change,
    load,
    lang: () => lang,
    choice: () => choice,
    // the names of the languages, each in its own
    languages: () => window.oxText?.languages ?? [],
    // the English texts, which the settings search finds in every language
    english: () => tables.en ?? t,
    // `el` says `text()`, also after the language changes
    live(el, text) {
      for (const name of ["i18n", "i18nHint"]) delete el.dataset[name];
      el.dataset.live = "";
      el.say = text;
      say(el);
    },
  };
})();
