function queueObserve() {
    const renderer = this;
    const stack = [renderer.container.current];
    let mq = null;
    let ambiguous = false;
    let steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object" && p.messageQueue?.getCommandQueueSnapshot) {
            if (mq && mq !== p.messageQueue) ambiguous = true;
            mq = p.messageQueue;
        }
        stack.push(node.child);
    }
    if (stack.length || ambiguous || !mq) return {error: "ambiguous or missing message queue"};
    if (typeof mq.subscribe !== "function") return {error: "queue subscription unavailable"};

    function snapshot() {
        let raw;
        try { raw = mq.getCommandQueueSnapshot(); } catch { return null; }
        if (!Array.isArray(raw)) return null;
        const messages = [];
        for (const item of raw) {
            if (!item || typeof item !== "object" || typeof item.value !== "string" ||
                (item.wait !== undefined && typeof item.wait !== "boolean")) {
                return null;
            }
            messages.push({text: item.value, wait: item.wait === true});
        }
        return messages;
    }

    function same(a, b) {
        return a.length === b.length && a.every((m, i) => m.text === b[i].text && m.wait === b[i].wait);
    }

    if (!snapshot()) return {error: "invalid queue snapshot"};

    let pending, lease, wake, last, unsubscribe, closeReason;
    const queue = [];

    function close(reason = "subscription ended") {
        if (closeReason) return;
        closeReason = reason;
        clearTimeout(lease);
        clearTimeout(wake);
        const unsub = unsubscribe;
        unsubscribe = null;
        try { unsub?.(); } catch { /* Keep listener errors out of the host. */ }
        pending?.({error: reason});
    }

    function push() {
        if (closeReason) return;
        const messages = snapshot();
        if (!messages) {
            close("invalid queue snapshot");
            return;
        }
        if (last && same(last, messages)) return;
        const item = {event: last ? "change" : "snapshot", messages};
        last = messages;
        if (pending) pending(item);
        else if (queue.length < 128) queue.push(item);
        else close("subscription queue overflow");
    }

    function renew() {
        clearTimeout(lease);
        lease = setTimeout(() => close("subscription lease expired"), 3000);
    }

    function next() {
        if (closeReason) return Promise.resolve({error: closeReason});
        renew();
        if (queue.length) return Promise.resolve(queue.shift());
        return new Promise(resolve => {
            pending = item => {clearTimeout(wake); pending = null; resolve(item);};
            // Renew a bounded lease without reading the queue state.
            wake = setTimeout(() => pending({heartbeat: true}), 750);
        });
    }

    renew();
    unsubscribe = mq.subscribe(push);
    if (typeof unsubscribe !== "function") {
        clearTimeout(lease);
        return {error: "queue unsubscribe unavailable"};
    }
    if (closeReason) {
        try { unsubscribe(); } catch { /* Already closed during subscribe. */ }
    } else {
        push();
    }
    if (closeReason) return {error: closeReason};
    return {next, close, listener: push};
}
