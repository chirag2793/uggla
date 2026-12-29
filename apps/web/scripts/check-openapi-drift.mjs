import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import openapiTS, { astToString, COMMENT_HEADER } from "openapi-typescript";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const webRoot = path.resolve(__dirname, "..");
const repoRoot = path.resolve(webRoot, "../..");

const openApiPath = path.join(repoRoot, "crates", "uggla-agent", "assets", "openapi.json");
const generatedPath = path.join(webRoot, "src", "api", "generated", "schema.ts");
const rustSourceDir = path.join(repoRoot, "crates", "uggla-agent", "src");

function fail(message) {
  console.error(`ERROR: ${message}`);
  process.exitCode = 1;
}

const METHODS = ["get", "post", "put", "patch", "delete"];

/** The text between the bracket at `open` and the one that closes it. */
function bracketed(source, open) {
  let depth = 0;
  let quoted = false;
  for (let i = open; i < source.length; i += 1) {
    const c = source[i];
    if (quoted) {
      if (c === "\\") {
        i += 1;
      } else if (c === '"') {
        quoted = false;
      }
    } else if (c === '"') {
      quoted = true;
    } else if (c === "(") {
      depth += 1;
    } else if (c === ")") {
      depth -= 1;
      if (depth === 0) {
        return source.slice(open + 1, i);
      }
    }
  }
  throw new Error(`Unclosed bracket at ${open}`);
}

/** Every `.route("/path", …)` in the crate, outside its tests, with the methods it answers. */
function rustRoutes(dir) {
  const routes = new Map();
  for (const entry of fs.readdirSync(dir, { recursive: true })) {
    const file = path.join(dir, String(entry));
    if (!file.endsWith(".rs")) {
      continue;
    }
    const source = fs
      .readFileSync(file, "utf8")
      .split(/^#\[cfg\([^\n]*\btest\b[^\n]*\)\]\n(?:pub(?:\([^)]*\))? )?mod /m)[0]
      .replace(/^\s*\/\/.*$/gm, "");
    for (const match of source.matchAll(/\.route\(/g)) {
      const call = bracketed(source, match.index + ".route".length);
      const routePath = /^\s*"([^"]+)"/.exec(call)?.[1];
      if (routePath === undefined) {
        throw new Error(`${file}: a route whose path is not a plain string: ${call.trim()}`);
      }
      const methods = METHODS.filter((m) => new RegExp(`(^|[^\\w])${m}\\(`).test(call));
      if (methods.length === 0) {
        throw new Error(`${file}: no HTTP method found for ${routePath}`);
      }
      routes.set(routePath, [...new Set([...(routes.get(routePath) ?? []), ...methods])]);
    }
  }
  return routes;
}

async function main() {
  if (!fs.existsSync(openApiPath)) {
    fail(`Missing OpenAPI spec at ${openApiPath}`);
    return;
  }
  if (!fs.existsSync(generatedPath)) {
    fail(`Missing generated schema at ${generatedPath}. Run 'pnpm run codegen:api'.`);
    return;
  }

  const rawSpec = fs.readFileSync(openApiPath, "utf8");
  const spec = JSON.parse(rawSpec);

  if (spec.openapi !== "3.1.0") {
    fail(`Expected OpenAPI 3.1.0, got '${String(spec.openapi)}'`);
  }

  // 1. Check FR-001: SecretMetadataRecord must never expose value or value_enc
  const secretSchema = spec?.components?.schemas?.SecretMetadataRecord;
  if (!secretSchema || typeof secretSchema !== "object") {
    fail("Missing components.schemas.SecretMetadataRecord in OpenAPI spec");
  } else {
    const props = secretSchema.properties ?? {};
    for (const forbidden of ["value", "value_enc", "plaintext"]) {
      if (Object.prototype.hasOwnProperty.call(props, forbidden)) {
        fail(`SecretMetadataRecord must NOT expose forbidden property '${forbidden}' (FR-001)`);
      }
    }
    if (secretSchema.additionalProperties !== false) {
      fail("SecretMetadataRecord must set additionalProperties: false");
    }
  }

  // 2. Check generated TypeScript schema matches OpenAPI spec byte-for-byte
  const ast = await openapiTS(pathToFileURL(openApiPath));
  const expectedGenerated = `${COMMENT_HEADER}${astToString(ast)}`;
  const actualGenerated = fs.readFileSync(generatedPath, "utf8");

  if (actualGenerated !== expectedGenerated) {
    fail(
      "Generated schema drift detected between crates/uggla-agent/assets/openapi.json and src/api/generated/schema.ts. Run 'pnpm run codegen:api'.",
    );
  }

  // 3. The file lists exactly the routes the server has, in any of its routers
  const served = rustRoutes(rustSourceDir);
  const specPaths = spec.paths ?? {};
  let operations = 0;
  for (const [routePath, methods] of served) {
    for (const method of methods) {
      operations += 1;
      if (!specPaths[routePath]?.[method]) {
        fail(`${method.toUpperCase()} ${routePath} is missing in ${openApiPath}`);
      }
    }
  }
  for (const [specPath, item] of Object.entries(specPaths)) {
    for (const method of METHODS) {
      if (item[method] && !served.get(specPath)?.includes(method)) {
        fail(
          `${method.toUpperCase()} ${specPath} is in ${openApiPath}, but the server has no such route`,
        );
      }
    }
  }

  if (process.exitCode && process.exitCode !== 0) {
    return;
  }

  console.log(
    `OpenAPI contract drift check passed: ${operations} operations on ${served.size} paths, schema up-to-date.`,
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
