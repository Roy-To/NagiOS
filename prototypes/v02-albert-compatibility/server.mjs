import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";

const directory = new URL("./", import.meta.url);

export const SLOW_NAVIGATION_MS = 30_000;

function html(status, value, delayMs = 0) {
  return {
    status,
    contentType: "text/html; charset=utf-8",
    body: Buffer.isBuffer(value) ? value : Buffer.from(value, "utf8"),
    delayMs
  };
}

export function responseFor(target) {
  let pathname;
  try {
    pathname = new URL(target, "http://127.0.0.1").pathname;
  } catch {
    return html(400, "<main data-fixture-bad-request>Bad fixture request</main>");
  }

  switch (pathname) {
    case "/":
    case "/index.html":
      return html(200, readFileSync(new URL("index.html", directory)));
    case "/operations.html":
      return html(200, readFileSync(new URL("operations.html", directory)));
    case "/slow-navigation.html":
      return html(
        200,
        "<!doctype html><meta charset=\"utf-8\"><main data-slow-navigation-result>Delayed navigation completed</main>",
        SLOW_NAVIGATION_MS
      );
    case "/missing.html":
      return html(
        404,
        "<!doctype html><meta charset=\"utf-8\"><main data-fixture-missing>Fixture response: 404</main>"
      );
    default:
      return html(
        404,
        "<!doctype html><meta charset=\"utf-8\"><main data-fixture-missing>Fixture response: 404</main>"
      );
  }
}

function send(res, response) {
  let timer;
  const write = () => {
    if (res.destroyed) return;
    res.writeHead(response.status, {
      "Content-Type": response.contentType,
      "Content-Length": response.body.length,
      "Cache-Control": "no-store"
    });
    res.end(response.body);
  };
  if (response.delayMs > 0) {
    timer = setTimeout(write, response.delayMs);
    res.once("close", () => clearTimeout(timer));
  } else {
    write();
  }
}

const invokedDirectly = process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href;
if (invokedDirectly) {
  const server = createServer((request, res) => {
    send(res, responseFor(request.url ?? "/"));
  });
  server.listen(8765, "127.0.0.1", () => {
    console.log("Albert compatibility fixture: http://127.0.0.1:8765/index.html");
  });
}
