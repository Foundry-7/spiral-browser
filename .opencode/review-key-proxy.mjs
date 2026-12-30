// Loopback OpenRouter proxy for the review bot (M3-23, ADR 0029).
// The OpenRouter key stays in this process; the opencode process
// receives only a throwaway per-run bearer token, a loopback base URL
// and an allowlisted set of routed models. See ADR 0029.

import http from "node:http";
import https from "node:https";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { appendFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const OPENROUTER_CHAT_URL = "https://openrouter.ai/api/v1/chat/completions";
const CHAT_PATH = "/api/v1/chat/completions";
const DEFAULT_MAX_REQUESTS = 80;
const MAX_BODY_BYTES = 64 * 1024 * 1024;
const HOP_BY_HOP = new Set([
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

export function normalizeAllowedModels(values) {
  const list = typeof values === "string" ? [values] : values ?? [];
  const models = new Set();
  for (const value of list) {
    if (typeof value !== "string") continue;
    const trimmed = value.trim().replace(/^openrouter\//, "");
    if (trimmed !== "") models.add(trimmed);
  }
  return models;
}

export function parseRequestBudget(value, fallback = DEFAULT_MAX_REQUESTS) {
  if (value === undefined || value === null || value === "") return fallback;
  const parsed = typeof value === "number" ? value : Number(String(value).trim());
  if (!Number.isInteger(parsed) || parsed < 1) {
    throw new Error(`Request budget must be a positive integer, got '${value}'`);
  }
  return parsed;
}

export function isAuthorizedBearer(header, token) {
  if (typeof header !== "string" || typeof token !== "string" || token === "") return false;
  const match = /^Bearer (.+)$/i.exec(header.trim());
  if (!match) return false;
  const provided = Buffer.from(match[1], "utf8");
  const expected = Buffer.from(token, "utf8");
  if (provided.length !== expected.length) return false;
  return timingSafeEqual(provided, expected);
}

export function buildOpenCodeConfig(baseURL) {
  return {
    provider: {
      openrouter: {
        options: {
          baseURL,
          apiKey: "{env:REVIEW_PROXY_TOKEN}",
        },
      },
    },
  };
}

function sendJson(res, status, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(body),
  });
  res.end(body);
}

function responseHeaders(headers) {
  const copy = {};
  for (const [name, value] of Object.entries(headers)) {
    if (value === undefined || HOP_BY_HOP.has(name.toLowerCase())) continue;
    copy[name] = value;
  }
  return copy;
}

function readBody(req, limit) {
  return new Promise((resolveBody, reject) => {
    const chunks = [];
    let size = 0;
    let settled = false;
    const fail = (error) => {
      if (settled) return;
      settled = true;
      reject(error);
    };
    req.on("data", (chunk) => {
      if (settled) return;
      size += chunk.length;
      if (size > limit) {
        fail(Object.assign(new Error("request body too large"), { code: "TOO_LARGE" }));
        req.resume();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      if (settled) return;
      settled = true;
      resolveBody(Buffer.concat(chunks));
    });
    req.on("error", fail);
  });
}

function safeModelLabel(model) {
  if (typeof model !== "string") return "(missing)";
  return model.replace(/[^\x20-\x7e]/g, "?").slice(0, 120);
}

export function createReviewKeyProxy(options = {}) {
  const apiKey = options.apiKey;
  if (typeof apiKey !== "string" || apiKey.trim() === "") {
    throw new Error("An OpenRouter API key is required");
  }
  const token =
    typeof options.token === "string" && options.token !== ""
      ? options.token
      : randomBytes(32).toString("hex");
  const allowedModels = normalizeAllowedModels(options.allowedModels);
  if (allowedModels.size === 0) throw new Error("At least one allowed model is required");
  const maxRequests = parseRequestBudget(options.maxRequests);
  const upstreamUrl = new URL(options.upstreamUrl ?? OPENROUTER_CHAT_URL);
  const upstreamClient = upstreamUrl.protocol === "https:" ? https : http;
  const stats = { forwarded: 0, rejected: 0 };

  const handle = async (req, res) => {
    if (!isAuthorizedBearer(req.headers.authorization, token)) {
      stats.rejected += 1;
      console.error(`review-key-proxy: rejected ${req.method} request for missing or invalid run token`);
      sendJson(res, 401, { error: { message: "invalid or missing run token" } });
      return;
    }
    let pathname;
    try {
      pathname = new URL(req.url ?? "/", "http://127.0.0.1").pathname;
    } catch {
      stats.rejected += 1;
      sendJson(res, 400, { error: { message: "invalid request target" } });
      return;
    }
    if (pathname !== CHAT_PATH) {
      stats.rejected += 1;
      console.error(`review-key-proxy: rejected path ${pathname}`);
      sendJson(res, 404, { error: { message: "not found" } });
      return;
    }
    if (req.method !== "POST") {
      stats.rejected += 1;
      res.setHeader("allow", "POST");
      sendJson(res, 405, { error: { message: "method not allowed" } });
      return;
    }
    if (stats.forwarded >= maxRequests) {
      stats.rejected += 1;
      console.error(`review-key-proxy: request budget exhausted after ${maxRequests} forwarded requests`);
      sendJson(res, 429, { error: { message: "review proxy request budget exhausted" } });
      return;
    }
    let body;
    try {
      body = await readBody(req, MAX_BODY_BYTES);
    } catch (error) {
      stats.rejected += 1;
      if (error?.code === "TOO_LARGE") {
        sendJson(res, 413, { error: { message: "request body too large" } });
      } else {
        console.error(`review-key-proxy: could not read request body: ${error.message}`);
        sendJson(res, 400, { error: { message: "could not read request body" } });
      }
      return;
    }
    let payload;
    try {
      payload = JSON.parse(body.toString("utf8"));
    } catch {
      stats.rejected += 1;
      sendJson(res, 400, { error: { message: "invalid JSON body" } });
      return;
    }
    const model = payload && typeof payload === "object" && !Array.isArray(payload) ? payload.model : undefined;
    if (typeof model !== "string" || !allowedModels.has(model)) {
      stats.rejected += 1;
      console.error(`review-key-proxy: rejected model ${safeModelLabel(model)}`);
      sendJson(res, 403, { error: { message: "model not allowed" } });
      return;
    }
    // Re-check and reserve the budget in the same synchronous block as forwarding: the early check above runs
    // before awaiting the body, so concurrent requests can all pass it while their bodies are still in flight.
    if (stats.forwarded >= maxRequests) {
      stats.rejected += 1;
      console.error(`review-key-proxy: request budget exhausted after ${maxRequests} forwarded requests`);
      sendJson(res, 429, { error: { message: "review proxy request budget exhausted" } });
      return;
    }

    stats.forwarded += 1;
    console.log(`review-key-proxy: forwarding request ${stats.forwarded}/${maxRequests} for ${safeModelLabel(model)}`);
    const headers = {
      authorization: `Bearer ${apiKey}`,
      "content-type":
        typeof req.headers["content-type"] === "string" ? req.headers["content-type"] : "application/json",
      "content-length": String(body.length),
    };
    if (typeof req.headers.accept === "string") headers.accept = req.headers.accept;
    const upstreamReq = upstreamClient.request(
      upstreamUrl,
      { method: "POST", headers },
      (upstreamRes) => {
        res.writeHead(upstreamRes.statusCode ?? 502, responseHeaders(upstreamRes.headers));
        upstreamRes.pipe(res);
        upstreamRes.on("error", (error) => {
          console.error(`review-key-proxy: upstream response failed: ${error.message}`);
          res.destroy();
        });
      },
    );
    upstreamReq.on("error", (error) => {
      console.error(`review-key-proxy: upstream request failed: ${error.message}`);
      if (!res.headersSent) {
        sendJson(res, 502, { error: { message: "upstream request failed" } });
      } else {
        res.destroy();
      }
    });
    res.on("close", () => {
      if (!res.writableEnded) upstreamReq.destroy();
    });
    upstreamReq.end(body);
  };

  const server = http.createServer((req, res) => {
    handle(req, res).catch((error) => {
      console.error(`review-key-proxy: request handler failed: ${error.message}`);
      if (!res.headersSent) {
        sendJson(res, 500, { error: { message: "proxy error" } });
      } else {
        res.destroy();
      }
    });
  });
  return { server, token, allowedModels, maxRequests, stats };
}

async function main() {
  const allowedModels = normalizeAllowedModels([process.env.REVIEW_MODEL, process.env.REVIEW_FALLBACK_MODEL]);
  const { server, token, maxRequests } = createReviewKeyProxy({
    apiKey: process.env.OPENROUTER_API_KEY,
    allowedModels,
    maxRequests: parseRequestBudget(process.env.REVIEW_PROXY_MAX_REQUESTS),
  });
  await new Promise((resolveListen, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolveListen);
  });
  const address = server.address();
  if (typeof address !== "object" || address === null) {
    throw new Error("Proxy did not bind a TCP port");
  }
  const baseURL = `http://127.0.0.1:${address.port}/api/v1`;
  const config = buildOpenCodeConfig(baseURL);
  if (process.env.GITHUB_ENV) {
    appendFileSync(
      process.env.GITHUB_ENV,
      `REVIEW_PROXY_TOKEN=${token}\nOPENCODE_CONFIG_CONTENT=${JSON.stringify(config)}\n`,
    );
  }
  if (process.env.REVIEW_PROXY_READY_FILE) {
    writeFileSync(process.env.REVIEW_PROXY_READY_FILE, `${baseURL}\n`, { mode: 0o600 });
  }
  console.log(
    `review-key-proxy listening on ${baseURL}; allowed models: ${[...allowedModels].join(", ")}; request budget: ${maxRequests}`,
  );
  let stopping = false;
  const stop = () => {
    if (stopping) return;
    stopping = true;
    server.close(() => process.exit(0));
    setTimeout(() => process.exit(0), 2000).unref();
  };
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(`review-key-proxy: ${error.message}`);
    process.exit(1);
  });
}
