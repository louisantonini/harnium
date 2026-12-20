function readQueue(props) {
    const mq = props.messageQueue;
    if (!mq || typeof mq !== "object" || typeof mq.getCommandQueueSnapshot !== "function") return null;
    let snapshot;
    try { snapshot = mq.getCommandQueueSnapshot(); } catch { return null; }
    if (!Array.isArray(snapshot)) return null;

    const BAD = {};
    const opt = (v, t) => v == null ? null : (
        t === "s" ? typeof v === "string" :
        t === "b" ? typeof v === "boolean" :
        t === "n" ? typeof v === "number" && Number.isFinite(v) :
        typeof v === "string" || typeof v === "boolean"
    ) ? v : BAD;

    const KNOWN = new Set([
        "value", "preExpansionValue", "uuid", "agentId", "mode", "priority", "wait",
        "submittedAtMs", "sentAtMs", "timestamp", "inputSource", "skipSlashCommands",
        "suppressWorkflowKeyword", "drainOnly", "isMeta", "origin", "pastedContents",
        "composerEnter", "historyEntry", "promptSubmitted",
    ]);
    const SENSITIVE = /^(body|thinking|signature|system_?prompt|encrypted_?content|token|auth_?token|access_?token|refresh_?token|secret|client_?secret|password|credential|authorization|cookie|api_?key|x[-_]api[-_]key)$/i;
    const FIELDS = [
        ["preExpansionValue", "pre_expansion_text", "s"],
        ["uuid", "uuid", "s"],
        ["agentId", "agent_id", "s"],
        ["mode", "mode", "s"],
        ["priority", "priority", "s"],
        ["wait", "wait", "b"],
        ["submittedAtMs", "submitted_at_ms", "n"],
        ["sentAtMs", "sent_at_ms", "n"],
        ["timestamp", "timestamp", "s"],
        ["inputSource", "input_source", "s"],
        ["skipSlashCommands", "skip_slash_commands", "b"],
        ["suppressWorkflowKeyword", "suppress_workflow_keyword", "sb"],
        ["drainOnly", "drain_only", "b"],
        ["isMeta", "is_meta", "b"],
    ];

    const messages = [];
    for (const item of snapshot) {
        if (!item || typeof item !== "object" || Array.isArray(item) || typeof item.value !== "string") return null;
        if (item.pastedContents != null && (typeof item.pastedContents !== "object" || Array.isArray(item.pastedContents))) return null;

        const entry = {text: item.value};
        for (const [from, to, kind] of FIELDS) {
            const val = opt(item[from], kind);
            if (val === BAD) return null;
            entry[to] = val;
        }

        const redacted = [];
        let origin = null;
        if (item.origin != null) {
            if (typeof item.origin !== "object" || Array.isArray(item.origin)) return null;
            origin = {};
            for (const k of Object.keys(item.origin)) {
                const v = item.origin[k];
                if (SENSITIVE.test(k)) {
                    if (v != null) redacted.push(`origin.${k}`);
                } else if (v === null || typeof v === "string" || typeof v === "boolean" ||
                    (typeof v === "number" && Number.isFinite(v))) {
                    origin[k] = v;
                } else if (v !== undefined) {
                    redacted.push(`origin.${k}`);
                }
            }
        }

        const pasted_contents_count = item.pastedContents ? Object.keys(item.pastedContents).length : 0;
        const has_composer_enter = item.composerEnter != null;
        const has_history_entry = item.historyEntry != null;
        const has_prompt_submitted = item.promptSubmitted != null;
        if (pasted_contents_count > 0) redacted.push("pastedContents");
        if (has_composer_enter) redacted.push("composerEnter");
        if (has_history_entry) redacted.push("historyEntry");
        if (has_prompt_submitted) redacted.push("promptSubmitted");
        for (const k of Object.keys(item)) {
            if (!KNOWN.has(k) && item[k] !== undefined) redacted.push(k);
        }

        Object.assign(entry, {
            origin,
            pasted_contents_count,
            has_composer_enter,
            has_history_entry,
            has_prompt_submitted,
            redacted_fields: redacted.sort(),
        });
        messages.push(entry);
    }
    return {messages};
}
