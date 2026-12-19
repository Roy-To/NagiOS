import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const page = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const script = page.match(/<script>([\s\S]*?)<\/script>/)[1];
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
