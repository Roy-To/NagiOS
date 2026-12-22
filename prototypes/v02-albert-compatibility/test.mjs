import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";
import { responseFor, SLOW_NAVIGATION_MS } from "./server.mjs";

const page = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const scriptOpen = page.indexOf("<script>");
const scriptClose = page.indexOf("</script>", scriptOpen + "<script>".length);
assert.notEqual(scriptOpen, -1, "fixture must have one canonical script start tag");
assert.notEqual(scriptClose, -1, "fixture must have one canonical script end tag");
assert.equal(page.indexOf("<script", scriptOpen + 1), -1, "fixture must have one script");
const script = page.slice(scriptOpen + "<script>".length, scriptClose);
const expected = "日本語入力";

function fixture(storage = new Map(), navigation = "navigate") {
  const listeners = new Map();
  const phrase = {
    value: "",
    addEventListener: (name, handler) => listeners.set(name, handler)
  };
  const result = {};
  const form = { addEventListener: phrase.addEventListener };
  const main = {};
  const elements = { "#phrase": phrase, "#result": result, form, main };
  runInNewContext(script, {
    document: { querySelector: selector => elements[selector] },
    getComputedStyle: () => ({ display: "grid" }),
    performance: { getEntriesByType: () => [{ type: navigation }] },
    sessionStorage: {
      getItem: key => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, value),
      removeItem: key => storage.delete(key)
    },
    window: { isSecureContext: true }
  });
  const emit = (name, event = {}) => listeners.get(name)?.(event);
  return {
    emit,
    storage,
    edit(value) {
      phrase.value = value;
      emit("input");
    },
    commit(value) {
      emit("compositionstart");
      phrase.value = value;
      emit("compositionend", { data: value });
    },
    submit() {
      emit("submit", { preventDefault() {} });
    },
    read: () => JSON.parse(result.textContent)
  };
}

test("the submitted IME input restores once on a same-tab reload", () => {
  const view = fixture();
  view.commit(expected);
  view.submit();
  assert.equal(view.read().imeCommitMatched, true);
  assert.equal(fixture(view.storage, "reload").read().restoredAfterReload, true);
  assert.equal(fixture(view.storage, "reload").read().restoredAfterReload, false);
});

test("reloading a separate profile leaves the original tab receipt intact", () => {
  const original = fixture();
  original.commit(expected);
  original.submit();

  const separate = fixture();
  assert.equal(fixture(separate.storage, "reload").read().restoredAfterReload, false);
  assert.equal(fixture(original.storage, "reload").read().restoredAfterReload, true);
});

test("editing after submission clears the receipt and requires a new IME commit", () => {
  const view = fixture();
  view.commit(expected);
  view.submit();
  view.edit("");
  assert.equal(view.read().submitted, false);
  assert.equal(fixture(view.storage, "reload").read().restoredAfterReload, false);

  view.edit(expected);
  view.submit();
  assert.equal(view.read().imeCommitMatched, false);

  view.commit(expected);
  view.submit();
  assert.equal(view.read().imeCommitMatched, true);
  assert.equal(fixture(view.storage, "reload").read().restoredAfterReload, true);
});

test("operation data carries three visible in-page find targets", () => {
  const response = responseFor("/operations.html");
  const html = response.body.toString("utf8");

  assert.equal(response.status, 200);
  assert.equal((html.match(/>検索対象</g) ?? []).length, 3);
  assert.equal((html.match(/data-find-target/g) ?? []).length, 3);
  assert.match(html, /data-operation="load-stop"/);
  assert.match(html, /data-operation="load-failure-notification"/);
});

test("slow navigation stays pending until its stop-test result marker", () => {
  const slow = responseFor("/slow-navigation.html");
  const normal = responseFor("/index.html");

  assert.equal(slow.status, 200);
  assert.equal(slow.delayMs, SLOW_NAVIGATION_MS);
  assert.match(slow.body.toString("utf8"), /data-slow-navigation-result/);
  assert.equal(normal.status, 200);
  assert.equal(normal.delayMs, 0);
});

test("the failure route is a real 404 distinct from a normal fixture page", () => {
  const missing = responseFor("/missing.html");
  const normal = responseFor("/operations.html");

  assert.equal(missing.status, 404);
  assert.match(missing.body.toString("utf8"), /data-fixture-missing/);
  assert.equal(normal.status, 200);
});
