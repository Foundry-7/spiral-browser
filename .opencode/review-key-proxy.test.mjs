// Run: node --test .opencode/review-key-proxy.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  buildOpenCodeConfig,
  createReviewKeyProxy,
  isAuthorizedBearer,
  normalizeAllowedModels,
  parseRequestBudget,
} from "./review-key-proxy.mjs";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const scriptPath = join(repoRoot, ".opencode", "review-key-proxy.mjs");

function listen(server) {
  return new Promise((resolveListen, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => resolveListen(server.address().port));
  });
}

function close(server) {
  return new Promise((resolveClose) => server.close(() => resolveClose()));
}

function startUpstream(respond = (req, res) => {
  const body = JSON.stringify({ ok: true });
  res.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(body) });
  res.end(body);
}) {
  const calls = [];
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      calls.push({ method: req.method, url: req.url, headers: req.headers, body });
      respond(req, res, body);
    });
  });
  return { server, calls };
}

function startProxy(options) {
  const proxy = createReviewKeyProxy(options);
  return listen(proxy.server).then((port) => ({ ...proxy, port, baseURL: `http://127.0.0.1:${port}/api/v1` }));
}

function chat(proxy, { token = proxy.token, model = "model-a", path = "/api/v1/chat/completions", method = "POST", body } = {}) {
  const headers = { "content-type": "application/json" };
  if (token !== null) headers.authorization = `Bearer ${token}`;
  const payload = body === undefined ? JSON.stringify({ model, messages: [{ role: "user", content: "hi" }] }) : body;
  return fetch(`${proxy.baseURL.replace(/\/api\/v1$/, "")}${path}`, {
    method,
    headers,
    body: method === "POST" ? payload : undefined,
  });
}

function chatWithDelayedBody(proxy, body, delayMs) {
  return new Promise((resolveResponse, reject) => {
    const req = http.request(
      {
        host: "127.0.0.1",
        port: proxy.port,
        path: "/api/v1/chat/completions",
        method: "POST",
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(body),
          authorization: `Bearer ${proxy.token}`,
        },
      },
      (res) => {
        const chunks = [];
        res.on("data", (chunk) => chunks.push(chunk));
        res.on("end", () =>
          resolveResponse({ status: res.statusCode, body: Buffer.concat(chunks).toString("utf8") }),
        );
      },
    );
    req.on("error", reject);
    req.flushHeaders();
    setTimeout(() => req.end(body), delayMs);
  });
}

test("a valid token and allowlisted model are forwarded with the real key", async () => {
  const upstream = startUpstream();
  const upstreamPort = await listen(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["openrouter/model-a"],
    maxRequests: 3,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    const response = await chat(proxy);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { ok: true });
    assert.equal(proxy.stats.forwarded, 1);
    assert.equal(proxy.stats.rejected, 0);
    assert.equal(upstream.calls.length, 1);
    assert.equal(upstream.calls[0].method, "POST");
    assert.equal(upstream.calls[0].url, "/api/v1/chat/completions");
    assert.equal(upstream.calls[0].headers.authorization, "Bearer real-openrouter-key");
    assert.equal(JSON.parse(upstream.calls[0].body).model, "model-a");
  } finally {
    await close(proxy.server);
    await close(upstream.server);
  }
});

test("bad credentials, paths, methods, bodies and models never reach upstream", async () => {
  const upstream = startUpstream();
  const upstreamPort = await listen(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["model-a"],
    maxRequests: 10,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    assert.equal((await chat(proxy, { token: null })).status, 401);
    assert.equal((await chat(proxy, { token: "wrong-token" })).status, 401);
    assert.equal((await chat(proxy, { path: "/api/v1/models", method: "GET" })).status, 404);
    assert.equal((await chat(proxy, { path: "/api/v1/chat/completions", method: "GET" })).status, 405);
    assert.equal((await chat(proxy, { body: "not json" })).status, 400);
    assert.equal((await chat(proxy, { model: "model-b" })).status, 403);
    assert.equal((await chat(proxy, { body: JSON.stringify({ messages: [] }) })).status, 403);
    assert.equal(proxy.stats.forwarded, 0);
    assert.equal(proxy.stats.rejected, 7);
    assert.equal(upstream.calls.length, 0);
  } finally {
    await close(proxy.server);
    await close(upstream.server);
  }
});

test("the request budget refuses new requests after its limit", async () => {
  const upstream = startUpstream();
  const upstreamPort = await listen(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["model-a"],
    maxRequests: 2,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    assert.equal((await chat(proxy)).status, 200);
    assert.equal((await chat(proxy)).status, 200);
    assert.equal((await chat(proxy)).status, 429);
    assert.equal(proxy.stats.forwarded, 2);
    assert.equal(proxy.stats.rejected, 1);
    assert.equal(upstream.calls.length, 2);
  } finally {
    await close(proxy.server);
    await close(upstream.server);
  }
});

test("concurrent requests with bodies in flight cannot exceed the request budget", async () => {
  const upstream = startUpstream();
  const upstreamPort = await listen(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["model-a"],
    maxRequests: 2,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    const payload = JSON.stringify({ model: "model-a", messages: [{ role: "user", content: "hi" }] });
    const responses = await Promise.all(
      Array.from({ length: 8 }, () => chatWithDelayedBody(proxy, payload, 100)),
    );
    assert.deepEqual(
      responses.map((response) => response.status).sort((a, b) => a - b),
      [200, 200, 429, 429, 429, 429, 429, 429],
    );
    assert.equal(proxy.stats.forwarded, 2);
    assert.equal(proxy.stats.rejected, 6);
    assert.equal(upstream.calls.length, 2);
  } finally {
    await close(proxy.server);
    await close(upstream.server);
  }
});

test("a rejected model does not spend budget", async () => {
  const upstream = startUpstream();
  const upstreamPort = await listen(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["model-a"],
    maxRequests: 1,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    assert.equal((await chat(proxy, { model: "model-b" })).status, 403);
    assert.equal((await chat(proxy)).status, 200);
    assert.equal(proxy.stats.forwarded, 1);
    assert.equal(upstream.calls.length, 1);
  } finally {
    await close(proxy.server);
    await close(upstream.server);
  }
});

test("an upstream failure surfaces as a bad gateway", async () => {
  const upstream = { server: http.createServer() };
  const upstreamPort = await listen(upstream.server);
  await close(upstream.server);
  const proxy = await startProxy({
    apiKey: "real-openrouter-key",
    token: "run-token",
    allowedModels: ["model-a"],
    maxRequests: 1,
    upstreamUrl: `http://127.0.0.1:${upstreamPort}/api/v1/chat/completions`,
  });
  try {
    assert.equal((await chat(proxy)).status, 502);
    assert.equal(proxy.stats.forwarded, 1);
  } finally {
    await close(proxy.server);
  }
});

test("bearer tokens are compared exactly and case-insensitively on the scheme", () => {
  assert.equal(isAuthorizedBearer("Bearer run-token", "run-token"), true);
  assert.equal(isAuthorizedBearer("bearer run-token", "run-token"), true);
  assert.equal(isAuthorizedBearer("Bearer other-token", "run-token"), false);
  assert.equal(isAuthorizedBearer("run-token", "run-token"), false);
  assert.equal(isAuthorizedBearer(undefined, "run-token"), false);
  assert.equal(isAuthorizedBearer("Bearer ", "run-token"), false);
  assert.equal(isAuthorizedBearer("Bearer run-token", ""), false);
});

test("allowlist and budget parsing normalise input and reject bad values", () => {
  assert.deepEqual([...normalizeAllowedModels(["openrouter/model-a", " model-b ", "", null, "model-a"])], [
    "model-a",
    "model-b",
  ]);
  assert.deepEqual([...normalizeAllowedModels("openrouter/model-c")], ["model-c"]);
  assert.equal(normalizeAllowedModels([undefined, "  "]).size, 0);
  assert.equal(parseRequestBudget(undefined), 80);
  assert.equal(parseRequestBudget(""), 80);
  assert.equal(parseRequestBudget("12"), 12);
  assert.equal(parseRequestBudget(3), 3);
  for (const bad of ["0", "-1", "1.5", "many"]) {
    assert.throws(() => parseRequestBudget(bad), /positive integer/);
  }
  assert.throws(() => createReviewKeyProxy({ apiKey: "", allowedModels: ["model-a"] }), /API key/);
  assert.throws(() => createReviewKeyProxy({ apiKey: "key", allowedModels: [] }), /allowed model/);
});

test("the opencode config points at the loopback proxy with the token placeholder", () => {
  assert.deepEqual(buildOpenCodeConfig("http://127.0.0.1:4321/api/v1"), {
    provider: {
      openrouter: {
        options: {
          baseURL: "http://127.0.0.1:4321/api/v1",
          apiKey: "{env:REVIEW_PROXY_TOKEN}",
        },
      },
    },
  });
});

test("the proxy script writes only the run token and proxy config to GITHUB_ENV", async () => {
  const scratch = mkdtempSync(join(repoRoot, ".opencode", "review-key-proxy-test-"));
  const envFile = join(scratch, "github-env");
  const readyFile = join(scratch, "ready");
  const child = spawn(process.execPath, [scriptPath], {
    cwd: repoRoot,
    env: {
      PATH: process.env.PATH,
      OPENROUTER_API_KEY: "super-secret-openrouter-key",
      REVIEW_MODEL: "openrouter/model-a",
      REVIEW_FALLBACK_MODEL: "openrouter/model-b",
      REVIEW_PROXY_MAX_REQUESTS: "3",
      GITHUB_ENV: envFile,
      REVIEW_PROXY_READY_FILE: readyFile,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr += chunk));
  try {
    const deadline = Date.now() + 5000;
    while (!existsSync(readyFile)) {
      if (child.exitCode !== null) throw new Error(`proxy exited early (${child.exitCode}): ${stderr}`);
      if (Date.now() > deadline) throw new Error(`proxy did not become ready: ${stderr}`);
      await new Promise((resolveWait) => setTimeout(resolveWait, 50));
    }
    const envText = readFileSync(envFile, "utf8");
    assert.ok(!envText.includes("super-secret-openrouter-key"));
    const lines = Object.fromEntries(
      envText
        .trim()
        .split("\n")
        .map((line) => {
          const index = line.indexOf("=");
          return [line.slice(0, index), line.slice(index + 1)];
        }),
    );
    assert.match(lines.REVIEW_PROXY_TOKEN, /^[0-9a-f]{64}$/);
    const config = JSON.parse(lines.OPENCODE_CONFIG_CONTENT);
    const options = config.provider.openrouter.options;
    assert.match(options.baseURL, /^http:\/\/127\.0\.0\.1:\d+\/api\/v1$/);
    assert.equal(options.apiKey, "{env:REVIEW_PROXY_TOKEN}");
    assert.ok(!lines.OPENCODE_CONFIG_CONTENT.includes(lines.REVIEW_PROXY_TOKEN));
    assert.equal(options.baseURL, readFileSync(readyFile, "utf8").trim());
    const origin = options.baseURL.replace(/\/api\/v1$/, "");
    const unauthorised = await fetch(`${origin}/api/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: "Bearer wrong-token" },
      body: JSON.stringify({ model: "model-a" }),
    });
    assert.equal(unauthorised.status, 401);
    const wrongPath = await fetch(`${origin}/api/v1/models`, {
      method: "GET",
      headers: { authorization: `Bearer ${lines.REVIEW_PROXY_TOKEN}` },
    });
    assert.equal(wrongPath.status, 404);
  } finally {
    child.kill("SIGTERM");
    await new Promise((resolveExit) => {
      if (child.exitCode !== null) return resolveExit();
      const timer = setTimeout(() => {
        child.kill("SIGKILL");
        resolveExit();
      }, 3000);
      child.once("exit", () => {
        clearTimeout(timer);
        resolveExit();
      });
    });
    rmSync(scratch, { recursive: true, force: true });
  }
});
