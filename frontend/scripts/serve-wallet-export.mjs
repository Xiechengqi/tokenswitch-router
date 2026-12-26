import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

export async function serveWalletExport() {
  const outputDir = resolve(fileURLToPath(new URL("../out/", import.meta.url)));
  const server = createServer(async (request, response) => {
    let pathname;
    try {
      pathname = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
    } catch {
      response.writeHead(400).end();
      return;
    }
    const filePath = resolve(outputDir, `.${pathname.endsWith("/") ? `${pathname}index.html` : pathname}`);
    if (!filePath.startsWith(`${outputDir}${sep}`)) {
      response.writeHead(403).end();
      return;
    }
    try {
      const body = await readFile(filePath);
      const types = {
        ".css": "text/css", ".html": "text/html", ".js": "text/javascript",
        ".svg": "image/svg+xml", ".txt": "text/plain", ".woff2": "font/woff2",
      };
      response.writeHead(200, {
        "Content-Type": types[extname(filePath)] || "application/octet-stream",
        "Content-Length": body.length,
        "Cache-Control": "no-store",
      });
      response.end(request.method === "HEAD" ? undefined : body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolveStart, rejectStart) => {
    server.once("error", rejectStart);
    server.listen(0, "127.0.0.1", resolveStart);
  });
  return { server, baseUrl: `http://127.0.0.1:${server.address().port}` };
}
