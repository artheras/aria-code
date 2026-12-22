/* Aria Code docs — shared vanilla JS. No dependencies.
   Mobile drawer, top-bar search (Ctrl/Cmd+K), theme toggle, install tabs,
   heading anchors, right-hand "On this page" TOC, code-block copy buttons,
   and guide-page footer (previous/next + Edit on GitHub). */
(function () {
  "use strict";

  var GH = "https://github.com/artheras/aria-code/blob/main/docs/";
  var GUIDES = [
    { file: "code-review.html", label: "Code Review", short: "Code Review",
      headings: ["Automated CI Code Review (P0–P3)"] },
    { file: "fail-ci-on-high-severity-review-findings.html", label: "Fail CI on high-severity review findings", short: "Fail CI on findings",
      headings: ["Fail CI on high-severity code review findings", "The short version", "Severity levels", "A change with a high-severity finding", "Machine-readable output", "A change without findings", "Exit codes", "Using it in GitHub Actions", "What this review checks", "Approval before edits and commands"] },
    { file: "context-hygiene.html", label: "Context Hygiene", short: "Context Hygiene",
      headings: ["Context-Hygiene Proxy & Cross-Platform Handoff", "1. Transparent Proxy for Terminal & IDE Agents", "2. Clean Session Handoff Across Agents"] },
    { file: "mcp-server.html", label: "MCP Server", short: "MCP Server",
      headings: ["Native Rust MCP Server & SKILL.md Ecosystem"] }
  ];
  var HOME = { file: "", label: "Home", headings: ["The open-source terminal coding agent.", "Start in seconds", "Beyond coding", "Three rules underneath every run"] };
  var EXTERNAL = [
    { href: "https://github.com/artheras/aria-code", label: "GitHub repository" },
    { href: GH + "architecture.md", label: "Architecture (GitHub)" }
  ];

  var current = (location.pathname.split("/").pop() || "").toLowerCase();
  if (current === "index.html") current = "";

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) {
      if (k === "text") node.textContent = attrs[k];
      else node.setAttribute(k, attrs[k]);
    });
    (children || []).forEach(function (c) { node.appendChild(c); });
    return node;
  }
  function slugify(text) {
    return text.toLowerCase().replace(/[^a-z0-9\s-]/g, "").trim().replace(/\s+/g, "-") || "section";
  }
  function copyText(text, done) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done, function () { fallbackCopy(text, done); });
    } else {
      fallbackCopy(text, done);
    }
  }
  function fallbackCopy(text, done) {
    var ta = document.createElement("textarea");
    ta.value = text; document.body.appendChild(ta); ta.select();
    try { document.execCommand("copy"); done(); } catch (_) {}
    document.body.removeChild(ta);
  }

  /* ---------- Sidebar (guide pages, and mobile drawer everywhere) ---------- */
  var sidebar = document.querySelector(".docs-sidebar");
  if (sidebar) {
    var head = el("div", { "class": "sidebar-drawer-head" }, [
      el("span", { text: "Aria Code Docs" }),
      el("button", { type: "button", "class": "menu-toggle drawer-close", "aria-label": "Close navigation", text: "\u2715" })
    ]);
    head.querySelector("button").style.display = "inline-flex";
    sidebar.appendChild(head);

    var groups = [
      { title: "Overview", items: [{ href: "./", label: "Home", active: current === "" }] },
      { title: "Guides", items: GUIDES.map(function (g) { return { href: "./" + g.file, label: g.short, active: current === g.file }; }) }
    ];
    groups.forEach(function (g) {
      var group = el("div", { "class": "sidebar-group" }, [el("p", { "class": "sidebar-title", text: g.title })]);
      var list = el("ul", { "class": "sidebar-list" });
      g.items.forEach(function (it) {
        var a = el("a", { href: it.href, text: it.label });
        if (it.active) a.setAttribute("aria-current", "page");
        list.appendChild(el("li", {}, [a]));
      });
      group.appendChild(list);
      sidebar.appendChild(group);
    });
    var ext = el("div", { "class": "sidebar-group" }, [el("p", { "class": "sidebar-title", text: "Resources" })]);
    var extList = el("ul", { "class": "sidebar-list" });
    EXTERNAL.forEach(function (it) { extList.appendChild(el("li", {}, [el("a", { href: it.href, text: it.label })])); });
    ext.appendChild(extList);
    sidebar.appendChild(ext);
  }

  /* ---------- Mobile drawer ---------- */
  var toggle = document.querySelector(".menu-toggle.menu-open");
  var backdrop = document.querySelector(".sidebar-backdrop");
  function setOpen(open) {
    document.body.classList.toggle("nav-open", open);
    if (toggle) toggle.setAttribute("aria-expanded", open ? "true" : "false");
  }
  if (toggle) toggle.addEventListener("click", function () { setOpen(!document.body.classList.contains("nav-open")); });
  if (backdrop) backdrop.addEventListener("click", function () { setOpen(false); });
  document.querySelectorAll(".drawer-close").forEach(function (b) { b.addEventListener("click", function () { setOpen(false); }); });
  if (sidebar) sidebar.addEventListener("click", function (e) { if (e.target.closest("a")) setOpen(false); });

  document.querySelectorAll(".nav-links a").forEach(function (a) {
    var href = (a.getAttribute("href") || "").replace("./", "").toLowerCase();
    if (href && href === current) a.setAttribute("aria-current", "page");
  });

  /* ---------- Theme toggle ---------- */
  var root = document.documentElement;
  var themeBtn = document.querySelector(".theme-toggle");
  function syncThemeButton() {
    if (!themeBtn) return;
    var dark = root.getAttribute("data-theme") === "dark";
    themeBtn.setAttribute("aria-label", dark ? "Switch to light theme" : "Switch to dark theme");
    themeBtn.setAttribute("aria-pressed", dark ? "true" : "false");
  }
  if (!root.getAttribute("data-theme")) root.setAttribute("data-theme", "light");
  syncThemeButton();
  if (themeBtn) themeBtn.addEventListener("click", function () {
    var next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
    root.setAttribute("data-theme", next);
    try { localStorage.setItem("aria-docs-theme", next); } catch (_) {}
    syncThemeButton();
  });
  if (window.matchMedia) {
    var mq = window.matchMedia("(prefers-color-scheme: dark)");
    var onScheme = function (e) {
      var stored = null;
      try { stored = localStorage.getItem("aria-docs-theme"); } catch (_) {}
      if (stored !== "light" && stored !== "dark") { root.setAttribute("data-theme", e.matches ? "dark" : "light"); syncThemeButton(); }
    };
    if (mq.addEventListener) mq.addEventListener("change", onScheme);
  }

  /* ---------- Top-bar search (page titles + headings) ---------- */
  var INDEX = [];
  [HOME].concat(GUIDES).forEach(function (p) {
    var base = p.file ? "./" + p.file : "./";
    INDEX.push({ title: p.label, page: p.label, href: base, kind: "Page" });
    p.headings.forEach(function (h) {
      if (h === p.label) return;
      INDEX.push({ title: h, page: p.label, href: base + "#" + slugify(h), kind: "Section" });
    });
  });
  var searchBtn = document.querySelector(".topbar-search");
  var dialog = null, searchInput = null, results = null, activeIdx = 0, lastFocus = null;
  var isMac = /Mac|iPhone|iPad/.test(navigator.platform || "");
  document.querySelectorAll(".topbar-search-kbd").forEach(function (k) { k.textContent = isMac ? "\u2318K" : "Ctrl K"; });

  function buildDialog() {
    dialog = el("div", { "class": "search-overlay", hidden: "" });
    var panel = el("div", { "class": "search-dialog", role: "dialog", "aria-modal": "true", "aria-label": "Search docs" });
    var row = el("div", { "class": "search-row" });
    row.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>';
    searchInput = el("input", { type: "search", placeholder: "Search pages and sections", "aria-label": "Search pages and sections", autocomplete: "off" });
    var close = el("button", { type: "button", "class": "search-close", "aria-label": "Close search", text: "Esc" });
    row.appendChild(searchInput); row.appendChild(close);
    results = el("ul", { "class": "search-results", role: "listbox" });
    var hint = el("p", { "class": "search-hint", text: "Searches page titles and section headings. \u2191\u2193 to move, Enter to open." });
    panel.appendChild(row); panel.appendChild(results); panel.appendChild(hint);
    dialog.appendChild(panel);
    document.body.appendChild(dialog);
    dialog.addEventListener("click", function (e) { if (e.target === dialog) closeSearch(); });
    close.addEventListener("click", closeSearch);
    searchInput.addEventListener("input", function () { renderResults(searchInput.value); });
    searchInput.addEventListener("keydown", function (e) {
      var items = results.querySelectorAll("a");
      if (e.key === "ArrowDown") { e.preventDefault(); activeIdx = Math.min(activeIdx + 1, items.length - 1); markActive(items); }
      else if (e.key === "ArrowUp") { e.preventDefault(); activeIdx = Math.max(activeIdx - 1, 0); markActive(items); }
      else if (e.key === "Enter" && items[activeIdx]) { e.preventDefault(); items[activeIdx].click(); }
    });
  }
  function markActive(items) {
    items.forEach(function (a, i) { a.classList.toggle("active", i === activeIdx); a.setAttribute("aria-selected", i === activeIdx ? "true" : "false"); });
    if (items[activeIdx]) items[activeIdx].scrollIntoView({ block: "nearest" });
  }
  function renderResults(q) {
    q = (q || "").trim().toLowerCase();
    var hits = INDEX.filter(function (it) { return !q || it.title.toLowerCase().indexOf(q) !== -1 || it.page.toLowerCase().indexOf(q) !== -1; });
    results.textContent = "";
    activeIdx = 0;
    if (!hits.length) { results.appendChild(el("li", { "class": "search-empty", text: "No results" })); return; }
    hits.slice(0, 12).forEach(function (it, i) {
      var a = el("a", { href: it.href, role: "option" }, [
        el("span", { "class": "search-title", text: it.title }),
        el("span", { "class": "search-meta", text: it.kind === "Page" ? "Page" : it.page })
      ]);
      a.addEventListener("click", function () { closeSearch(true); });
      results.appendChild(el("li", {}, [a]));
    });
    markActive(results.querySelectorAll("a"));
  }
  function openSearch() {
    if (!dialog) buildDialog();
    lastFocus = document.activeElement;
    setOpen(false);
    dialog.hidden = false;
    document.body.classList.add("search-open");
    searchInput.value = "";
    renderResults("");
    setTimeout(function () { searchInput.focus(); }, 0);
  }
  function closeSearch(navigating) {
    if (!dialog || dialog.hidden) return;
    dialog.hidden = true;
    document.body.classList.remove("search-open");
    if (!navigating && lastFocus && lastFocus.focus) lastFocus.focus();
  }
  if (searchBtn) searchBtn.addEventListener("click", openSearch);
  document.addEventListener("keydown", function (e) {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && (e.key === "k" || e.key === "K")) {
      e.preventDefault();
      if (dialog && !dialog.hidden) closeSearch(); else openSearch();
    } else if (e.key === "Escape") {
      closeSearch();
      setOpen(false);
    }
  });

  /* ---------- Install tabs ---------- */
  var install = document.querySelector("[data-install-tabs]");
  if (install) {
    var tabs = Array.prototype.slice.call(install.querySelectorAll(".install-tab"));
    function selectTab(key) {
      tabs.forEach(function (t) {
        var on = t.getAttribute("data-install") === key;
        t.classList.toggle("active", on);
        t.setAttribute("aria-selected", on ? "true" : "false");
        t.tabIndex = on ? 0 : -1;
      });
      install.querySelectorAll("[data-install-panel]").forEach(function (p) {
        p.classList.toggle("active", p.getAttribute("data-install-panel") === key);
      });
    }
    tabs.forEach(function (t, i) {
      t.addEventListener("click", function () { selectTab(t.getAttribute("data-install")); });
      t.addEventListener("keydown", function (e) {
        if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
          var n = tabs[(i + (e.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
          selectTab(n.getAttribute("data-install")); n.focus();
        }
      });
    });
    var copyBtn = install.querySelector(".install-copy");
    copyBtn.addEventListener("click", function () {
      var panel = install.querySelector("[data-install-panel].active");
      var label = copyBtn.querySelector("span");
      copyText(panel.textContent.trim(), function () { label.textContent = "Copied"; setTimeout(function () { label.textContent = "Copy"; }, 1500); });
    });
    selectTab("npm");
  }

  /* Homepage "Quant & 3PL" link opens that capability tab */
  document.querySelectorAll("[data-open-tab]").forEach(function (a) {
    a.addEventListener("click", function () {
      var btn = document.querySelector('.tab-btn[data-tab="' + a.getAttribute("data-open-tab") + '"]');
      if (btn) btn.click();
    });
  });

  /* ---------- Heading anchors + right-hand table of contents ---------- */
  var article = document.querySelector("main.article-wrap");
  var toc = document.querySelector(".docs-toc");
  if (article) {
    var heads = Array.prototype.slice.call(article.querySelectorAll("h2, h3"));
    var used = {};
    heads.forEach(function (h) {
      if (!h.id) {
        var base = slugify(h.textContent);
        var id = base, n = 2;
        while (used[id] || document.getElementById(id)) { id = base + "-" + n++; }
        h.id = id;
      }
      used[h.id] = true;
      h.appendChild(el("a", { "class": "heading-anchor", href: "#" + h.id, "aria-label": "Link to this section", text: "#" }));
    });
    // Homepage sections: give h2s ids so search results can link to them
    if (toc && heads.length) {
      var shell = document.querySelector(".docs-shell");
      if (shell) shell.classList.add("has-toc");
      toc.appendChild(el("p", { "class": "toc-title", text: "On this page" }));
      var ul = el("ul");
      heads.forEach(function (h) {
        var a = el("a", { href: "#" + h.id });
        a.textContent = h.textContent.replace(/#$/, "").trim();
        ul.appendChild(el("li", { "class": h.tagName === "H3" ? "toc-sub" : "" }, [a]));
      });
      toc.appendChild(ul);
      var links = Array.prototype.slice.call(ul.querySelectorAll("a"));
      var update = function () {
        var idx = 0;
        heads.forEach(function (h, i) { if (h.getBoundingClientRect().top <= 120) idx = i; });
        links.forEach(function (l, i) { l.classList.toggle("active", i === idx); });
      };
      window.addEventListener("scroll", update, { passive: true });
      update();
    } else if (toc) {
      toc.remove();
    }

    /* Guide footer: previous / next + Edit on GitHub */
    var gi = -1;
    GUIDES.forEach(function (g, i) { if (g.file === current) gi = i; });
    if (gi !== -1) {
      var foot = el("div", { "class": "guide-footer" });
      var meta = el("div", { "class": "guide-meta" }, [
        el("a", { "class": "edit-link", href: GH + current, target: "_blank", rel: "noopener", text: "Edit on GitHub" })
      ]);
      foot.appendChild(meta);
      var pn = el("nav", { "class": "prev-next", "aria-label": "Previous and next guide" });
      var prev = gi > 0 ? GUIDES[gi - 1] : { file: "", label: "Home" };
      var next = gi < GUIDES.length - 1 ? GUIDES[gi + 1] : null;
      pn.appendChild(el("a", { "class": "pn-link pn-prev", href: prev.file ? "./" + prev.file : "./" }, [
        el("span", { "class": "pn-dir", text: "\u2190 Previous" }), el("span", { "class": "pn-title", text: prev.label })
      ]));
      if (next) {
        pn.appendChild(el("a", { "class": "pn-link pn-next", href: "./" + next.file }, [
          el("span", { "class": "pn-dir", text: "Next \u2192" }), el("span", { "class": "pn-title", text: next.label })
        ]));
      } else {
        pn.appendChild(el("span", { "class": "pn-spacer" }));
      }
      foot.appendChild(pn);
      article.appendChild(foot);
    }
  }
  // Homepage section ids for search links
  document.querySelectorAll("main.home-main h1.editorial, main.home-main h2.section-title").forEach(function (h) {
    if (!h.id) h.id = slugify(h.textContent);
  });

  /* ---------- Code blocks: language label + copy button ---------- */
  var copyIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg>';
  function langOf(text) {
    if (/^\s*(jobs:|steps:|- uses:|on:)/m.test(text)) return "yaml";
    var body = text.replace(/^\s*\$\s.*$/m, "").trim();
    if (/^[\[{]/.test(body) && /"\w+":/.test(body)) return "json";
    return "bash";
  }
  document.querySelectorAll("main pre").forEach(function (pre) {
    if (pre.closest(".code-block")) return;
    var wrap = el("div", { "class": "code-block" });
    pre.parentNode.insertBefore(wrap, pre);
    var text = pre.textContent.replace(/\n$/, "");
    var headBar = el("div", { "class": "code-head" }, [el("span", { "class": "code-lang", text: langOf(text) })]);
    var btn = el("button", { type: "button", "class": "code-copy", "aria-label": "Copy code" });
    btn.innerHTML = copyIcon + "<span>Copy</span>";
    btn.addEventListener("click", function () {
      var label = btn.querySelector("span");
      copyText(text, function () { label.textContent = "Copied"; setTimeout(function () { label.textContent = "Copy"; }, 1500); });
    });
    headBar.appendChild(btn);
    wrap.appendChild(headBar);
    wrap.appendChild(pre);
  });
})();
