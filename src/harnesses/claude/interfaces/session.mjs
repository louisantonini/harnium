import {readFileSync} from "node:fs";
import {createHash} from "node:crypto";
import {join} from "node:path";
import {pathToFileURL} from "node:url";

const [root, action, raw, revision, sha256] = process.argv.slice(1);
try {
    const manifest = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
    const entry = join(root, "sdk.mjs");
    const digest = createHash("sha256").update(readFileSync(entry)).digest("hex");
    if (manifest.name !== "@anthropic-ai/claude-agent-sdk" || manifest.version !== revision ||
        digest !== sha256)
        throw new Error("unsupported package");
    const {query, startup, listSessions, getSessionInfo, getSessionMessages, listSubagents, getSubagentMessages} =
        await import(pathToFileURL(entry).href);
    if (typeof listSessions !== "function" || typeof getSessionInfo !== "function" ||
        typeof getSessionMessages !== "function" || typeof listSubagents !== "function" ||
        typeof getSubagentMessages !== "function")
        throw new Error("missing SDK exports");
    const request = raw ? JSON.parse(raw) : {};
    let result;
    const local = () => listSessions({dir: request.dir, includeWorktrees: false});
    // Single-session SDK calls also search sibling worktrees.
    if (request.id && !(await local()).some(row => row.sessionId === request.id)) {
        result = null;
    } else switch (action) {
        case "query": await runQuery(query, startup, request); break;
        case "probe": result = true; break;
        case "list": {
            const opts = {dir: request.dir, includeWorktrees: request.includeWorktrees === true};
            if (request.limit !== undefined) opts.limit = request.limit;
            if (request.offset !== undefined) opts.offset = request.offset;
            if (request.includeProgrammatic === false) opts.includeProgrammatic = false;
            result = await listSessions(opts);
            break;
        }
        case "info": result = await getSessionInfo(request.id, {dir: request.dir}); break;
        case "messages": {
            const info = await getSessionInfo(request.id, {dir: request.dir});
            if (!info || info.sessionId !== request.id) {
                result = null;
                break;
            }
            const opts = {dir: request.dir};
            if (request.limit !== undefined) opts.limit = request.limit;
            if (request.offset !== undefined) opts.offset = request.offset;
            if (request.includeSystemMessages) opts.includeSystemMessages = true;
            result = await getSessionMessages(request.id, opts);
            break;
        }
        case "subagents": {
            const info = await getSessionInfo(request.id, {dir: request.dir});
            if (!info || info.sessionId !== request.id) {
                result = null;
                break;
            }
            result = await listSubagents(request.id, {dir: request.dir});
            break;
        }
        case "subagent-messages": {
            const info = await getSessionInfo(request.id, {dir: request.dir});
            if (!info || info.sessionId !== request.id) {
                result = null;
                break;
            }
            const subagents = await listSubagents(request.id, {dir: request.dir});
            if (!subagents.includes(request.agentId)) {
                result = null;
                break;
            }
            const opts = {dir: request.dir};
            if (request.limit !== undefined) opts.limit = request.limit;
            if (request.offset !== undefined) opts.offset = request.offset;
            result = await getSubagentMessages(request.id, request.agentId, opts);
            break;
        }
        default: throw new Error("unsupported operation");
    }
    if (action === "messages" || action === "subagent-messages") {
        for (const row of result ?? []) {
            if (row.type === "system" && row.message === undefined) row.message = null;
        }
    }
    if (action !== "query") process.stdout.write(JSON.stringify(result ?? null));
} catch (error) {
    if (action === "query") console.error("harnctl: SDK query failed", error.message);
    process.exitCode = 1;
}
