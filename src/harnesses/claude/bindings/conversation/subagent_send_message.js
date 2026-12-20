async function sendSubagentMessage(input) {
    const LOCAL_AGENT_ID_RE = /^a(?:[A-Za-z0-9_-]{1,63}-)?[0-9a-f]{16}$/;
    const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
    const SESSION_CHUNK = "/$bunfs/root/chunk-yc52gktf.js";

    function isPlainObject(value) {
        return value !== null && typeof value === "object" && !Array.isArray(value) &&
            !(value instanceof Map) && !(value instanceof Set);
    }

    if (!isPlainObject(input)) {
        return {error: "invalid subagent message payload"};
    }
    const sessionId = input.sessionId;
    const agentId = input.agentId;
    const text = input.text;

    if (typeof sessionId !== "string" || !UUID_RE.test(sessionId)) {
        return {error: "invalid parent session UUID"};
    }
    if (typeof agentId !== "string" || !LOCAL_AGENT_ID_RE.test(agentId)) {
        return {error: "invalid local child agent id"};
    }
    if (typeof text !== "string" || text.trim().length === 0 || text.includes("\0")) {
        return {error: "message text must not be empty"};
    }

    let Gc;
    try {
        ({Gc} = await import(SESSION_CHUNK));
    } catch {
        return {error: "Claude runtime session module unavailable"};
    }
    if (typeof Gc !== "function") {
        return {error: "Claude runtime session binding unavailable"};
    }

    const binding = Gc();
    if (!binding || typeof binding !== "object") {
        return {error: "no active Claude session binding"};
    }
    if (binding.surface !== "terminal" && binding.surface !== null && binding.surface !== undefined) {
        return {error: "unsupported Claude session surface"};
    }
    if (typeof binding.toolContext !== "function" ||
        typeof binding.tools !== "function" ||
        typeof binding.canUseTool !== "function" ||
        typeof binding.messages !== "function") {
        return {error: "incomplete Claude session binding"};
    }

    let tc;
    try {
        tc = binding.toolContext(new AbortController());
    } catch {
        return {error: "active Claude session host unavailable"};
    }
    if (!tc || typeof tc !== "object" || !tc.session || typeof tc.session.id !== "string" ||
        typeof tc.getAppState !== "function" || !tc.taskRegistry) {
        return {error: "invalid Claude tool context"};
    }
    if (tc.session.id.toLowerCase() !== sessionId.toLowerCase()) {
        return {error: "parent session UUID does not match active session"};
    }
    if (tc.agentId !== undefined && tc.agentId !== null) {
        return {error: "active context is not the parent session"};
    }
    if (tc.agentContext && (tc.agentContext.agentType !== "main" ||
        typeof tc.agentContext.agentId !== "string" ||
        tc.agentContext.agentId.toLowerCase() !== sessionId.toLowerCase())) {
        return {error: "active context is not the main parent session"};
    }

    let state;
    try {
        state = tc.getAppState();
    } catch {
        return {error: "unable to read session application state"};
    }
    if (!isPlainObject(state) || !isPlainObject(state.tasks)) {
        return {error: "invalid session task state"};
    }

    let tools;
    try {
        tools = binding.tools();
    } catch {
        return {error: "unable to read active session tools"};
    }
    if (!Array.isArray(tools)) {
        return {error: "invalid active session tools"};
    }
    const sm = tools.find(t => t && t.name === "SendMessage");
    if (!sm || typeof sm.validateInput !== "function" ||
        typeof sm.checkPermissions !== "function" ||
        typeof sm.call !== "function") {
        return {error: "SendMessage tool is not enabled in this session"};
    }

    function checkLiveTask(task) {
        if (!task || typeof task !== "object" || Array.isArray(task)) {
            return "invalid child task record";
        }
        if (task.id !== agentId || task.agentId !== agentId) {
            return "mismatched child task identity";
        }
        if (task.type !== "local_agent") {
            return "target task is not a local_agent";
        }
        if (task.agentType === "main-session" || task.isObserver === true) {
            return "target task is not an ordinary child subagent";
        }
        if (task.teamName !== undefined && task.teamName !== null) {
            return "target task is a team member, not a local child subagent";
        }
        if (task.stoppedByUser === true || task.sweptByStop === true) {
            return "target child subagent was stopped";
        }
        if (typeof task.ownerAgentId !== "string" ||
            task.ownerAgentId.toLowerCase() !== sessionId.toLowerCase()) {
            return "target child subagent does not belong to this parent session";
        }
        if (task.parentAgentId !== undefined && task.parentAgentId !== null &&
            (typeof task.parentAgentId !== "string" ||
             task.parentAgentId.toLowerCase() !== sessionId.toLowerCase())) {
            return "target task is not a direct child of the parent session";
        }
        if (task.spawnDepth !== undefined && task.spawnDepth !== null && task.spawnDepth !== 1) {
            return "target task is not a direct child of the parent session";
        }
        if (task.status !== "running" && task.status !== "completed") {
            return "target child subagent is not in a running or completed state";
        }
        return null;
    }

    function verifyEvictedFromMessages(messages) {
        if (!Array.isArray(messages)) {
            return "unable to read parent session transcript";
        }
        const toolUses = new Map();
        for (const msg of messages) {
            if (!msg || typeof msg !== "object") continue;
            const content = msg.message?.content;
            if (msg.type === "assistant" && Array.isArray(content)) {
                for (const block of content) {
                    if (block && block.type === "tool_use" &&
                        (block.name === "Agent" || block.name === "Task") &&
                        typeof block.id === "string") {
                        toolUses.set(block.id, block.input);
                    }
                }
            }
        }
        let foundSpawn = false;
        for (const msg of messages) {
            if (!msg || typeof msg !== "object") continue;
            if (msg.type === "user" && isPlainObject(msg.toolUseResult) &&
                msg.toolUseResult.agentId === agentId &&
                (msg.toolUseResult.status === "completed" || msg.toolUseResult.status === "async_launched")) {
                const content = msg.message?.content;
                if (!Array.isArray(content)) continue;
                for (const block of content) {
                    if (block && block.type === "tool_result" &&
                        !block.is_error &&
                        typeof block.tool_use_id === "string" &&
                        toolUses.has(block.tool_use_id)) {
                        const toolInput = toolUses.get(block.tool_use_id);
                        if (isPlainObject(toolInput) &&
                            (toolInput.team_name === undefined || toolInput.team_name === null || toolInput.team_name === "")) {
                            foundSpawn = true;
                        }
                    }
                }
            }
            const rawText = typeof msg.message?.content === "string"
                ? msg.message.content
                : Array.isArray(msg.message?.content)
                    ? msg.message.content.filter(b => b && b.type === "text" && typeof b.text === "string").map(b => b.text).join("\n")
                    : "";
            if (rawText.includes("<task-notification>") && rawText.includes(`<task-id>${agentId}</task-id>`)) {
                const blocks = rawText.match(/<task-notification>[\s\S]*?<\/task-notification>/g) || [];
                for (const blk of blocks) {
                    if (!blk.includes(`<task-id>${agentId}</task-id>`)) continue;
                    const stMatch = /<status>([^<]+)<\/status>/.exec(blk);
                    if (stMatch && stMatch[1] !== "completed") {
                        return "target child subagent did not complete cleanly";
                    }
                }
            }
        }
        return foundSpawn ? null : "target child subagent is not a verified child of this session";
    }

    async function verifyEvictedSidecar() {
        let msgs;
        try {
            msgs = binding.messages();
        } catch {
            return "unable to read parent session messages";
        }
        const msgErr = verifyEvictedFromMessages(msgs);
        if (msgErr !== null) {
            return msgErr;
        }
        const tf = typeof binding.transcriptFile === "function" ? binding.transcriptFile() : null;
        if (typeof tf !== "string" || tf.length === 0) {
            return "evicted child subagent cannot be verified without session persistence";
        }
        let fs, path;
        try {
            fs = await import("node:fs/promises");
            path = await import("node:path");
        } catch {
            return "session storage inspection unavailable";
        }
        const actualSessionId = tc.session.id;
        if (path.basename(tf).toLowerCase() !== `${actualSessionId.toLowerCase()}.jsonl`) {
            return "session transcript path mismatch";
        }
        const subagentsDir = path.join(path.dirname(tf), actualSessionId, "subagents");
        const metaPath = path.join(subagentsDir, `agent-${agentId}.meta.json`);
        const jsonlPath = path.join(subagentsDir, `agent-${agentId}.jsonl`);
        let metaStat, jsonlStat, metaRaw;
        try {
            metaStat = await fs.lstat(metaPath);
            jsonlStat = await fs.lstat(jsonlPath);
            if (!metaStat.isFile() || metaStat.isSymbolicLink() || !jsonlStat.isFile() || jsonlStat.isSymbolicLink()) {
                return "invalid child subagent sidecar file type";
            }
            metaRaw = await fs.readFile(metaPath, "utf8");
        } catch {
            return "evicted child subagent metadata unavailable in this session";
        }
        let meta;
        try {
            meta = JSON.parse(metaRaw);
        } catch {
            return "unparseable child subagent metadata";
        }
        if (!isPlainObject(meta)) {
            return "invalid child subagent metadata";
        }
        if (meta.taskKind === "in_process_teammate" ||
            (meta.teamName !== undefined && meta.teamName !== null)) {
            return "target is a team member, not a local child subagent";
        }
        if (meta.isObserver === true) {
            return "target is not an ordinary child subagent";
        }
        if (meta.stoppedByUser === true || meta.sweptByStop === true) {
            return "target child subagent was stopped";
        }
        if (meta.parentAgentId !== undefined && meta.parentAgentId !== null &&
            (typeof meta.parentAgentId !== "string" ||
             meta.parentAgentId.toLowerCase() !== sessionId.toLowerCase())) {
            return "target is not a direct child of the parent session";
        }
        if (meta.spawnDepth !== undefined && meta.spawnDepth !== null && meta.spawnDepth !== 1) {
            return "target is not a direct child of the parent session";
        }
        if (meta.finished !== true) {
            return "evicted child subagent is not confirmed completed";
        }
        if (typeof binding.savedAgentMessages !== "function") {
            return "saved subagent transcript reader unavailable";
        }
        let saved;
        try {
            saved = await binding.savedAgentMessages(agentId);
        } catch {
            return "failed to verify saved subagent transcript";
        }
        if (!Array.isArray(saved) || saved.length === 0) {
            return "saved subagent transcript unavailable";
        }
        return null;
    }

    if (Object.hasOwn(state.tasks, agentId)) {
        const liveErr = checkLiveTask(state.tasks[agentId]);
        if (liveErr !== null) {
            return {error: liveErr};
        }
    } else {
        const evictedErr = await verifyEvictedSidecar();
        if (evictedErr !== null) {
            return {error: evictedErr};
        }
    }

    function noPromptContext(baseCtx) {
        return {
            ...baseCtx,
            asksNoHost: true,
            getAppState: () => {
                const s = baseCtx.getAppState();
                return {
                    ...s,
                    toolPermissionContext: {
                        ...s.toolPermissionContext,
                        denyInsteadOfPrompting: true,
                        shouldAvoidPermissionPrompts: true,
                    },
                };
            },
        };
    }

    function hasValidUpdatedInput(updated) {
        return isPlainObject(updated) && updated.to === agentId && updated.message === text;
    }

    const smInput = {to: agentId, message: text};
    const parentMessage = {message: {content: []}};

    let validation;
    try {
        validation = await sm.validateInput(smInput, tc);
    } catch {
        return {error: "native SendMessage validation failed"};
    }
    if (!validation || validation.result !== true) {
        return {error: "message rejected by native SendMessage validation"};
    }

    let checkPerm;
    try {
        checkPerm = await sm.checkPermissions(smInput, tc);
    } catch {
        return {error: "native SendMessage permission check failed"};
    }
    if (!checkPerm || (checkPerm.behavior !== "allow" && checkPerm.behavior !== "passthrough")) {
        return {error: "message rejected by native permission policy"};
    }
    if (checkPerm.updatedInput !== undefined && !hasValidUpdatedInput(checkPerm.updatedInput)) {
        return {error: "permission decision altered target agent or message"};
    }
    const permInput = checkPerm.updatedInput !== undefined ? checkPerm.updatedInput : smInput;

    const syntheticToolUseId = "harnctl_sm_" + Date.now();
    let canUse;
    try {
        canUse = await binding.canUseTool(
            sm,
            permInput,
            noPromptContext(tc),
            parentMessage,
            syntheticToolUseId
        );
    } catch {
        return {error: "native SendMessage authorization failed"};
    }
    if (!canUse || canUse.behavior !== "allow") {
        return {error: "message not authorized or requires permission prompt"};
    }
    if (canUse.updatedInput !== undefined && !hasValidUpdatedInput(canUse.updatedInput)) {
        return {error: "permission decision altered target agent or message"};
    }

    const guardedCanUseTool = async (tool, toolInput, ctx, msg, toolUseId, preDecision) => {
        if (!isPlainObject(toolInput) || toolInput.to !== agentId || toolInput.message !== text) {
            return {behavior: "deny", message: "target agent or message change rejected"};
        }
        const res = await binding.canUseTool(
            tool,
            toolInput,
            noPromptContext(ctx),
            msg,
            toolUseId,
            preDecision
        );
        if (!res || res.behavior !== "allow") {
            return {behavior: "deny", message: "permission prompt rejected"};
        }
        if (res.updatedInput !== undefined && !hasValidUpdatedInput(res.updatedInput)) {
            return {behavior: "deny", message: "target agent or message change rejected"};
        }
        return res;
    };

    const dispatchInput = canUse.updatedInput !== undefined ? canUse.updatedInput : permInput;
    if (dispatchInput !== smInput) {
        let revalidation;
        try {
            revalidation = await sm.validateInput(dispatchInput, tc);
        } catch {
            return {error: "native SendMessage validation failed"};
        }
        if (!revalidation || revalidation.result !== true) {
            return {error: "message rejected by native SendMessage validation"};
        }
    }
    let out;
    try {
        out = await sm.call(dispatchInput, tc, guardedCanUseTool, parentMessage);
    } catch {
        return {error: "native SendMessage dispatch failed"};
    }
    if (!out || typeof out !== "object" || !out.data || out.data.success !== true) {
        return {error: "native SendMessage rejected target"};
    }
    if (out.data.resumedAgentId !== undefined && out.data.resumedAgentId !== agentId) {
        return {error: "native SendMessage resumed unexpected agent"};
    }

    return {
        accepted: true,
        agent_id: agentId,
    };
}
