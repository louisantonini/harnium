import {createInterface} from "node:readline";
import {PassThrough} from "node:stream";
import {once} from "node:events";

async function runQuery(query, startup, {dir, projectSettings, settings, reload, listSkills, warm, reloadPlugins, reinitialize, context}) {
    const input = new PassThrough({objectMode: true});
    const options = {
        cwd: dir, pathToClaudeCodeExecutable: "claude", settingSources: projectSettings ? ["project"] : [],
    };
    let client;
    if (warm) {
        const ready = await startup({options});
        try {
            client = ready.query(input);
        } catch (error) {
            ready.close();
            throw error;
        }
    } else {
        client = query({prompt: input, options});
    }
    const lines = createInterface({input: process.stdin, crlfDelay: Infinity});
    async function write(record) {
        if (!process.stdout.write(JSON.stringify(record) + "\n")) await once(process.stdout, "drain");
    }
    async function control(id, request) {
        if (typeof id !== "string" || !id.trim()) throw Error("missing request_id");
        let response;
        if (request?.subtype === "reload_skills") {
            response = await client.reloadSkills();
        } else if (request?.subtype === "get_context_usage") {
            if (![undefined, "summary", "full"].includes(request.detail)) throw Error("invalid context detail");
            response = await client.getContextUsage({detail: request.detail});
        } else if (request?.subtype === "reinitialize") {
            await client.initializationResult();
            response = await client.reinitialize();
        } else if (request?.subtype === "reload_plugins") {
            response = await client.reloadPlugins(request.options);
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
        if (warm) await write({type: "control_response", response: {subtype: "success", request_id: "initial-startup", response: {}}});
        if (settings) await control("initial-settings", {subtype: "apply_flag_settings", settings});
        if (reloadPlugins) await control("initial-plugins", {subtype: "reload_plugins"});
        if (reload) await control("initial-skills", {subtype: "reload_skills"});
        if (listSkills) await control("initial-commands", {subtype: "supported_commands"});
        if (reinitialize) await control("initial-reinitialize", {subtype: "reinitialize"});
        if (context) await control("initial-context", {subtype: "get_context_usage", detail: context});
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
