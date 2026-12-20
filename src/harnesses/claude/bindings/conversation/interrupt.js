function interruptTurn(input) {
    const renderer = this;
    const expected = input?.generation;
    if (!Number.isInteger(expected) || expected <= 0) {
        return {error: "expected a positive turn generation"};
    }
    const stack = [renderer.container.current];
    let turn = null;
    let steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object" && "promptMounted" in p && "toolProgress" in p &&
            typeof p.turn?.getSnapshot === "function") {
            if (turn !== null && turn !== p.turn) {
                return {error: "ambiguous turn controller"};
            }
            turn = p.turn;
            continue;
        }
        stack.push(node.child);
    }
    if (stack.length || !turn) {
        return {error: "missing or ambiguous turn controller"};
    }
    const guard = turn.guard;
    if (!guard || typeof guard !== "object" || typeof turn.cancel !== "function") {
        return {error: "turn cancellation unavailable"};
    }
    const generation = guard.generation;
    if (!Number.isInteger(generation) || generation <= 0) {
        return {error: "no active turn"};
    }
    let snap;
    try {
        snap = turn.getSnapshot();
    } catch {
        return {error: "turn snapshot unavailable"};
    }
    if (!snap || typeof snap !== "object") {
        return {error: "turn snapshot unavailable"};
    }
    if (!guard.isActive || !guard.isRunning || snap.isQueryActive !== true) {
        return {error: "no active turn"};
    }
    if (generation !== expected) {
        return {error: `turn generation mismatch (expected ${expected}, active ${generation})`};
    }
    if (snap.stopWaitPending === true) {
        return {error: "turn stop already pending"};
    }
    if (snap.isExternalLoading === true) {
        return {error: "external loading turn is not supported"};
    }
    const host = turn._host;
    if (!host || typeof host !== "object") {
        return {error: "turn host unavailable"};
    }
    if (host.elicitationShowing === true) {
        return {error: "cannot interrupt while elicitation is showing"};
    }
    if (host.activeRemote?.isRemoteMode === true) {
        return {error: "remote mode turns are not supported"};
    }
    const ac = turn.abortController;
    if (!ac || typeof ac !== "object" || ac.signal?.aborted !== false) {
        return {error: "active turn has no live abort controller"};
    }
    const accepted = turn.cancel();
    if (accepted !== true) {
        return {error: "turn cancellation was rejected"};
    }
    if (ac.signal?.aborted !== true) {
        return {error: "turn abort signal was not triggered"};
    }
    return {cancelled: true, generation};
}
