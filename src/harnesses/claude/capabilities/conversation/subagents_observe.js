function subagentsObserve() {
    const renderer = this;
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
    if (stack.length || ambiguous || !store) return {error: "ambiguous or missing app store"};
    if (typeof store.subscribe !== "function") return {error: "subagent subscription unavailable"};

    function readRunning() {
        let state;
        try {
            state = store.getState();
        } catch {
            return null;
        }
        if (!state || typeof state !== "object" ||
            !Number.isInteger(state.runningSubagents) || state.runningSubagents < 0) {
            return null;
        }
        return state.runningSubagents;
    }

    if (readRunning() === null) return {error: "invalid subagent count snapshot"};

    let pending, lease, wake, last, unsubscribe, closed = false;
    const queue = [];

    function close(reason = "subscription ended") {
        if (closed) return;
        closed = true;
        clearTimeout(lease);
        clearTimeout(wake);
        const unsub = unsubscribe;
        unsubscribe = null;
        unsub?.();
        pending?.({error: reason});
    }

    function push() {
        if (closed) return;
        const running = readRunning();
        if (running === null) {
            close("invalid subagent count snapshot");
            return;
        }
        if (last !== undefined && last === running) return;
        const item = {event: last === undefined ? "snapshot" : "change", running};
        last = running;
        if (pending) pending(item);
        else if (queue.length < 128) queue.push(item);
        else close("subscription queue overflow");
    }

    function renew() {
        clearTimeout(lease);
        lease = setTimeout(() => close("subscription lease expired"), 3000);
    }

    function next() {
        if (closed) return Promise.resolve({error: "subscription ended"});
        renew();
        if (queue.length) return Promise.resolve(queue.shift());
        return new Promise(resolve => {
            pending = item => {clearTimeout(wake); pending = null; resolve(item);};
            // Renew a bounded lease without reading the store state.
            wake = setTimeout(() => pending({heartbeat: true}), 750);
        });
    }

    renew();
    unsubscribe = store.subscribe(push);
    if (typeof unsubscribe !== "function") {
        clearTimeout(lease);
        return {error: "subagent unsubscribe unavailable"};
    }
    push();
    if (closed) return {error: "invalid subagent count snapshot"};
    return {next, close, listener: push};
}
