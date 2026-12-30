import { readFileSync } from "node:fs";
import Ajv2020 from "ajv/dist/2020";
import { expect, it } from "vitest";
import { parse } from "yaml";

const apiFile = (path: string) => readFileSync(new URL(`../../../src/api/${path}`, import.meta.url), "utf8");
const spec = parse(apiFile("openapi.yaml"));
const fixtures = JSON.parse(apiFile("fixtures/responses.json"));

it("documents every explicit API and media route, including chained methods", () => {
  const methods = ["get", "put", "post", "patch", "delete", "head", "options", "trace"];
  const documented = Object.keys(spec.paths).flatMap(path =>
    methods.filter(method => method in spec.paths[path]).map(method => `${method} ${path}`));
  const registered: string[] = [];
  // Axum registers literal paths in mod.rs. Fail closed on new registration
  // syntax rather than silently skipping it. Exclude UPnP, SPA and implicit HEAD.
  const router = apiFile("mod.rs");
  for (const route of router.matchAll(/\.route\s*\(/g)) {
    const start = route.index + route[0].length;
    let depth = 1;
    let end = start;
    for (; end < router.length && depth; end++) {
      if (router[end] === "(") depth++;
      if (router[end] === ")") depth--;
    }
    const args = router.slice(start, end - 1);
    const path = args.match(/^\s*"([^"]+)"\s*,/)?.[1];
    if (!path || depth) throw new Error(`Unexpected route: ${args}`);
    if (path.startsWith("/upnp/")) continue;
    const handlers = Array.from(args.matchAll(/\b(\w+)\s*\(/g), m => m[1]);
    expect(handlers.length, path).toBeGreaterThan(0);
    for (const method of handlers) {
      expect(methods, path).toContain(method);
      registered.push(`${method} ${path}`);
    }
  }
  expect(documented.sort()).toEqual(registered.sort());
});

it("defines bounds and a structured validation error for every paged GET", () => {
  for (const [path, route] of Object.entries(spec.paths)) {
    const op = (route as { get?: { parameters?: { name?: string; $ref?: string; schema: object }[]; responses: Record<number, unknown> } }).get;
    if (!op) continue;
    for (const param of op.parameters ?? []) {
      const resolved = param.$ref ? spec.components.parameters[param.$ref.split("/").pop()!] : param;
      if (resolved.name !== "limit") continue;
      expect(resolved.schema, path).toMatchObject({ minimum: 1, maximum: expect.any(Number), default: expect.any(Number) });
      expect(op.responses[400], path).toMatchObject({ $ref: "#/components/responses/ErrorResponse" });
    }
  }
});

it("resolves all local OpenAPI references", () => {
  JSON.stringify(spec, (key, value) => {
    if (key === "$ref") {
      expect(value).toMatch(/^#\//);
      expect(value.slice(2).split("/").reduce((node: Record<string, unknown>, part: string) => node?.[part], spec), value).toBeDefined();
    }
    return value;
  });
});

// Rust's offline_responses_match_openapi_fixtures tests these same payloads
// through the router. Validate against the linked response, not a copy.
it.each([
  ["home", "/api/v2/home"],
  ["info", "/api/v2/info"],
  ["search", "/api/v2/search"],
  ["genres", "/api/v2/library/genres"],
  ["emptySearch", "/api/v2/library/search"],
  ["filteredShelf", "/api/v2/discover/shelves/{slug}"],
  ["suggestions", "/api/v2/tracks/{id}/suggestions"],
])("validates the serialized %s response", (name, path) => {
  const schema = spec.paths[path].get.responses[200].content["application/json"].schema;
  assertValid(schema, fixtures[name]);
});

function assertValid(schema: object, data: unknown) {
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const validate = ajv.compile({ components: spec.components, ...schema });
  expect(validate(data), ajv.errorsText(validate.errors)).toBe(true);
}

it("requires the cache contract revision, session scope and playlist selection", () => {
  const { ServerInfo, QobuzStatus, QueueSource, QobuzPlaylistDetail } = spec.components.schemas;
  expect(ServerInfo.required).toContain("contractRevision");
  expect(ServerInfo.properties.contractRevision.const).toBe(2);
  expect(QobuzStatus.required).toContain("cacheEpoch");
  expect(QobuzPlaylistDetail.required).toContain("snapshotRevision");
  const queue = new Ajv2020({ strict: false }).compile(QueueSource);
  const source = { type: "qobuzPlaylist", playlistId: 42 };
  expect(queue(source)).toBe(false);
  expect(queue({ ...source, snapshotRevision: "rev" })).toBe(true);
  const body = spec.paths["/api/v2/playlists/import-qobuz"].post.requestBody.content["application/json"].schema;
  expect(body.required).toContain("snapshotRevision");
});

it("models continuation even when filtering changes page size", () => {
  const schema = spec.components.schemas.DiscoverShelfPage;
  expect(schema.properties.nextOffset).toBeDefined();
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const validate = ajv.compile({ components: spec.components, ...schema });
  const { nextOffset, ...incomplete } = fixtures.filteredShelf;
  expect(nextOffset).toBeGreaterThan(incomplete.items.length);
  expect(validate(incomplete)).toBe(false);
  expect(validate({ ...incomplete, hasMore: false })).toBe(true);
});

it("models genre paging and unavailable-item filters", () => {
  const genres = spec.paths["/api/v2/library/genres"].get;
  expect(genres.parameters.map((p: {name: string}) => p.name)).toEqual(
    expect.arrayContaining(["q", "offset", "limit", "includeUnavailable"]));
  expect(genres.responses[200].content["application/json"].schema.required).toEqual(
    expect.arrayContaining(["total", "items", "offset", "limit"]));
});

it("validates the initial SSE snapshot and JSON error envelope", () => {
  assertValid(spec.components.schemas.SnapshotEvent, fixtures.snapshot);
  assertValid(spec.components.responses.ErrorResponse.content["application/json"].schema, fixtures.invalidSearch);
});
