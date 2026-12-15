/* Aria Code docs — shared vanilla JS: mobile drawer, sidebar filter,
   "On this page" table of contents, code-block copy buttons. No dependencies. */
(function () {
  "use strict";

  var PAGES = [
    { group: "Overview", items: [{ href: "./", label: "Home", match: ["", "index.html"] }] },
    { group: "Guides", items: [
      { href: "./code-review.html", label: "Code Review", match: ["code-review.html"] },
      { href: "./fail-ci-on-high-severity-review-findings.html", label: "Fail CI on high-severity review findings", match: ["fail-ci-on-high-severity-review-findings.html"] },
      { href: "./context-hygiene.html", label: "Context Hygiene", match: ["context-hygiene.html"] },
      { href: "./mcp-server.html", label: "MCP Server", match: ["mcp-server.html"] }
    ] }
  ];
  var EXTERNAL = [
    { href: "https://github.com/artheras/aria-code", label: "GitHub repository" },
    { href: "https://github.com/artheras/aria-code/blob/main/docs/architecture.md", label: "Architecture (GitHub)" }
  ];

  var current = (location.pathname.split("/").pop() || "").toLowerCase();

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) {
      if (k === "text") node.textContent = attrs[k];
      else node.setAttribute(k, attrs[k]);
    });
    (children || []).forEach(function (c) { node.appendChild(c); });
    return node;
  }

  /* Sidebar */
  var sidebar = document.querySelector(".docs-sidebar");
  if (sidebar) {
    var head = el("div", { "class": "sidebar-drawer-head" }, [
      el("span", { text: "Aria Code Docs" }),
      el("button", { type: "button", "class": "menu-toggle drawer-close", "aria-label": "Close navigation", text: "\u2715" })
    ]);
    head.querySelector("button").style.display = "inline-flex";
    sidebar.appendChild(head);

    var searchWrap = el("div", { "class": "sidebar-search" });
    searchWrap.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>';
    var input = el("input", { type: "search", placeholder: "Search docs", "aria-label": "Search docs pages" });
    searchWrap.appendChild(input);
    sidebar.appendChild(searchWrap);

    PAGES.forEach(function (g) {
      var group = el("div", { "class": "sidebar-group" }, [el("p", { "class": "sidebar-title", text: g.group })]);
      var list = el("ul", { "class": "sidebar-list" });
      g.items.forEach(function (it) {
        var a = el("a", { href: it.href, text: it.label });
        if (it.match.indexOf(current) !== -1) a.setAttribute("aria-current", "page");
        list.appendChild(el("li", {}, [a]));
      });
      group.appendChild(list);
      sidebar.appendChild(group);
    });
    var ext = el("div", { "class": "sidebar-group" }, [el("p", { "class": "sidebar-title", text: "Resources" })]);
    var extList = el("ul", { "class": "sidebar-list" });
    EXTERNAL.forEach(function (it) {
      extList.appendChild(el("li", {}, [el("a", { href: it.href, text: it.label })]));
    });
    ext.appendChild(extList);
    sidebar.appendChild(ext);
    var empty = el("p", { "class": "sidebar-empty", text: "No matching pages", hidden: "" });
    sidebar.appendChild(empty);

    input.addEventListener("input", function () {
      var q = input.value.trim().toLowerCase();
      var shown = 0;
      sidebar.querySelectorAll(".sidebar-group").forEach(function (group) {
        var visibleInGroup = 0;
        group.querySelectorAll("li").forEach(function (li) {
          var hit = !q || li.textContent.toLowerCase().indexOf(q) !== -1;
          li.hidden = !hit;
          if (hit) { visibleInGroup++; shown++; }
        });
        group.hidden = visibleInGroup === 0;
      });
      empty.hidden = shown !== 0;
    });
  }

  /* Mobile drawer */
  var toggle = document.querySelector(".menu-toggle.menu-open");
  var backdrop = document.querySelector(".sidebar-backdrop");
  function setOpen(open) {
    document.body.classList.toggle("nav-open", open);
    if (toggle) toggle.setAttribute("aria-expanded", open ? "true" : "false");
  }
  if (toggle) toggle.addEventListener("click", function () { setOpen(!document.body.classList.contains("nav-open")); });
  if (backdrop) backdrop.addEventListener("click", function () { setOpen(false); });
  document.querySelectorAll(".drawer-close").forEach(function (b) { b.addEventListener("click", function () { setOpen(false); }); });
  document.addEventListener("keydown", function (e) { if (e.key === "Escape") setOpen(false); });
  if (sidebar) sidebar.addEventListener("click", function (e) { if (e.target.closest("a")) setOpen(false); });

  /* Mark current top-nav link */
  document.querySelectorAll(".nav-links a").forEach(function (a) {
    var href = (a.getAttribute("href") || "").replace("./", "").toLowerCase();
    if (href && href === current) a.setAttribute("aria-current", "page");
  });

  /* Homepage quick-start cards: reuse sidebar labels, add no new copy */
  var quick = document.querySelector("[data-quick-cards]");
  if (quick) {
    PAGES[1].items.forEach(function (it) {
      var card = el("a", { "class": "quick-card", href: it.href }, [
        el("span", { "class": "quick-kicker", text: "Guides" }),
        el("span", { "class": "quick-title" }, [document.createTextNode(it.label + " "), el("span", { "class": "quick-arrow", "aria-hidden": "true", text: "\u2192" })])
      ]);
      quick.appendChild(card);
    });
  }

  /* Heading anchors + right-hand table of contents */
  var article = document.querySelector("main.article-wrap");
  var toc = document.querySelector(".docs-toc");
  function slugify(text) {
    return text.toLowerCase().replace(/[^a-z0-9\s-]/g, "").trim().replace(/\s+/g, "-") || "section";
  }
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
      var anchor = el("a", { "class": "heading-anchor", href: "#" + h.id, "aria-label": "Link to this section", text: "#" });
      h.appendChild(anchor);
    });
    if (toc && heads.length) {
      var shell = document.querySelector(".docs-shell");
      if (shell) shell.classList.add("has-toc");
      toc.appendChild(el("p", { "class": "toc-title", text: "On this page" }));
      var ul = el("ul");
      heads.forEach(function (h) {
        var a = el("a", { href: "#" + h.id, text: h.firstChild ? h.childNodes[0].textContent.trim() || h.textContent.replace(/#$/, "").trim() : h.textContent });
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
  }

  /* Code blocks: language label + copy button */
  var copyIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg>';
  function langOf(text) {
    if (/^\s*(jobs:|steps:|- uses:|on:)/m.test(text)) return "yaml";
    if (/^\s*[\[{]/.test(text) && /"\w+":/.test(text)) return "json";
    return "bash";
  }
  document.querySelectorAll("main pre").forEach(function (pre) {
    if (pre.parentElement && pre.parentElement.classList.contains("code-block")) return;
    var wrap = el("div", { "class": "code-block" });
    pre.parentNode.insertBefore(wrap, pre);
    var text = pre.textContent.replace(/\n$/, "");
    var headBar = el("div", { "class": "code-head" }, [el("span", { "class": "code-lang", text: langOf(text) })]);
    var btn = el("button", { type: "button", "class": "code-copy", "aria-label": "Copy code" });
    btn.innerHTML = copyIcon + "<span>Copy</span>";
    btn.addEventListener("click", function () {
      var label = btn.querySelector("span");
      var done = function () { label.textContent = "Copied"; setTimeout(function () { label.textContent = "Copy"; }, 1500); };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(done, function () {});
      } else {
        var ta = document.createElement("textarea");
        ta.value = text; document.body.appendChild(ta); ta.select();
        try { document.execCommand("copy"); done(); } catch (_) {}
        document.body.removeChild(ta);
      }
    });
    headBar.appendChild(btn);
    wrap.appendChild(headBar);
    wrap.appendChild(pre);
  });
})();
