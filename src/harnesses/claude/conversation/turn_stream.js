function readTurnStream(props) {
    const p = props;
    if (!("promptMounted" in p) || !("toolProgress" in p) ||
        typeof p.turn?.stream?.getSnapshot !== "function") {
        return null;
    }
    let s;
    try {
        s = p.turn.stream.getSnapshot();
    } catch {
        return null;
    }
    if (!s || typeof s !== "object" || !Array.isArray(s.streamingToolUses)) {
        return null;
    }
    const tool_uses = [];
    for (const entry of s.streamingToolUses) {
        const block = entry?.contentBlock;
        if (!entry || typeof entry !== "object" || !Number.isInteger(entry.index) ||
            !block || typeof block !== "object" ||
            typeof block.id !== "string" || typeof block.name !== "string") {
            return null;
        }
        tool_uses.push({index: entry.index, id: block.id, name: block.name});
    }
    let thinking = null;
    if (s.streamingThinking !== null && s.streamingThinking !== undefined) {
        const t = s.streamingThinking;
        if (typeof t !== "object" || typeof t.thinking !== "string" ||
            typeof t.isStreaming !== "boolean") {
            return null;
        }
        thinking = {text: t.thinking, streaming: t.isStreaming};
    }
    return {tool_uses, thinking};
}
