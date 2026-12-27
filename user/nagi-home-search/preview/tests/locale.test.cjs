const assert = require("node:assert/strict");
const test = require("node:test");
const { createLatestHomeLoader } = require("../app.js");

function fixture() {
  const pending = new Map();
  const applied = [];
  const load = createLatestHomeLoader(
    (locale) => new Promise((resolve, reject) => pending.set(locale, { resolve, reject })),
    (payload) => applied.push(payload.locale),
  );
  return { pending, applied, load };
}

test("a late earlier locale leaves the latest loaded locale applied", async () => {
  const { pending, applied, load } = fixture();
  const older = load("ja-JP");
  const current = load("en-US");
  pending.get("en-US").resolve({ locale: "en-US" });
  assert.equal(await current, true);
  pending.get("ja-JP").resolve({ locale: "ja-JP" });
  assert.equal(await older, false);
  assert.deepEqual(applied, ["en-US"]);
});

test("an obsolete locale failure is ignored and the current failure is returned", async () => {
  const { pending, applied, load } = fixture();
  const older = load("ja-JP");
  const current = load("en-US");
  const failure = assert.rejects(current, /current locale failed/);
  pending.get("ja-JP").reject(new Error("obsolete locale failed"));
  assert.equal(await older, false);
  pending.get("en-US").reject(new Error("current locale failed"));
  await failure;
  assert.deepEqual(applied, []);
});
