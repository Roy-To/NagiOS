import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";

const previewUrl = "http://127.0.0.1:4173/";
const browserPath = process.argv[2];
assert.ok(browserPath, "Pass the path to a local Chrome or Chromium executable.");

async function waitFor(check, description) {
  const deadline = performance.now() + 15_000;
  while (performance.now() < deadline) {
    const result = await check();
    if (result) return result;
    await delay(30);
  }
  assert.fail(description);
}

async function stopBrowser(browser, exited) {
  const exitWithin = (milliseconds) => Promise.race([
    exited.then(() => true),
    delay(milliseconds, false, { ref: false }),
  ]);
  browser.kill();
  if (await exitWithin(2000)) return;

  browser.kill("SIGKILL");
  if (await exitWithin(5000)) return;

  browser.unref();
  assert.fail("The preview browser did not exit after SIGKILL.");
}

async function openBrowser(t) {
  const profile = await mkdtemp(join(tmpdir(), "nagi-home-preview-"));
  const browser = spawn(browserPath, [
    "--headless=new",
    "--disable-background-networking",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
    "--remote-debugging-port=0",
    "--no-first-run",
    "--user-data-dir=" + profile,
    "about:blank",
  ], { stdio: "ignore" });
  const exited = new Promise((resolve) => {
    browser.once("exit", resolve);
    browser.once("error", resolve);
  });
  let socket;
  t.after(async () => {
    socket?.close();
    await stopBrowser(browser, exited);
    await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  });

  const port = await waitFor(async () => {
    const address = await readFile(join(profile, "DevToolsActivePort"), "utf8").catch(() => "");
    return address.split("\n")[0];
  }, "The browser did not expose a local test connection.");
  const pages = await (await fetch("http://127.0.0.1:" + port + "/json/list")).json();
  const page = pages.find((target) => target.type === "page");
  socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });

  let sequence = 0;
  const pending = new Map();
  socket.addEventListener("close", () => {
    for (const command of pending.values()) command.reject(new Error("Browser disconnected."));
    pending.clear();
  });
  socket.addEventListener("message", ({ data }) => {
    const { id, result, error } = JSON.parse(data);
    const command = pending.get(id);
    if (!command) return;
    pending.delete(id);
    if (error) command.reject(new Error(error.message));
    else command.resolve(result);
  });
  function send(method, params) {
    const id = ++sequence;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      socket.send(JSON.stringify({ id, method, params }));
    });
  }
  const evaluate = async (expression) => {
    const response = await send("Runtime.evaluate", { expression, returnByValue: true });
    if (response.exceptionDetails) throw new Error(response.exceptionDetails.text);
    return response.result.value;
  };
  return { evaluate, send };
}

test("Compact Home and Search layout in a browser", { timeout: 45_000 }, async (t) => {
  for (const asset of ["index.html", "app.css", "ask.js", "app.js"]) {
    const response = await fetch(new URL(asset, previewUrl), { signal: AbortSignal.timeout(5000) });
    assert.ok(response.ok, `Start the local home-search-preview server before testing ${asset}.`);
    const expected = await readFile(new URL("../" + asset, import.meta.url));
    const installed = Buffer.from(await response.arrayBuffer());
    assert.ok(installed.equals(expected), `The running preview serves a different ${asset}. Rebuild and restart it from this checkout.`);
  }
  const viewport = { width: 320, height: 650, deviceScaleFactor: 1, mobile: true };
  await t.test("Home keeps the question field, workspace and installed app labels inside their cards", async (t) => {
    const { evaluate, send } = await openBrowser(t);
    await send("Emulation.setDeviceMetricsOverride", viewport);
    await send("Page.navigate", { url: previewUrl });
    const observations = [];
    for (const locale of ["en-US", "ja-JP"]) {
      if (locale === "ja-JP") {
        await evaluate(`(() => {
          const control = document.getElementById("locale-select");
          control.value = "ja-JP";
          control.dispatchEvent(new Event("change"));
        })()`);
      }
      await waitFor(() => evaluate(`document.documentElement.lang === ${JSON.stringify(locale)} &&
        Boolean(document.querySelector(".workspace-title") && document.querySelector(".app-copy strong"))`), "Home fixture did not render.");
      await evaluate(`(() => {
        document.querySelector(".workspace-title").textContent = "Workspace_".repeat(10);
        document.querySelector(".app-copy strong").textContent = "Editor_".repeat(12);
        document.querySelector(".app-copy p").textContent = "Description_".repeat(12);
      })()`);
      observations.push(await evaluate(`(() => {
        const sizes = (selector) => {
          const node = document.querySelector(selector);
          return { text: node.scrollWidth, box: node.clientWidth };
        };
        return {
          locale: document.documentElement.lang,
          viewport: sizes("html"),
          workspace: sizes(".workspace-title"),
          appTitle: sizes(".app-copy strong"),
          appDescription: sizes(".app-copy p"),
          question: {
            text: document.querySelector(".ask-field").getBoundingClientRect().right,
            box: document.querySelector(".ask-panel").getBoundingClientRect().right,
          },
        };
      })()`));
    }
    for (const { locale, ...checks } of observations) {
      for (const [element, size] of Object.entries(checks)) {
        assert.ok(size.text <= size.box, `${locale} ${element}: ${JSON.stringify(size)}`);
      }
    }
  });

  await t.test("Search keeps long result titles, provider messages and action dialog titles inside their boxes", async (t) => {
    const { evaluate, send } = await openBrowser(t);
    await send("Emulation.setDeviceMetricsOverride", viewport);
    await send("Page.navigate", { url: previewUrl });
    await waitFor(() => evaluate('Boolean(document.getElementById("home-search-input"))'), "Preview did not start.");
    await evaluate(`(() => {
      document.getElementById("app").insertAdjacentHTML("afterbegin",
        '<div id="layout-results" class="results-list"><article class="result-card">' +
        '<span class="result-symbol">F</span><div class="result-copy"><div class="result-heading">' +
        '<strong></strong><span class="category-label">Files</span></div></div>' +
        '<button class="button button-quiet result-action">Open</button></article></div><div id="provider-issues" class="provider-issues"></div>');
      document.querySelector("#layout-results .result-heading strong").textContent = "Journal_".repeat(12);
      document.getElementById("provider-issues").textContent = "synthetic".repeat(18);
    })()`);
    const boxes = await evaluate(`(() => {
      const copy = document.querySelector("#layout-results .result-copy");
      const title = copy.querySelector("strong");
      const issues = document.getElementById("provider-issues");
      return {
        resultTitle: { text: title.getBoundingClientRect().right, box: copy.getBoundingClientRect().right },
        providerMessage: { text: issues.scrollWidth, box: issues.clientWidth },
      };
    })()`);
    await evaluate(`(() => {
      document.getElementById("dialog-title").textContent = "Journal_".repeat(12);
      document.getElementById("action-dialog").showModal();
    })()`);
    boxes.dialogTitle = await evaluate(`(() => {
      const title = document.getElementById("dialog-title");
      return { text: title.scrollWidth, box: title.clientWidth };
    })()`);
    for (const [element, size] of Object.entries(boxes)) {
      assert.ok(size.text <= size.box, `${element}: ${JSON.stringify(size)}`);
    }
  });
});
