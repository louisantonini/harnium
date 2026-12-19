function readReply(props) {
    const p = props;
    if (typeof p.conversationId !== "string" || !p.conversationId ||
        typeof p.turn?.getSnapshot !== "function" ||
        typeof p.transcript?.getSnapshot !== "function" ||
        typeof p.turn.stream?.previewStore?.getState !== "function") {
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

    const inFlightId = typeof p.turn.stream._inFlightMessageId === "string" &&
        p.turn.stream._inFlightMessageId.length > 0
        ? p.turn.stream._inFlightMessageId
        : null;

    if (streamingText !== null) {
        const effectiveTurn = Number.isInteger(turnSnap.submitCount) && turnSnap.submitCount > turnIndex
            ? turnSnap.submitCount
            : turnIndex;
        return {
            status: "partial",
            text: streamingText,
            message_id: inFlightId,
            stop_reason: null,
            turn_active: turnActive,
            turn_index: effectiveTurn,
        };
    }

    // If a newly submitted turn is active and not yet appended to the transcript,
    // do not attribute an answer from an earlier turn.
    if (turnActive && Number.isInteger(turnSnap.submitCount) && turnSnap.submitCount > turnIndex) {
        return {
            status: "absent",
            text: null,
            message_id: null,
            stop_reason: null,
            turn_active: true,
            turn_index: turnSnap.submitCount,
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

    // Scan messages strictly after the latest real user prompt.
    const groups = [];
    const byId = new Map();
    let interrupted = false;
    let sawTurnDurationAfterAssistant = false;
    for (let i = lastUserIdx + 1; i < messages.length; i++) {
        const m = messages[i];
        if (!m || typeof m !== "object") continue;
        if (m.isSidechain === true || m.isMeta === true) continue;
        if (m.type === "user" && isInterruptMarker(m.message?.content)) {
            interrupted = true;
            continue;
        }
        if (m.type === "system" && m.subtype === "turn_duration" && groups.length > 0) {
            sawTurnDurationAfterAssistant = true;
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
        if (stop !== null) group.stopReason = stop;
        sawTurnDurationAfterAssistant = false;
    }

    // If a new turn is active after a completed turn_duration marker, avoid stale attribution.
    if (turnActive && sawTurnDurationAfterAssistant) {
        return {
            status: "absent",
            text: null,
            message_id: null,
            stop_reason: null,
            turn_active: true,
            turn_index: turnIndex,
        };
    }

    let latest = null;
    for (let i = groups.length - 1; i >= 0; i--) {
        if (groups[i].texts.length > 0) {
            latest = groups[i];
            break;
        }
    }

    if (!latest) {
        return {
            status: "absent",
            text: null,
            message_id: null,
            stop_reason: null,
            turn_active: turnActive,
            turn_index: turnIndex,
        };
    }

    const completed = !turnActive &&
        !interrupted &&
        turnSnap.lastTurnEnd !== "stopped" &&
        preview.stopped !== true &&
        latest.stopReason !== null &&
        latest.stopReason !== "tool_use";

    return {
        status: completed ? "completed" : "partial",
        text: latest.texts.join("\n\n"),
        message_id: latest.id,
        stop_reason: latest.stopReason,
        turn_active: turnActive,
        turn_index: turnIndex,
    };
}
