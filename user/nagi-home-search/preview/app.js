(() => {
  "use strict";

  function createLatestHomeLoader(load, apply) {
    let latest = 0;
    return async (locale) => {
      const request = ++latest;
      try {
        const payload = await load(locale);
        if (request !== latest) return false;
        apply(payload);
        return true;
      } catch (error) {
        if (request !== latest) return false;
        throw error;
      }
    };
  }

  if (typeof module !== "undefined") {
    module.exports = { createLatestHomeLoader };
    return;
  }

  const categoryKeys = [
    ["everything", "search.category.everything"],
    ["apps", "search.category.apps"],
    ["files", "search.category.files"],
    ["notes", "search.category.notes"],
    ["activity", "search.category.activity"],
    ["actions", "search.category.actions"],
    ["workspaces", "search.category.workspaces"],
  ];
  const initialSearch = searchQueryFromHash();
  const state = {
    locale: "en-US",
    strings: {},
    home: null,
    page: initialSearch === null ? "home" : "search",
    query: initialSearch ?? "",
    requestId: 0,
    activeRequestId: null,
    searchAbort: null,
    results: [],
    providerIssues: [],
    searchStatus: null,
    category: "everything",
    selectedIndex: -1,
    debounce: null,
    returnFocus: null,
  };

  const app = document.getElementById("app");
  const localeSelect = document.getElementById("locale-select");
  const banner = document.getElementById("preview-banner");
  const dialog = document.getElementById("action-dialog");
  let cancelQuestion = () => {};
  let questionPhase = null;
  const toast = document.getElementById("toast");
  const offlineFallback = {
    "home.load_error": "Home preview is unavailable.",
    "home.load_error_help": "Start the local host preview server and reload.",
    "home.local_preview_only": "Local host preview only. No Nagi or host user data is read.",
    "ui.language_load_error": "Could not load the selected language.",
  };
  const catalog = (key) => state.strings[key] || offlineFallback[key] || "";

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function icon(symbol, className = "search-icon") {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("class", className);
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.8");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    if (symbol === "search") {
      const circle = document.createElementNS(svg.namespaceURI, "circle");
      circle.setAttribute("cx", "10.8");
      circle.setAttribute("cy", "10.8");
      circle.setAttribute("r", "6.5");
      const line = document.createElementNS(svg.namespaceURI, "path");
      line.setAttribute("d", "m16 16 4.5 4.5");
      svg.append(circle, line);
    } else {
      const path = document.createElementNS(svg.namespaceURI, "path");
      path.setAttribute("d", "M4 10.5 12 4l8 6.5v9a1 1 0 0 1-1 1h-5v-6h-4v6H5a1 1 0 0 1-1-1z");
      svg.append(path);
    }
    return svg;
  }

  function searchQueryFromHash() {
    const hash = location.hash;
    if (hash === "#/search") return "";
    const prefix = "#/search?";
    if (!hash.startsWith(prefix)) return null;
    return new URLSearchParams(hash.slice(prefix.length)).get("q") || "";
  }

  function searchHash(query) {
    return query ? `#/search?q=${encodeURIComponent(query)}` : "#/search";
  }

  function focusSearchField() {
    const id = state.page === "search" ? "search-input" : "home-search-input";
    document.getElementById(id)?.focus();
  }

  function navigate(page, query = state.query) {
    window.clearTimeout(state.debounce);
    cancelActiveSearch();
    state.page = page;
    state.query = query;
    state.category = "everything";
    resetSearchResults();
    const hash = page === "search" ? searchHash(query) : "#/";
    if (location.hash !== hash) location.hash = hash;
    render();
    focusSearchField();
  }

  function updateNavigation() {
    for (const page of ["home", "search"]) {
      const link = document.getElementById(`nav-${page}`);
      const current = state.page === page;
      link.classList.toggle("active", current);
      if (current) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    }
  }

  function applyStaticLocalization() {
    document.title = `Nagi · ${catalog("home.title")} + ${catalog("search.title")}`;
    document.querySelector(".top-nav").setAttribute("aria-label", catalog("ui.nav_primary"));
    document.getElementById("nav-home").textContent = catalog("home.title");
    document.getElementById("nav-search").textContent = catalog("search.title");
    const languageLabel = catalog("ui.preview_language_label");
    document.querySelector(".locale-control .visually-hidden").textContent = languageLabel;
    localeSelect.setAttribute("aria-label", languageLabel);
    localeSelect.options[0].textContent = catalog("ui.language_english");
    localeSelect.options[1].textContent = catalog("ui.language_japanese");
    document.getElementById("dialog-close").setAttribute("aria-label", catalog("ui.close"));
    document.getElementById("dialog-done").textContent = catalog("ui.done");
    const loading = document.querySelector(".loading-screen");
    if (loading) loading.textContent = catalog("search.loading");
  }

  function searchField(id, placeholder, value, homeField = false) {
    const wrap = element("div", "search-wrap");
    wrap.append(icon("search"));
    const input = element("input", "search-field");
    input.id = id;
    input.type = "search";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.setAttribute("aria-label", placeholder);
    input.setAttribute("role", "searchbox");
    input.setAttribute("aria-autocomplete", "list");
    input.setAttribute("aria-controls", homeField ? "home-search-results" : "results");
    input.placeholder = placeholder;
    input.value = value;
    const hint = element("span", "search-hint", catalog("search.keyboard_help"));
    wrap.append(input, hint);
    const updateSearch = () => {
      const query = input.value;
      if (query === state.query) return;
      state.query = query;
      cancelActiveSearch();
      window.clearTimeout(state.debounce);
      const target = homeField ? document.getElementById("home-search-results") : document.getElementById("results");
      if (!query.trim()) {
        runSearch(query, target);
        return;
      }
      renderLoading(target);
      state.debounce = window.setTimeout(() => runSearch(query, target), 120);
    };
    input.addEventListener("input", (event) => {
      if (!event.isComposing) updateSearch();
    });
    input.addEventListener("compositionend", updateSearch);
    input.addEventListener("keydown", (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
      if (event.key === "Enter") {
        event.preventDefault();
        window.clearTimeout(state.debounce);
        if (homeField && state.selectedIndex >= 0) activateSelectedResult();
        else if (homeField) navigate("search", input.value);
        else if (state.selectedIndex >= 0) activateSelectedResult();
        else runSearch(input.value, document.getElementById("results"));
      } else if (event.key === "Escape") {
        event.preventDefault();
        window.clearTimeout(state.debounce);
        if (!homeField) navigate("home", "");
        else {
          input.value = "";
          updateSearch();
        }
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        moveSelection(event.key === "ArrowDown" ? 1 : -1);
      }
    });
    return wrap;
  }

  function renderQuestion(draft) {
    const panel = element("section", "surface ask-panel");
    const title = element("h2", "", catalog("ask.title"));
    title.id = "ask-title";
    panel.setAttribute("aria-labelledby", title.id);

    const form = element("form", "ask-form");
    const fieldLabel = element("label", "", catalog("ask.question"));
    const field = element("textarea", "ask-field");
    field.id = "ask-question";
    field.rows = 3;
    field.autocomplete = "off";
    field.value = draft?.question ?? "";
    fieldLabel.htmlFor = field.id;

    const resultLabel = element("label", "", catalog("ask.scenario"));
    const scenarios = element("select");
    scenarios.id = "ask-scenario";
    resultLabel.htmlFor = scenarios.id;
    for (const [value, key] of [["answer", "answer_option"], ["unavailable", "unavailable"],
      ["insufficient", "insufficient"], ["failed", "failed"]]) {
      const option = element("option", "", catalog(`ask.${key}`));
      option.value = value;
      scenarios.append(option);
    }
    if (draft?.scenario) scenarios.value = draft.scenario;

    const controls = element("div", "ask-controls");
    const example = element("button", "button button-quiet", catalog("ask.use_sample"));
    example.type = "button";
    example.addEventListener("click", () => {
      const sample = catalog("ask.sample");
      if (field.value !== sample) {
        field.value = sample;
        resetQuestionOutcome();
      }
      field.focus();
    });
    const send = element("button", "button button-primary", catalog("ask.send"));
    send.type = "submit";
    const stop = element("button", "button button-quiet", catalog("ask.cancel"));
    stop.type = "button";
    stop.setAttribute("aria-disabled", "true");
    const status = element("p", "ask-status");
    status.id = "ask-question-status";
    status.setAttribute("role", "status");
    const showQuestionPhase = (phase) => {
      questionPhase = phase;
      status.textContent = phase ? catalog(`ask.${phase}`) : "";
      if (phase === "invalid") {
        field.setAttribute("aria-invalid", "true");
        field.setAttribute("aria-errormessage", status.id);
      } else {
        field.removeAttribute("aria-invalid");
        field.removeAttribute("aria-errormessage");
      }
    };
    const resetQuestionOutcome = () => {
      if (!cancelQuestion()) showQuestionPhase(null);
    };
    field.addEventListener("input", resetQuestionOutcome);
    scenarios.addEventListener("change", () => {
      if (questionPhase !== "invalid") resetQuestionOutcome();
    });
    showQuestionPhase(questionPhase);
    const fake = createFakeQuestion(({ phase }) => {
      const busy = phase === "loading" || phase === "generating";
      send.setAttribute("aria-disabled", String(busy));
      stop.setAttribute("aria-disabled", String(!busy));
      showQuestionPhase(phase);
    });
    cancelQuestion = () => fake.cancel();
    stop.addEventListener("click", cancelQuestion);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      if (send.getAttribute("aria-disabled") === "true") return;
      if (!fake.ask(field.value, scenarios.value)) {
        showQuestionPhase("invalid");
        field.focus();
      }
    });
    bindQuestionKeys(form, field, send, cancelQuestion);
    controls.append(send, stop, example);
    form.append(fieldLabel, field, resultLabel, scenarios, controls, status);
    panel.append(title, form);
    return panel;
  }

  function renderHome(questionDraft) {
    app.replaceChildren();
    const heading = element("div", "page-heading");
    const titleBox = element("div");
    titleBox.append(element("p", "eyebrow", catalog("home.eyebrow")));
    titleBox.append(element("h1", "", catalog("home.title")));
    titleBox.append(element("p", "page-subtitle", catalog("home.subtitle")));
    heading.append(titleBox);
    app.append(heading);

    const search = searchField("home-search-input", catalog("home.search_placeholder"), state.query, true);
    search.classList.add("home-search");
    app.append(search);
    const suggestions = element("div", "home-suggestions", "");
    suggestions.id = "home-search-results";
    suggestions.setAttribute("role", "listbox");
    app.append(suggestions);

    const homeGrid = element("section", "home-grid");
    homeGrid.setAttribute("aria-label", catalog("home.workspace_section"));
    const workspace = state.home.currentWorkspace;
    const absent = (key) => catalog(state.home.workspaceUnavailable ? "home.workspace_unavailable" : key);
    const workspaceCard = element("article", "surface workspace-card");
    const workspaceTop = element("div", "workspace-top");
    workspaceTop.append(element("p", "workspace-label", catalog("home.workspace_section")));
    workspaceTop.append(element("span", "small-pill", workspace ? `${catalog("home.workspace_id")} · ${workspace.workspaceId}` : absent("home.no_workspace")));
    workspaceCard.append(workspaceTop);
    if (workspace) {
      workspaceCard.append(element("h2", "workspace-title", workspace.title));
      const count = workspace.relatedObjectCount;
      workspaceCard.append(element("p", "workspace-meta", `${count} ${catalog("home.related_objects")}`));
      const bottom = element("div", "workspace-bottom");
      const open = element("button", "button button-primary", catalog("home.open_workspace"));
      open.type = "button";
      open.addEventListener("click", () => showAction(workspace.title, workspace.action, workspace.actionLabel));
      bottom.append(open);
      const badge = element("span", "availability host_preview", workspace.actionLabel);
      bottom.append(badge);
      workspaceCard.append(bottom);
    } else {
      workspaceCard.append(element("p", "workspace-meta", absent("home.no_workspace")));
    }
    homeGrid.append(workspaceCard);

    const continueCard = element("section", "surface continue-card");
    const continueTitle = element("div", "section-title");
    continueTitle.append(element("h2", "", catalog("home.continue_section")));
    continueTitle.append(element("span", "section-kicker", catalog("home.workspace_references")));
    continueCard.append(continueTitle);
    const continueList = element("div", "continue-list");
    for (const item of state.home.continuations) {
      const row = element("div", "continue-row");
      row.append(element("span", "mini-icon", item.title.slice(0, 1)));
      const copy = element("div", "continue-copy");
      copy.append(element("strong", "", item.title));
      copy.append(element("span", "", item.subtitle || item.actionLabel));
      row.append(copy);
      const action = element("button", "text-button", catalog("home.show_action"));
      action.type = "button";
      action.addEventListener("click", () => showAction(item.title, item.action, item.actionLabel));
      row.append(action);
      continueList.append(row);
    }
    if (!state.home.continuations.length) continueList.append(element("p", "workspace-meta", absent("home.no_continuations")));
    continueCard.append(continueList);
    homeGrid.append(continueCard);
    app.append(homeGrid);

    const section = element("section", "apps-section");
    const sectionTitle = element("div", "section-title");
    sectionTitle.append(element("h2", "", catalog("home.apps_section")));
    sectionTitle.append(element("span", "section-kicker", catalog("home.registry_label")));
    section.append(sectionTitle);
    if (state.home.appsIncomplete) section.append(element("p", "workspace-meta", catalog("home.apps_incomplete")));
    const appsGrid = element("div", "apps-grid");
    for (const item of state.home.apps) {
      const card = element("article", "app-card");
      const appIcon = element("span", "app-icon", item.iconGlyph);
      appIcon.style.backgroundColor = item.accentColor;
      appIcon.setAttribute("aria-hidden", "true");
      card.append(appIcon);
      const copy = element("div", "app-copy");
      copy.append(element("strong", "", item.title));
      copy.append(element("p", "", item.description));
      copy.append(element("span", `availability ${item.actionAvailability}`, item.actionLabel));
      card.append(copy);
      const launch = element("button", "app-launch", item.actionAvailability === "host_preview" ? catalog("search.open_preview") : item.actionLabel);
      launch.type = "button";
      launch.disabled = !["host_preview", "available"].includes(item.actionAvailability);
      launch.setAttribute("aria-label", `${item.title}: ${item.actionLabel}`);
      launch.addEventListener("click", () => {
        if (item.actionAvailability !== "host_preview") return;
        if (item.previewRoute) location.hash = item.previewRoute;
        else showAction(item.title, item.action, item.actionLabel);
      });
      card.append(launch);
      appsGrid.append(card);
    }
    if (state.home.apps.length) section.append(appsGrid);
    else section.append(emptyState(catalog("home.no_apps"), ""));
    app.append(section);

    app.append(renderQuestion(questionDraft));
    updateNavigation();
    if (state.query.trim()) runSearch(state.query, document.getElementById("home-search-results"));
  }

  function renderSearch() {
    app.replaceChildren();
    const heading = element("div", "page-heading");
    const titleBox = element("div");
    titleBox.append(element("p", "eyebrow", catalog("search.eyebrow")));
    titleBox.append(element("h1", "", catalog("search.title")));
    titleBox.append(element("p", "page-subtitle", catalog("search.keyboard_help")));
    heading.append(titleBox);
    app.append(heading);
    app.append(searchField("search-input", catalog("search.search_placeholder"), state.query));
    const toolbar = element("div", "search-toolbar");
    const categories = element("div", "category-list");
    categories.setAttribute("role", "tablist");
    categories.setAttribute("aria-label", catalog("search.category_list_label"));
    for (const [key, labelKey] of categoryKeys) {
      const chip = element("button", `category-chip${state.category === key ? " active" : ""}`, catalog(labelKey));
      chip.type = "button";
      chip.setAttribute("role", "tab");
      chip.setAttribute("aria-selected", String(state.category === key));
      chip.addEventListener("click", () => {
        state.category = key;
        state.selectedIndex = -1;
        for (const tab of categories.children) {
          tab.classList.toggle("active", tab === chip);
          tab.setAttribute("aria-selected", String(tab === chip));
        }
        renderResults(document.getElementById("results"));
      });
      categories.append(chip);
    }
    categories.id = "categories";
    toolbar.append(categories);
    const resultCount = element("span", "result-count");
    resultCount.id = "result-count";
    toolbar.append(resultCount);
    app.append(toolbar);
    const results = element("div", "results-list");
    results.id = "results";
    results.setAttribute("role", "listbox");
    app.append(results);
    const issues = element("div", "provider-issues");
    issues.id = "provider-issues";
    app.append(issues);
    updateNavigation();
    if (state.query.trim()) runSearch(state.query, results);
    else renderResults(results);
  }

  function cancelActiveSearch() {
    if (state.searchAbort) state.searchAbort.abort();
    if (state.activeRequestId !== null) {
      fetch(`/api/cancel?request_id=${state.activeRequestId}`, { method: "POST" }).catch(() => {});
    }
    state.searchAbort = null;
    state.activeRequestId = null;
  }

  function resetSearchResults() {
    state.results = [];
    state.providerIssues = [];
    state.selectedIndex = -1;
    state.searchStatus = null;
  }

  async function runSearch(query, target) {
    if (!target) return;
    if (state.page === "search") {
      const hash = searchHash(query.trim() ? query : "");
      if (location.hash !== hash) history.replaceState(history.state, "", hash);
    }
    if (!query.trim()) {
      resetSearchResults();
      state.query = "";
      renderResults(target);
      return;
    }
    cancelActiveSearch();
    // The preview server compares IDs across tabs. Use the time at submission
    // so a tab that has been open longer can still issue newer requests.
    const requestId = Math.max(state.requestId + 1, Date.now() * 1000);
    state.requestId = requestId;
    const abort = new AbortController();
    state.searchAbort = abort;
    state.activeRequestId = requestId;
    renderLoading(target);
    try {
      const params = new URLSearchParams({ q: query, locale: state.locale, request_id: String(requestId) });
      const response = await fetch(`/api/search?${params}`, { signal: abort.signal, cache: "no-store" });
      if (!response.ok) throw new Error("search_request_failed");
      const payload = await response.json();
      if (abort.signal.aborted || requestId !== state.activeRequestId) return;
      if (payload.requestId !== requestId) throw new Error("search_reply_uncorrelated");
      state.results = payload.results;
      state.providerIssues = payload.providerIssues;
      state.strings = payload.strings;
      state.selectedIndex = -1;
      state.searchStatus = null;
      renderResults(target);
    } catch (error) {
      if (abort.signal.aborted || requestId !== state.activeRequestId || error.name === "AbortError") return;
      state.searchStatus = "search.error";
      renderResults(target);
    } finally {
      if (state.activeRequestId === requestId) {
        state.searchAbort = null;
        state.activeRequestId = null;
      }
    }
  }

  function renderLoading(target) {
    resetSearchResults();
    state.searchStatus = "search.loading";
    renderResults(target);
  }

  function renderResults(target) {
    if (!target) return;
    const visible = state.category === "everything" ? state.results : state.results.filter((item) => item.category === state.category);
    target.replaceChildren();
    const input = document.getElementById(state.page === "home" ? "home-search-input" : "search-input");
    input?.setAttribute("aria-expanded", "false");
    input?.removeAttribute("aria-activedescendant");
    if (state.page === "search") {
      const count = document.getElementById("result-count");
      if (count) count.textContent = `${visible.length} ${catalog("search.result_count")}`;
    }
    const issueTarget = document.getElementById("provider-issues");
    if (issueTarget) {
      issueTarget.replaceChildren();
      const messages = (state.providerIssues || []).map((issue) => {
        const key = issue.kind === "timed_out" ? "search.provider_timeout" :
          issue.kind === "permission_denied" ? "search.provider_denied" : "search.provider_failed";
        return `${issue.providerId}: ${issue.message || catalog(key)}`;
      });
      if (messages.length) issueTarget.textContent = messages.join(" · ");
    }
    if (state.searchStatus) {
      target.append(emptyState(catalog(state.searchStatus), ""));
      return;
    }
    if (!state.query.trim()) {
      if (state.page === "search") target.append(emptyState(catalog("search.empty_prompt"), ""));
      return;
    }
    if (!visible.length) {
      target.append(emptyState(catalog("search.no_results"), ""));
      return;
    }
    visible.forEach((result, index) => target.append(resultCard(result, index)));
    input?.setAttribute("aria-expanded", "true");
    if (state.selectedIndex >= 0) {
      const selected = visible[state.selectedIndex];
      if (selected) input?.setAttribute("aria-activedescendant", `search-result-${selected.resultId}`);
    }
  }

  function emptyState(title, description) {
    const box = element("div", "empty-state");
    if (title) box.append(element("strong", "", title));
    if (description) box.append(element("p", "", description));
    return box;
  }

  function resultCard(result, index) {
    const card = element("article", `result-card${state.selectedIndex === index ? " selected" : ""}`);
    card.setAttribute("role", "option");
    card.setAttribute("aria-selected", String(state.selectedIndex === index));
    card.id = `search-result-${result.resultId}`;
    card.dataset.resultIndex = String(index);
    const symbol = result.category === "apps" ? "◈" : result.category === "workspaces" ? "⌂" : result.category === "activity" ? "◷" : result.category === "actions" ? "↗" : "▤";
    card.append(element("span", "result-symbol", symbol));
    const copy = element("div", "result-copy");
    const heading = element("div", "result-heading");
    heading.append(element("strong", "", result.title));
    heading.append(element("span", "category-label", result.categoryLabel));
    copy.append(heading);
    if (result.subtitle) copy.append(element("p", "result-subtitle", result.subtitle));
    const metadata = element("div", "result-meta");
    metadata.append(element("span", "", result.matchReasonLabel));
    metadata.append(element("span", "", result.isFixture ? catalog("search.source_fixture") : result.providerId));
    if (result.actionLabel) metadata.append(element("span", `availability ${result.actionAvailability}`, result.actionLabel));
    copy.append(metadata);
    card.append(copy);
    const action = element("button", "button button-quiet result-action", catalog("search.open_preview"));
    action.type = "button";
    action.dataset.actionIndex = String(index);
    action.addEventListener("click", () => showAction(result.title, result.action, result.actionLabel, result.preview));
    card.append(action);
    return card;
  }

  function visibleResults() {
    return state.category === "everything" ? state.results : state.results.filter((item) => item.category === state.category);
  }

  function moveSelection(delta) {
    const results = visibleResults();
    if (!results.length) return;
    state.selectedIndex = Math.max(0, Math.min(results.length - 1, state.selectedIndex + delta));
    const target = document.getElementById(state.page === "home" ? "home-search-results" : "results");
    if (target) renderResults(target);
    document.querySelector(`.result-card[data-result-index="${state.selectedIndex}"]`)?.scrollIntoView({ block: "nearest" });
  }

  function activateSelectedResult() {
    const result = visibleResults()[state.selectedIndex];
    if (result) showAction(result.title, result.action, result.actionLabel, result.preview);
  }

  function showAction(title, action, availability, preview = "") {
    state.returnFocus = document.activeElement;
    document.getElementById("dialog-eyebrow").textContent = availability || catalog("search.preview_action_notice");
    document.getElementById("dialog-title").textContent = title;
    document.getElementById("dialog-description").textContent = catalog("search.preview_action_notice");
    document.getElementById("dialog-action").textContent = JSON.stringify({ action, preview: preview || undefined }, null, 2);
    dialog.showModal();
    document.getElementById("dialog-done").focus();
  }

  function closeDialog() {
    dialog.close();
    state.returnFocus?.focus?.();
  }

  function notify(message) {
    toast.textContent = message;
    toast.classList.add("visible");
    window.clearTimeout(notify.timeout);
    notify.timeout = window.setTimeout(() => toast.classList.remove("visible"), 2200);
  }

  const loadHome = createLatestHomeLoader(
    async (locale = state.locale) => {
      const response = await fetch(`/api/home?locale=${encodeURIComponent(locale)}`, { cache: "no-store" });
      if (!response.ok) throw new Error("home_request_failed");
      return response.json();
    },
    (payload) => {
      state.locale = payload.locale;
      state.home = payload;
      state.strings = payload.strings;
      document.documentElement.lang = payload.locale;
      banner.textContent = catalog("home.preview_notice");
      localeSelect.value = payload.locale;
    },
  );

  function render(questionDraft) {
    window.clearTimeout(state.debounce);
    cancelQuestion();
    cancelQuestion = () => {};
    if (!questionDraft) questionPhase = null;
    if (!state.home) return;
    if (dialog.open) closeDialog();
    banner.textContent = catalog("home.preview_notice");
    if (state.page === "search") renderSearch();
    else renderHome(questionDraft);
  }

  async function loadInitialHome() {
    try {
      if (!await loadHome()) return;
      applyStaticLocalization();
      render();
    } catch {
      app.replaceChildren(emptyState(catalog("home.load_error"), catalog("home.load_error_help")));
      banner.textContent = catalog("home.local_preview_only");
    }
  }

  async function refreshLocale() {
    try {
      if (!await loadHome(localeSelect.value)) return;
      applyStaticLocalization();
      render({
        question: document.getElementById("ask-question")?.value,
        scenario: document.getElementById("ask-scenario")?.value,
      });
    } catch {
      localeSelect.value = state.locale;
      notify(catalog("ui.language_load_error"));
      // A failed language request can supersede the initial Home load.
      if (!state.home) await loadInitialHome();
    }
  }

  localeSelect.addEventListener("change", refreshLocale);
  document.getElementById("dialog-close").addEventListener("click", closeDialog);
  document.getElementById("dialog-done").addEventListener("click", closeDialog);
  dialog.addEventListener("click", (event) => {
    if (event.target === dialog) closeDialog();
  });
  window.addEventListener("pagehide", () => cancelQuestion());
  window.addEventListener("hashchange", () => {
    const search = searchQueryFromHash();
    const page = search === null ? "home" : "search";
    const query = search ?? state.query;
    const pageChanged = page !== state.page;
    if (!pageChanged && query === state.query) return;
    window.clearTimeout(state.debounce);
    cancelActiveSearch();
    state.page = page;
    state.query = query;
    state.category = "everything";
    resetSearchResults();
    render();
    if (pageChanged) focusSearchField();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && dialog.open) closeDialog();
  });

  loadInitialHome();
})();
