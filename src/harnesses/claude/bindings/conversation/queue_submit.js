function queueSubmit(input) {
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
                    continue;
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    function snapshotQueue(mq) {
        if (!mq || typeof mq.getCommandQueueSnapshot !== "function") return null;
        const raw = mq.getCommandQueueSnapshot();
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

    function sameQueue(a, b) {
        return Array.isArray(a) && Array.isArray(b) && a.length === b.length &&
            a.every((m, i) => m.text === b[i].text && m.wait === b[i].wait);
    }

    const ui = find();
    if (!ui?.turn || !ui.queue || !ui.chat) return {error: "ambiguous or missing chat queue UI"};
    const draft = ui.draft;
    if (!draft || draft.getInputMode() !== "prompt" || Object.keys(draft.getPastedContents() ?? {}).length)
        return {error: "requires a focused prompt without attachments"};
    const turn = ui.turn.getSnapshot();
    const before = snapshotQueue(ui.queue);
    if (!before) return {error: "invalid queue snapshot"};

    if (input.kind === "prepare") {
        if (draft.value !== "" || draft.cursorOffset !== 0)
            return {error: "requires an empty draft"};
        if (!turn.isQueryActive)
            return {error: "requires busy chat"};
        if (before.length !== input.expectedQueueLength)
            return {error: "queue length mismatch"};
        if (!ui.chat.hasHandler("chat:queueSubmit"))
            return {error: "queue submit action unavailable"};
        if (typeof draft.onChange !== "function" || typeof draft.onChangeCursorOffset !== "function")
            return {error: "draft is not editable"};
        draft.onChange(input.text);
        draft.onChangeCursorOffset(input.text.length);
        return {edited: true, queue: before};
    }

    if (input.kind === "submit") {
        if (draft.value !== input.expected)
            return {error: "draft changed, no queue submit attempted"};
        if (draft.cursorOffset !== input.expected.length)
            return {error: "cursor moved, no queue submit attempted"};
        function restoreDraft() {
            if (typeof draft.onChange === "function" && typeof draft.onChangeCursorOffset === "function") {
                draft.onChange("");
                draft.onChangeCursorOffset(0);
            }
        }
        if (!turn.isQueryActive) {
            restoreDraft();
            return {error: "turn became idle, no queue submit attempted"};
        }
        if (!sameQueue(before, input.expectedQueue)) {
            restoreDraft();
            return {error: "queue changed, no queue submit attempted"};
        }
        if (!ui.chat.hasHandler("chat:queueSubmit")) {
            restoreDraft();
            return {error: "queue submit action unavailable"};
        }
        const accepted = ui.chat.runAction("chat:queueSubmit") === true;
        const after = snapshotQueue(ui.queue);
        if (!accepted || !after || after.length !== before.length + 1) {
            return {error: "queue submit outcome unknown, inspect before retrying"};
        }
        for (let i = 0; i < before.length; i++) {
            if (after[i].text !== before[i].text || after[i].wait !== before[i].wait) {
                return {error: "queue submit outcome unknown, inspect before retrying"};
            }
        }
        const appended = after[before.length];
        if ((appended.text !== input.expected && appended.text !== input.expected.trim()) || appended.wait !== true) {
            return {error: "queue submit outcome unknown, inspect before retrying"};
        }
        return {accepted: true, delivery: "queued", wait: true, queue_length: after.length};
    }

    return {error: "unsupported queue submit phase"};
}
