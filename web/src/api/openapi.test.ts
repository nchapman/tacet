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
  ["home", "/api/v1/home"],
  ["info", "/api/v1/info"],
  ["search", "/api/v1/search"],
  ["suggestions", "/api/v1/tracks/{id}/suggestions"],
])("validates the serialized %s response", (name, path) => {
  const schema = spec.paths[path].get.responses[200].content["application/json"].schema;
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const validate = ajv.compile({ components: spec.components, ...schema });
  expect(validate(fixtures[name]), ajv.errorsText(validate.errors)).toBe(true);
});
