import {readFileSync} from "node:fs";
import {createHash} from "node:crypto";
import {join} from "node:path";
import {pathToFileURL} from "node:url";

const [root, action, dir, id] = process.argv.slice(1);
try {
    const manifest = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
    const entry = join(root, "sdk.mjs");
    const digest = createHash("sha256").update(readFileSync(entry)).digest("hex");
    if (manifest.name !== "@anthropic-ai/claude-agent-sdk" || manifest.version !== "0.3.332" ||
        digest !== "85ec12e4c475c08740ec15ab1bb1e9076291a6671aea51fc151019a66f7e17c0")
        throw new Error("unsupported package");
    const {listSessions, getSessionInfo} = await import(pathToFileURL(entry).href);
    if (typeof listSessions !== "function" || typeof getSessionInfo !== "function")
        throw new Error("missing SDK exports");
    let result;
    switch (action) {
        case "probe": result = true; break;
        case "list": result = await listSessions({dir, includeWorktrees:false}); break;
        case "info": result = await getSessionInfo(id, {dir}); break;
        default: throw new Error("unsupported operation");
    }
    process.stdout.write(JSON.stringify(result ?? null));
} catch {
    process.exitCode = 1;
}
