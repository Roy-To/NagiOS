"use strict";

// The preview has a deterministic local provider and sends no question over HTTP.
function createFakeQuestion(onUpdate, schedule = (callback) => setTimeout(callback, 650)) {
  let nextId = 0;
  let activeId = null;

  function finish(id, phase) {
    if (activeId !== id) return;
    activeId = null;
    onUpdate({ id, phase });
  }

  return {
    ask(text, outcome) {
      const question = text.trim();
      if (activeId !== null || !question || new TextEncoder().encode(question).length > 1024) {
        return false;
      }
      if (!["answer", "unavailable", "insufficient", "failed"].includes(outcome)) return false;
      const id = ++nextId;
      activeId = id;
      onUpdate({ id, phase: "loading" });
      schedule(() => {
        if (activeId !== id) return;
        if (outcome === "answer") {
          onUpdate({ id, phase: "generating" });
          schedule(() => finish(id, "answer"));
        } else {
          finish(id, outcome);
        }
      });
      return true;
    },
    cancel() {
      if (activeId === null) return false;
      finish(activeId, "stopped");
      return true;
    },
  };
}

if (typeof module !== "undefined") module.exports = { createFakeQuestion };
