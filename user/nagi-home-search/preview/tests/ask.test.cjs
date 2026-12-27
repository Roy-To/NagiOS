const assert = require("node:assert/strict");
const test = require("node:test");
const { bindQuestionKeys, createFakeQuestion } = require("../ask.js");

function fixture() {
  const pending = [];
  const updates = [];
  const question = createFakeQuestion((event) => updates.push(event), (callback) => pending.push(callback));
  return { question, updates, advance: () => pending.shift()() };
}

test("questions show loading and generation before a correlated answer", () => {
  const { question, updates, advance } = fixture();
  assert.equal(question.ask("  ", "answer"), false);
  assert.equal(question.ask("あ".repeat(342), "answer"), false);
  assert.equal(question.ask("今日の予定は？", "answer"), true);
  assert.equal(question.ask("second", "answer"), false);
  assert.deepEqual(updates, [{ id: 1, phase: "loading" }]);
  advance();
  advance();
  assert.deepEqual(updates, [
    { id: 1, phase: "loading" },
    { id: 1, phase: "generating" },
    { id: 1, phase: "answer" },
  ]);
});

test("no model, low memory, and failure stay separate", () => {
  for (const phase of ["unavailable", "insufficient", "failed"]) {
    const { question, updates, advance } = fixture();
    question.ask("Question", phase);
    advance();
    assert.equal(updates.at(-1).phase, phase);
  }
});

test("cancel stops the current request and ignores its late answer", () => {
  const { question, updates, advance } = fixture();
  question.ask("First", "answer");
  advance();
  assert.equal(question.cancel(), true);
  assert.equal(question.cancel(), false);
  question.ask("Second", "insufficient");
  advance();
  assert.deepEqual(updates.at(-1), { id: 2, phase: "loading" });
  advance();
  assert.deepEqual(updates.at(-1), { id: 2, phase: "insufficient" });
  assert.equal(updates.filter((event) => event.id === 1).at(-1).phase, "stopped");
});

test("leaving during loading stops the request before any generation", () => {
  const { question, updates, advance } = fixture();
  assert.equal(question.ask("First", "answer"), true);
  assert.equal(question.cancel(), true);
  advance();
  assert.deepEqual(updates, [
    { id: 1, phase: "loading" },
    { id: 1, phase: "stopped" },
  ]);
  assert.equal(question.ask("After return", "answer"), true);
  advance();
  advance();
  assert.deepEqual(updates.slice(2), [
    { id: 2, phase: "loading" },
    { id: 2, phase: "generating" },
    { id: 2, phase: "answer" },
  ]);
});


test("question keyboard input keeps IME, multiline, and repeat from submitting", () => {
  const field = {};
  const send = {};
  let keydown;
  let submissions = 0;
  let cancelled = 0;
  const form = {
    addEventListener(type, handler) {
      assert.equal(type, "keydown");
      keydown = handler;
    },
    requestSubmit() { submissions += 1; },
  };
  bindQuestionKeys(form, field, send, () => ++cancelled === 1);

  function press(target, key, options = {}) {
    let prevented = false;
    keydown({ target, key, ...options, preventDefault() { prevented = true; } });
    return prevented;
  }

  assert.equal(press(field, "Enter", { isComposing: true }), false);
  assert.equal(press(field, "Enter", { keyCode: 229 }), false);
  assert.equal(press(field, "Enter", { shiftKey: true }), false);
  for (const modifier of ["ctrlKey", "altKey", "metaKey"]) {
    assert.equal(press(field, "Enter", { [modifier]: true }), false);
  }
  assert.equal(press(field, "Enter", { repeat: true }), true);
  assert.equal(press(send, "Enter", { repeat: true }), true);
  assert.equal(press(send, "Enter"), false);
  assert.equal(submissions, 0);
  assert.equal(press(field, "Enter"), true);
  assert.equal(submissions, 1);

  assert.equal(press(field, "Escape", { isComposing: true }), false);
  assert.equal(press(field, "Escape", { repeat: true }), false);
  for (const modifier of ["shiftKey", "ctrlKey", "altKey", "metaKey"]) {
    assert.equal(press(field, "Escape", { [modifier]: true }), false);
  }
  assert.equal(cancelled, 0);
  assert.equal(press(field, "Escape"), true);
  assert.equal(press(field, "Escape"), false);
  assert.equal(cancelled, 2);
});
