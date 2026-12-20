import {createInterface} from "node:readline";
import {PassThrough} from "node:stream";
import {once} from "node:events";

async function runQuery(query, {dir, projectSettings, settings, reload, listSkills}) {
    const input = new PassThrough({objectMode: true});
    const client = query({prompt: input, options: {
        cwd: dir, pathToClaudeCodeExecutable: "claude", settingSources: projectSettings ? ["project"] : [],
    }});
    const lines = createInterface({input: process.stdin, crlfDelay: Infinity});
    async function write(record) {
        if (!process.stdout.write(JSON.stringify(record) + "\n")) await once(process.stdout, "drain");
    }
    async function control(id, request) {
        if (typeof id !== "string" || !id.trim()) throw Error("missing request_id");
        let response;
        if (request?.subtype === "reload_skills") {
            response = await client.reloadSkills();
        } else if (request?.subtype === "supported_commands") {
            response = await client.supportedCommands();
        } else if (request?.subtype === "apply_flag_settings" && request.settings &&
                   typeof request.settings === "object" && !Array.isArray(request.settings)) {
            await client.applyFlagSettings(request.settings);
            response = {};
        } else throw Error("invalid SDK control request");
        await write({type: "control_response", response: {subtype: "success", request_id: id, response}});
    }
    async function feed() {
        const incoming = lines[Symbol.asyncIterator]();
        if (settings) await control("initial-settings", {subtype: "apply_flag_settings", settings});
        if (reload) await control("initial-skills", {subtype: "reload_skills"});
        if (listSkills) await control("initial-commands", {subtype: "supported_commands"});
        for await (const line of incoming) {
            let record;
            try {
                record = JSON.parse(line);
            } catch {
                throw Error("invalid NDJSON input");
            }
            if (record?.type === "control_request") await control(record.request_id, record.request);
            else if (record?.type === "user" && record.message?.role === "user") {
                if (!input.write(record)) await once(input, "drain");
            } else throw Error("expected user or control_request");
        }
        input.end();
    }
    async function output() {
        for await (const event of client) await write(event);
        lines.close();
    }
    try {
        await Promise.all([feed(), output()]);
    } finally {
        lines.close();
        process.stdin.pause();
        input.destroy();
        client.close();
    }
}
