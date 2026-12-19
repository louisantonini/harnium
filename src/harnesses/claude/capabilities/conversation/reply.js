function readReply(props) {
    const p = props;
    if (typeof p.conversationId !== "string" || !p.conversationId ||
        typeof p.turn?.getSnapshot !== "function" ||
        typeof p.transcript?.getSnapshot !== "function" ||
        typeof p.turn.stream?.previewStore?.getState !== "function") {
        return null;
    }

    const guard = p.turn.guard;
    if (!guard || typeof guard !== "object" ||
        !Number.isInteger(guard.generation) || guard.generation < 0 ||
        typeof guard.isActive !== "boolean" ||
        typeof guard.isRunning !== "boolean") {
        return null;
    }

    let turnSnap, messages, preview;
    try {
        turnSnap = p.turn.getSnapshot();
        messages = p.transcript.getSnapshot();
        preview = p.turn.stream.previewStore.getState();
    } catch {
        return null;
    }

    if (!turnSnap || typeof turnSnap !== "object" ||
        typeof turnSnap.isQueryActive !== "boolean" ||
        typeof turnSnap.isLoading !== "boolean" ||
        !Array.isArray(messages) ||
        !preview || typeof preview !== "object") {
        return null;
    }

    const rawPreview = preview.rewrite ?? preview.transformed ?? preview.raw;
    if (rawPreview !== null && rawPreview !== undefined && typeof rawPreview !== "string") {
        return null;
    }
    const streamingText = typeof rawPreview === "string" && rawPreview.length > 0 ? rawPreview : null;
    const turnActive = turnSnap.isQueryActive || turnSnap.isLoading;
    const aborted = p.turn.abortController?.signal?.aborted === true;
    const streamActive = guard.isActive && guard.isRunning && turnSnap.isQueryActive && !aborted;

    function isInterruptMarker(content) {
        if (!Array.isArray(content) || content.length !== 1) return false;
        const block = content[0];
        return block && typeof block === "object" && block.type === "text" &&
            typeof block.text === "string" && block.text.startsWith("[Request interrupted by user");
    }

    function isToolResultOnly(content) {
        return Array.isArray(content) && content.length > 0 &&
            content.every(b => b && typeof b === "object" && b.type === "tool_result");
    }

    function isUserTurn(m) {
        if (!m || typeof m !== "object" || m.type !== "user") return false;
        if (m.isMeta === true || m.isSidechain === true) return false;
        const msg = m.message;
        if (!msg || typeof msg !== "object" || msg.role !== "user") return false;
        if (m.toolUseResult !== undefined || isToolResultOnly(msg.content)) return false;
        if (isInterruptMarker(msg.content)) return false;
        return typeof msg.content === "string" || Array.isArray(msg.content);
    }

    let turnIndex = 0;
    let lastUserIdx = -1;
    for (let i = 0; i < messages.length; i++) {
        if (isUserTurn(messages[i])) {
            turnIndex++;
            lastUserIdx = i;
        }
    }

    // Collect assistant message IDs from earlier turns so stale stream IDs cannot be misattributed.
    const priorAssistantIds = new Set();
    for (let i = 0; i < lastUserIdx; i++) {
        const m = messages[i];
        if (!m || typeof m !== "object" || m.type !== "assistant") continue;
        const id = m.message?.id;
        if (typeof id === "string" && id.length > 0) priorAssistantIds.add(id);
    }

    // Scan messages strictly after the latest real user prompt.
    const groups = [];
    const byId = new Map();
    const completedAssistantIds = new Set();
    let interrupted = false;
    let sawTurnDuration = false;
    if (lastUserIdx >= 0) {
        for (let i = lastUserIdx + 1; i < messages.length; i++) {
            const m = messages[i];
            if (!m || typeof m !== "object") continue;
            if (m.isSidechain === true || m.isMeta === true) continue;
            if (m.type === "user" && isInterruptMarker(m.message?.content)) {
                interrupted = true;
                continue;
            }
            if (m.type === "system" && m.subtype === "turn_duration") {
                sawTurnDuration = true;
                continue;
            }
            if (m.type !== "assistant" || m.isApiErrorMessage === true) continue;
            const msg = m.message;
            if (!msg || typeof msg !== "object" || msg.role !== "assistant" || !Array.isArray(msg.content)) {
                return null;
            }
            const texts = [];
            for (const block of msg.content) {
                if (block && typeof block === "object" && block.type === "text" && typeof block.text === "string") {
                    if (block.text.length > 0) texts.push(block.text);
                }
            }
            const id = typeof msg.id === "string" && msg.id.length > 0 ? msg.id : null;
            const stop = typeof msg.stop_reason === "string" && msg.stop_reason.length > 0 ? msg.stop_reason : null;
            let group = id !== null ? byId.get(id) : null;
            if (!group) {
                group = {id, texts: [], stopReason: null};
                groups.push(group);
                if (id !== null) byId.set(id, group);
            }
            for (const t of texts) group.texts.push(t);
            if (stop !== null) {
                group.stopReason = stop;
                if (id !== null) completedAssistantIds.add(id);
            }
            sawTurnDuration = false;
        }
    }

    const inFlightId = typeof p.turn.stream._inFlightMessageId === "string" &&
        p.turn.stream._inFlightMessageId.length > 0
        ? p.turn.stream._inFlightMessageId
        : null;

    // Only trust previewStore while the turn guard is actively running, not stopped/aborted,
    // and bound to a live in-flight message that does not belong to an earlier or completed message.
    if (streamingText !== null &&
        streamActive &&
        preview.stopped !== true &&
        inFlightId !== null &&
        !priorAssistantIds.has(inFlightId) &&
        !completedAssistantIds.has(inFlightId)) {
        return {
            status: "partial",
            text: streamingText,
            message_id: inFlightId,
            stop_reason: null,
            turn_active: true,
            turn_index: turnIndex,
        };
    }

    if (lastUserIdx < 0) {
        return {
            status: "absent",
            text: null,
            message_id: null,
            stop_reason: null,
            turn_active: turnActive,
            turn_index: 0,
        };
    }

    let latest = null;
    for (let i = groups.length - 1; i >= 0; i--) {
        if (groups[i].texts.length > 0) {
            latest = groups[i];
            break;
        }
    }

    // While a turn is active without an active preview, only an intermediate tool_use message
    // from an unfinished, non-interrupted turn can be attributed; otherwise fail closed to absent
    // to prevent stale attribution across completed, stopped, interrupted, or resumed turns.
    if (turnActive) {
        if (sawTurnDuration || interrupted || !latest || latest.stopReason !== "tool_use") {
            return {
                status: "absent",
                text: null,
                message_id: null,
                stop_reason: null,
                turn_active: true,
                turn_index: turnIndex,
            };
        }
        return {
            status: "partial",
            text: latest.texts.join("\n\n"),
            message_id: latest.id,
            stop_reason: latest.stopReason,
            turn_active: true,
            turn_index: turnIndex,
        };
    }

    if (!latest) {
        return {
            status: "absent",
            text: null,
            message_id: null,
            stop_reason: null,
            turn_active: false,
            turn_index: turnIndex,
        };
    }

    const completed = !interrupted &&
        turnSnap.lastTurnEnd !== "stopped" &&
        latest.stopReason !== null &&
        latest.stopReason !== "tool_use";

    return {
        status: completed ? "completed" : "partial",
        text: latest.texts.join("\n\n"),
        message_id: latest.id,
        stop_reason: latest.stopReason,
        turn_active: false,
        turn_index: turnIndex,
    };
}
