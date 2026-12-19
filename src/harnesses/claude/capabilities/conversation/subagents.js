function readSubagents(props) {
    const p = props;
    if (!("session" in p) || !("messageQueue" in p) || typeof p.store?.getState !== "function") {
        return null;
    }
    let state;
    try {
        state = p.store.getState();
    } catch {
        return null;
    }
    if (!state || typeof state !== "object" ||
        !Number.isInteger(state.runningSubagents) || state.runningSubagents < 0 ||
        !state.tasks || typeof state.tasks !== "object" || Array.isArray(state.tasks)) {
        return null;
    }
    const subagents = [];
    for (const task of Object.values(state.tasks)) {
        if (!task || typeof task !== "object") continue;
        const isAgent = typeof task.agentId === "string" ||
            (typeof task.type === "string" && task.type.includes("agent"));
        if (!isAgent || task.status !== "running") continue;
        if (typeof task.id !== "string" || typeof task.type !== "string") {
            return null;
        }
        const item = {
            id: task.id,
            type: task.type,
            status: task.status,
            background: task.isBackgrounded === true,
        };
        if (typeof task.description === "string") {
            item.description = task.description;
        }
        if (typeof task.agentType === "string") {
            item.agent_type = task.agentType;
        }
        if (typeof task.toolUseId === "string") {
            item.tool_use_id = task.toolUseId;
        }
        subagents.push(item);
    }
    subagents.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    return {running: state.runningSubagents, subagents};
}
