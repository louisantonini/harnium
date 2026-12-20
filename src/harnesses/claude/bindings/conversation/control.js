function control(input) {
    const renderer = this;
    function find() {
        const stack = [renderer.container.current];
        const targets = {};
        let steps = 0;
        function add(name, value) {
            if (targets[name] && targets[name] !== value) targets.ambiguous = true;
            targets[name] = value;
        }
        while (stack.length && ++steps <= 10000) {
            const node = stack.pop();
            if (!node) continue;
            stack.push(node.sibling);
            const p = node.memoizedProps;
            if (p && typeof p === "object") {
                if (p.turn?.getSnapshot && "promptMounted" in p) add("turn", p.turn);
                if (p.messageQueue?.getCommandQueueSnapshot) add("queue", p.messageQueue);
                if (p.value?.runAction && p.value?.hasHandler) add("chat", p.value);
                if (p.focus === true && p.onSubmit && p.onChangeCursorOffset && p.getInputMode && p.getPastedContents) {
                    if (!targets.draft || targets.draft.onSubmit !== p.onSubmit) add("draft", p);
                    // The inner text field repeats composer props.
                    if (input.kind !== "hold") continue;
                }
            }
            const el = node.stateNode;
            if (el?.attributes && "textEntry" in el.attributes && el._eventHandlers?.onKeyDown)
                add("field", el._eventHandlers);
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }
    const ui = find();
    if (!ui?.turn) return {error:"ambiguous or missing turn"};
    if (input.kind === "observe") return observe(ui.turn);
    const draft = ui.draft;
    if (!draft || draft.getInputMode() !== "prompt" || Object.keys(draft.getPastedContents() ?? {}).length)
        return {error:"requires a focused prompt without attachments"};
    if (draft.value !== input.expected) return {error:"draft changed"};
    if (input.expectedCursor !== undefined && draft.cursorOffset !== input.expectedCursor)
        return {error:"cursor moved"};
    if (input.kind === "hold") return hold(ui.field);
    const turn = ui.turn.getSnapshot();
    if (input.kind !== "edit" && input.kind !== "cursor" && (turn.isQueryActive || turn.isLoading ||
        ui.queue?.getCommandQueueSnapshot().length !== 0 || !ui.chat?.hasHandler("chat:submit")))
        return {error:"requires idle chat with an empty queue"};
    if (input.kind === "submit") {
        if (draft.cursorOffset !== input.expected.length) return {error:"cursor moved"};
        return {accepted:ui.chat.runAction("chat:submit") === true};
    }
    const cursor = input.cursor ?? input.text?.length;
    const target = input.kind === "cursor" ? draft.value : input.text;
    if (!Number.isInteger(cursor) || cursor < 0 || cursor > target.length)
        return {error:"cursor offset out of range"};
    const code = target.charCodeAt(cursor);
    if (code >= 0xDC00 && code <= 0xDFFF) return {error:"cursor offset splits UTF-16 surrogate pair"};
    if (input.kind === "cursor") {
        if (typeof draft.onChangeCursorOffset !== "function") return {error:"cursor is not movable"};
        draft.onChangeCursorOffset(cursor);
        return {edited:true};
    }
    if (typeof draft.onChange !== "function") return {error:"draft is not editable"};
    draft.onChange(input.text);
    draft.onChangeCursorOffset(cursor);
    return {edited:true};

    function hold(field) {
        if (!field || field.onKeyDown.harnctlHold) return {error:"no unique unguarded text field"};
        const original = field.onKeyDown;
        const key = input.key || "return";
        const wantShift = input.modifier === "shift";
        const wantMeta = input.modifier === "meta";
        let pending, lease, wake, result, closed = false;
        function close(reason) {
            if (closed) return;
            closed = true;
            clearTimeout(timer);
            clearInterval(watch);
            clearTimeout(lease);
            clearTimeout(wake);
            if (field.onKeyDown === guard) field.onKeyDown = original;
            result = {event:reason};
            if (pending) pending(result);
        }
        function matchesDraft() {
            const current = find();
            return current?.field === field && current.draft?.value === input.expected &&
                current.draft.getInputMode() === "prompt";
        }
        function guard(event) {
            if (event.name === key && !event.ctrl && Boolean(event.shift) === wantShift &&
                Boolean(event.meta) === wantMeta && !event.defaultPrevented) {
                if (matchesDraft()) {
                    event.preventDefault();
                    event.stopImmediatePropagation?.();
                    close("held");
                    return;
                }
                close("changed");
            }
            return original.call(this, event);
        }
        function renew() {
            clearTimeout(lease);
            lease = setTimeout(() => close("closed"), 1500);
        }
        function next() {
            if (result) return Promise.resolve(result);
            renew();
            return new Promise(resolve => {
                pending = item => {clearTimeout(wake); pending = null; resolve(item);};
                wake = setTimeout(() => pending?.({heartbeat:true}), 400);
            });
        }
        guard.harnctlHold = true;
        const timer = setTimeout(() => close("expired"), input.timeout);
        const watch = setInterval(() => {
            if (field.onKeyDown !== guard || !matchesDraft()) close("changed");
        }, 50);
        renew();
        field.onKeyDown = guard;
        return {next, close:()=>close("closed")};
    }

    function observe(turn) {
        if (typeof turn.subscribe !== "function") return {error:"turn subscription unavailable"};
        const readTurn = TURN_SNAPSHOT;
        const snapshot = () => readTurn({promptMounted: true, toolProgress: {}, turn});
        if (!snapshot()) return {error:"invalid turn snapshot"};
        let pending, lease, wake, lastJson, unsubscribe, closeReason;
        const queue = [];
        function close(reason = "subscription ended") {
            if (closeReason) return;
            closeReason = reason;
            clearTimeout(lease);
            clearTimeout(wake);
            const unsub = unsubscribe;
            unsubscribe = null;
            try { unsub?.(); } catch { /* Keep listener errors out of the host. */ }
            pending?.({error:reason});
        }
        function push() {
            if (closeReason) return;
            const state = snapshot();
            if (!state || typeof state.query_active !== "boolean") {
                close("invalid turn snapshot");
                return;
            }
            const encoded = JSON.stringify(state);
            if (lastJson !== undefined && lastJson === encoded) return;
            const item = {event:lastJson !== undefined ? "change" : "snapshot", ...state};
            lastJson = encoded;
            if (pending) pending(item);
            else if (queue.length < 128) queue.push(item);
            else close("subscription queue overflow");
        }
        function renew() {
            clearTimeout(lease);
            lease = setTimeout(() => close("subscription lease expired"), 3000);
        }
        function next() {
            if (closeReason) return Promise.resolve({error:closeReason});
            renew();
            if (queue.length) return Promise.resolve(queue.shift());
            return new Promise(resolve => {
                pending = item => {clearTimeout(wake); pending = null; resolve(item);};
                // Renew a bounded lease without reading the turn state.
                wake = setTimeout(() => pending({heartbeat:true}), 750);
            });
        }
        renew();
        unsubscribe = turn.subscribe(push);
        if (typeof unsubscribe !== "function") {
            clearTimeout(lease);
            return {error:"turn unsubscribe unavailable"};
        }
        if (closeReason) {
            try { unsubscribe(); } catch { /* Already closed during subscribe. */ }
        } else {
            push();
        }
        if (closeReason) return {error:closeReason};
        return {next,close,listener:push};
    }
}
