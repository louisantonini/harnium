function agentDetails(input) {
    const renderer = this;
    const filter = input && typeof input === "object" ? input : {};

    function findStore() {
        const stack = [renderer.container.current];
        let store = null;
        let ambiguous = false;
        let steps = 0;
        while (stack.length && ++steps <= 10000) {
            const node = stack.pop();
            if (!node) continue;
            stack.push(node.sibling);
            const p = node.memoizedProps;
            if (p && typeof p === "object" && "session" in p && "messageQueue" in p && typeof p.store?.getState === "function") {
                if (store && store !== p.store) ambiguous = true;
                store = p.store;
            }
            stack.push(node.child);
        }
        if (stack.length || ambiguous || !store) return null;
        return store;
    }

    function optionalString(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "string" && value.length > 0) return {ok: true, value};
        return {ok: false, value: null};
    }

    function optionalId(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "string" && value.length > 0 && value.trim() === value) {
            return {ok: true, value};
        }
        return {ok: false, value: null};
    }

    function optionalBool(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "boolean") return {ok: true, value};
        return {ok: false, value: null};
    }

    function optionalNonNegInt(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (Number.isInteger(value) && value >= 0) return {ok: true, value};
        return {ok: false, value: null};
    }

    const store = findStore();
    if (!store) {
        return {error: "ambiguous or missing interactive session state"};
    }

    let state;
    try {
        state = store.getState();
    } catch {
        return {error: "unable to read interactive subagent state"};
    }

    if (!state || typeof state !== "object" ||
        !Number.isInteger(state.runningSubagents) || state.runningSubagents < 0 ||
        !state.tasks || typeof state.tasks !== "object" || Array.isArray(state.tasks)) {
        return {error: "invalid interactive subagent state"};
    }

    const counts = {
        running: 0,
        completed: 0,
        failed: 0,
        stopped: 0,
        other: 0,
    };
    const seenIds = new Set();
    const seenAgentIds = new Set();
    const allAgents = [];

    for (const [mapKey, task] of Object.entries(state.tasks)) {
        if (!task || typeof task !== "object" || Array.isArray(task)) {
            return {error: "invalid task record in runtime state"};
        }
        const isAgent = (task.agentId !== undefined && task.agentId !== null) ||
            (typeof task.type === "string" && task.type.includes("agent"));
        if (!isAgent) continue;

        const id = optionalId(task.id);
        if (!id.ok || id.value === null) {
            return {error: "invalid subagent identity in runtime state"};
        }
        if (mapKey !== id.value) {
            return {error: "mismatched subagent task key in runtime state"};
        }
        const agentId = optionalId(task.agentId);
        if (!agentId.ok) {
            return {error: "invalid subagent identity in runtime state"};
        }
        if (seenIds.has(id.value) || (agentId.value !== null && seenAgentIds.has(agentId.value))) {
            return {error: "duplicate subagent identity in runtime state"};
        }
        seenIds.add(id.value);
        if (agentId.value !== null) {
            seenAgentIds.add(agentId.value);
        }

        const taskType = optionalString(task.type);
        const status = optionalString(task.status);
        if (!taskType.ok || taskType.value === null || !status.ok || status.value === null) {
            return {error: "invalid subagent lifecycle state"};
        }

        const background = optionalBool(task.isBackgrounded);
        const idle = optionalBool(task.isIdle);
        const notified = optionalBool(task.notified);
        const retrieved = optionalBool(task.retrieved);
        const finalizing = optionalBool(task.finalizing);
        if (!background.ok || !idle.ok || !notified.ok || !retrieved.ok || !finalizing.ok) {
            return {error: "invalid subagent lifecycle flags"};
        }

        const agentType = optionalString(task.agentType);
        const toolUseId = optionalId(task.toolUseId);
        const ownerAgentId = optionalId(task.ownerAgentId);
        const parentAgentId = optionalId(task.parentAgentId);
        const spawnDepth = optionalNonNegInt(task.spawnDepth);
        const model = optionalString(task.model);
        if (!agentType.ok || !toolUseId.ok || !ownerAgentId.ok || !parentAgentId.ok || !spawnDepth.ok || !model.ok) {
            return {error: "invalid subagent metadata in runtime state"};
        }

        const startedAtMs = optionalNonNegInt(task.startTime);
        const endedAtMs = optionalNonNegInt(task.endTime);
        if (!startedAtMs.ok || !endedAtMs.ok) {
            return {error: "invalid subagent timestamps in runtime state"};
        }
        if (startedAtMs.value !== null && endedAtMs.value !== null && endedAtMs.value < startedAtMs.value) {
            return {error: "inconsistent subagent lifecycle timestamps"};
        }
        const durationMs = startedAtMs.value !== null && endedAtMs.value !== null
            ? endedAtMs.value - startedAtMs.value
            : null;

        let toolUseCount = {ok: true, value: null};
        let tokenCount = {ok: true, value: null};
        if (task.progress !== undefined && task.progress !== null) {
            if (typeof task.progress !== "object" || Array.isArray(task.progress)) {
                return {error: "invalid subagent progress metadata"};
            }
            toolUseCount = optionalNonNegInt(task.progress.toolUseCount);
            tokenCount = optionalNonNegInt(task.progress.tokenCount);
            if (!toolUseCount.ok || !tokenCount.ok) {
                return {error: "invalid subagent progress counters"};
            }
        }

        if (status.value === "running") counts.running += 1;
        else if (status.value === "completed") counts.completed += 1;
        else if (status.value === "failed" || status.value === "error") counts.failed += 1;
        else if (status.value === "killed" || status.value === "stopped" || status.value === "cancelled") counts.stopped += 1;
        else counts.other += 1;

        // Strictly allowlisted identity and lifecycle metadata only; never read prompt or transcript fields.
        allAgents.push({
            id: id.value,
            agent_id: agentId.value,
            task_type: taskType.value,
            agent_type: agentType.value,
            status: status.value,
            active: status.value === "running",
            background: background.value === true,
            idle: idle.value,
            notified: notified.value,
            retrieved: retrieved.value,
            finalizing: finalizing.value,
            tool_use_id: toolUseId.value,
            owner_agent_id: ownerAgentId.value,
            parent_agent_id: parentAgentId.value,
            spawn_depth: spawnDepth.value,
            model: model.value,
            started_at_ms: startedAtMs.value,
            ended_at_ms: endedAtMs.value,
            duration_ms: durationMs,
            tool_use_count: toolUseCount.value,
            token_count: tokenCount.value,
        });
    }

    allAgents.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

    let matched = allAgents;
    if (typeof filter.id === "string" && filter.id.length > 0) {
        matched = matched.filter(a => a.id === filter.id || a.agent_id === filter.id);
    }
    if (typeof filter.status === "string" && filter.status.length > 0) {
        matched = matched.filter(a => a.status === filter.status);
    }

    return {
        running: state.runningSubagents,
        total: allAgents.length,
        matched: matched.length,
        counts,
        agents: matched,
    };
}
