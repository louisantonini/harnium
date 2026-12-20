async function steerTurn(input) {
    const renderer = this;
    const text = typeof input?.text === "string" ? input.text : "";
    if (!text.trim() || text.trimStart().startsWith("/") || text.trimStart().startsWith("!") || text.includes("\0")) {
        return {error: "expected plain prompt text"};
    }
    const expectedGeneration = input?.generation;
    if (expectedGeneration !== undefined && (!Number.isInteger(expectedGeneration) || expectedGeneration <= 0)) {
        return {error: "expected a positive turn generation"};
    }

    const stack = [renderer.container.current];
    let turn = null;
    let queue = null;
    let draft = null;
    let steps = 0;
    let ambiguous = false;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object") {
            if ("promptMounted" in p && "toolProgress" in p && typeof p.turn?.getSnapshot === "function") {
                if (turn !== null && turn !== p.turn) ambiguous = true;
                turn = p.turn;
            }
            if (typeof p.messageQueue?.getCommandQueueSnapshot === "function") {
                if (queue !== null && queue !== p.messageQueue) ambiguous = true;
                queue = p.messageQueue;
            }
            if (p.focus === true && p.onSubmit && p.onChangeCursorOffset && p.getInputMode && p.getPastedContents) {
                if (draft !== null && draft.onSubmit !== p.onSubmit) ambiguous = true;
                draft = p;
            }
        }
        stack.push(node.child);
    }
    if (stack.length || ambiguous || !turn || !queue) {
        return {error: "missing or ambiguous active turn or message queue"};
    }
    if (!draft || draft.getInputMode() !== "prompt" || Object.keys(draft.getPastedContents() ?? {}).length) {
        return {error: "requires a focused prompt without attachments"};
    }
    if (draft.value !== "" || draft.cursorOffset !== 0) {
        return {error: "requires an empty draft"};
    }

    const guard = turn.guard;
    if (!guard || typeof guard !== "object") {
        return {error: "turn guard unavailable"};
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
    if (!guard.isActive || !guard.isRunning || snap.isQueryActive !== true || snap.isLoading !== true) {
        return {error: "no active turn"};
    }
    if (expectedGeneration !== undefined && generation !== expectedGeneration) {
        return {error: `turn generation mismatch (expected ${expectedGeneration}, active ${generation})`};
    }
    if (snap.stopWaitPending === true) {
        return {error: "turn stop already pending"};
    }
    if (snap.isExternalLoading === true) {
        return {error: "external loading turn is not supported"};
    }

    const host = turn._host;
    if (!host || typeof host !== "object" || typeof host.onSubmit !== "function") {
        return {error: "turn submit host unavailable"};
    }
    if (host.elicitationShowing === true) {
        return {error: "cannot steer while elicitation is showing"};
    }
    if (host.activeRemote?.isRemoteMode === true) {
        return {error: "remote mode turns are not supported"};
    }

    const ac = turn.abortController;
    if (!ac || typeof ac !== "object" || ac.signal?.aborted !== false) {
        return {error: "active turn has no live abort controller"};
    }

    if (typeof queue.subscribe !== "function") {
        return {error: "queue subscription unavailable"};
    }

    let beforeRaw;
    try {
        beforeRaw = queue.getCommandQueueSnapshot();
    } catch {
        return {error: "queue snapshot unavailable"};
    }
    if (!Array.isArray(beforeRaw)) {
        return {error: "invalid queue snapshot"};
    }
    const beforeUuids = new Set();
    for (const item of beforeRaw) {
        if (item && typeof item === "object" && typeof item.uuid === "string") {
            beforeUuids.add(item.uuid);
        }
    }

    const trimmed = text.trim();
    let admitted = null;

    function checkItems(items) {
        if (!Array.isArray(items)) return;
        for (const item of items) {
            if (!item || typeof item !== "object") continue;
            if (typeof item.uuid !== "string" || beforeUuids.has(item.uuid)) continue;
            if (item.mode === "prompt" &&
                item.wait !== true &&
                item.priority === "next" &&
                (item.value === text || item.value === trimmed)) {
                admitted = item;
                return;
            }
        }
    }

    let unsubscribe = null;
    try {
        unsubscribe = queue.subscribe(() => {
            if (admitted) return;
            try {
                checkItems(queue.getCommandQueueSnapshot());
            } catch {
                // Ignore transient read errors while observing admission.
            }
        });
        await host.onSubmit(
            text,
            {clearBuffer() {}, setCursorOffset() {}, resetHistory() {}},
            {
                inputModeOverride: "prompt",
                pastedContentsOverride: {},
                wait: false,
                fromKeybinding: true,
            }
        );
    } catch {
        return {error: "turn steer outcome unknown, inspect before retrying"};
    } finally {
        try {
            unsubscribe?.();
        } catch {
            // Keep cleanup errors out of the host.
        }
    }

    let afterRaw;
    try {
        afterRaw = queue.getCommandQueueSnapshot();
    } catch {
        return {error: "turn steer outcome unknown, inspect before retrying"};
    }
    if (!Array.isArray(afterRaw)) {
        return {error: "turn steer outcome unknown, inspect before retrying"};
    }
    if (!admitted) {
        checkItems(afterRaw);
    }

    if (ac.signal?.aborted === true || guard.generation !== generation) {
        return {error: "turn was interrupted or advanced during steer"};
    }
    if (!admitted) {
        return {error: "turn steer rejected or outcome unknown"};
    }

    return {
        accepted: true,
        requested_delivery: "mid_turn",
        generation,
        wait: false,
        queue_length: afterRaw.length,
    };
}
