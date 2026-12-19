function readTurnActive(props) {
    const p = props;
    if (!("promptMounted" in p) || !("toolProgress" in p) || typeof p.turn?.getSnapshot !== "function") {
        return null;
    }
    const turn = p.turn;
    const guard = turn.guard;
    if (!guard || typeof guard !== "object") return null;
    let snap;
    try {
        snap = turn.getSnapshot();
    } catch {
        return null;
    }
    if (!snap || typeof snap !== "object" ||
        typeof snap.isQueryActive !== "boolean" ||
        typeof snap.isLoading !== "boolean" ||
        !Number.isInteger(snap.submitCount) ||
        snap.submitCount < 0) {
        return null;
    }
    const generation = guard.generation;
    if (!Number.isInteger(generation) || generation < 0) return null;
    if (typeof guard.isActive !== "boolean" || typeof guard.isRunning !== "boolean") return null;
    if (snap.lastTurnEnd !== null && snap.lastTurnEnd !== undefined && typeof snap.lastTurnEnd !== "string") {
        return null;
    }
    const last_turn_end = typeof snap.lastTurnEnd === "string" ? snap.lastTurnEnd : null;
    const active = guard.isActive && guard.isRunning && snap.isQueryActive;
    const host = turn._host;
    const ac = turn.abortController;
    const interruptible = active &&
        generation > 0 &&
        snap.stopWaitPending !== true &&
        snap.isExternalLoading !== true &&
        typeof turn.cancel === "function" &&
        !!host && typeof host === "object" &&
        host.elicitationShowing !== true &&
        host.activeRemote?.isRemoteMode !== true &&
        !!ac && typeof ac === "object" &&
        ac.signal?.aborted === false;
    return {
        active,
        generation,
        interruptible,
        submit_count: snap.submitCount,
        last_turn_end,
    };
}
