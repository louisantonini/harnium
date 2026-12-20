function readContext() {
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
                if ("session" in p && "messageQueue" in p && typeof p.store?.getState === "function") {
                    add("store", p.store);
                    add("session", p.session);
                }
                if (p.turn?.getSnapshot && "promptMounted" in p) {
                    add("turn", p.turn);
                }
                if (typeof p.transcript?.getSnapshot === "function") {
                    add("transcript", p.transcript);
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    function nonNegInt(value) {
        return Number.isInteger(value) && value >= 0 ? value : null;
    }

    function posInt(value) {
        return Number.isInteger(value) && value > 0 ? value : null;
    }

    function optionalNonEmptyString(value) {
        return typeof value === "string" && value.length > 0 ? value : null;
    }

    const ui = find();
    if (!ui?.store || !ui.session || !ui.turn || !ui.transcript) {
        return {error: "ambiguous or missing interactive session state"};
    }

    if (typeof ui.session.requestJournal?.lastMainThreadContextTokens !== "function" ||
        typeof ui.session.requestJournal?.pendingPostCompaction !== "function" ||
        typeof ui.session.costLedger?.modelUsage !== "function") {
        return {error: "interactive context runtime interfaces unavailable"};
    }

    let state, turnSnap, messages, journalTokens, pendingPostCompaction, modelUsage;
    try {
        state = ui.store.getState();
        turnSnap = ui.turn.getSnapshot();
        messages = ui.transcript.getSnapshot();
        journalTokens = ui.session.requestJournal.lastMainThreadContextTokens();
        pendingPostCompaction = ui.session.requestJournal.pendingPostCompaction();
        modelUsage = ui.session.costLedger.modelUsage();
    } catch {
        return {error: "unable to read interactive context state"};
    }

    if (!state || typeof state !== "object" ||
        !turnSnap || typeof turnSnap !== "object" ||
        typeof turnSnap.isQueryActive !== "boolean" ||
        typeof turnSnap.isLoading !== "boolean" ||
        typeof turnSnap.isIdleCompacting !== "boolean" ||
        !Array.isArray(messages) ||
        typeof pendingPostCompaction !== "boolean" ||
        !modelUsage || typeof modelUsage !== "object" || Array.isArray(modelUsage)) {
        return {error: "invalid interactive context state"};
    }

    if (journalTokens !== null && journalTokens !== undefined && nonNegInt(journalTokens) === null) {
        return {error: "invalid journal context token count"};
    }
    const validJournalTokens = journalTokens === null || journalTokens === undefined ? null : journalTokens;

    let compactionCount = 0;
    let microcompactionCount = 0;
    let lastCompactBoundaryIdx = -1;
    let lastCompactMetadata = null;
    let lastAssistantIdx = -1;
    let lastAssistantUsage = null;
    let lastAssistantModel = null;

    for (let i = 0; i < messages.length; i++) {
        const m = messages[i];
        if (!m || typeof m !== "object") continue;
        if (m.type === "system" && m.subtype === "compact_boundary") {
            compactionCount++;
            lastCompactBoundaryIdx = i;
            lastCompactMetadata = m.compactMetadata && typeof m.compactMetadata === "object"
                ? m.compactMetadata
                : null;
            continue;
        }
        if (m.type === "system" && m.subtype === "microcompact_boundary") {
            microcompactionCount++;
            continue;
        }
        if (m.type !== "assistant" || m.isSidechain === true || m.isApiErrorMessage === true) {
            continue;
        }
        const msg = m.message;
        if (!msg || typeof msg !== "object" || msg.role !== "assistant") continue;
        const model = optionalNonEmptyString(msg.model);
        if (model !== null) {
            lastAssistantModel = model;
        }
        const stopReason = optionalNonEmptyString(msg.stop_reason);
        const usage = msg.usage;
        if (stopReason === null || !usage || typeof usage !== "object") continue;

        const inputTokens = nonNegInt(usage.input_tokens);
        const outputTokens = nonNegInt(usage.output_tokens);
        const cacheCreate = usage.cache_creation_input_tokens === undefined || usage.cache_creation_input_tokens === null
            ? 0
            : nonNegInt(usage.cache_creation_input_tokens);
        const cacheRead = usage.cache_read_input_tokens === undefined || usage.cache_read_input_tokens === null
            ? 0
            : nonNegInt(usage.cache_read_input_tokens);
        if (inputTokens === null || outputTokens === null || cacheCreate === null || cacheRead === null) {
            return {error: "invalid assistant message token usage"};
        }
        lastAssistantIdx = i;
        lastAssistantUsage = {
            message_id: optionalNonEmptyString(msg.id),
            model,
            input_tokens: inputTokens,
            cache_creation_input_tokens: cacheCreate,
            cache_read_input_tokens: cacheRead,
            output_tokens: outputTokens,
            total_tokens: inputTokens + cacheCreate + cacheRead + outputTokens,
        };
    }

    const lastTrigger = lastCompactMetadata ? optionalNonEmptyString(lastCompactMetadata.trigger) : null;
    const preTokens = lastCompactMetadata ? nonNegInt(lastCompactMetadata.preTokens) : null;
    const postTokensEstimate = lastCompactMetadata ? nonNegInt(lastCompactMetadata.postTokens) : null;

    let tokenStatus = "unavailable";
    let contextTokens = null;
    let estimatedContextTokens = null;
    let observedUsage = null;

    if (!pendingPostCompaction && lastAssistantUsage !== null && lastAssistantIdx > lastCompactBoundaryIdx) {
        tokenStatus = "observed";
        contextTokens = lastAssistantUsage.total_tokens;
        observedUsage = lastAssistantUsage;
    } else if (pendingPostCompaction || (lastCompactBoundaryIdx >= 0 && lastAssistantIdx < lastCompactBoundaryIdx)) {
        const estimate = postTokensEstimate !== null ? postTokensEstimate : validJournalTokens;
        if (estimate !== null) {
            tokenStatus = "estimated";
            estimatedContextTokens = estimate;
        }
    }

    const modelUsageKeys = Object.keys(modelUsage);
    let model = observedUsage?.model ?? lastAssistantModel ?? (modelUsageKeys.length === 1 ? modelUsageKeys[0] : null);
    let usageEntry = null;
    if (model !== null) {
        if (Object.prototype.hasOwnProperty.call(modelUsage, model)) {
            usageEntry = modelUsage[model];
        } else {
            for (const key of modelUsageKeys) {
                const candidate = modelUsage[key];
                if (candidate && typeof candidate === "object" && candidate.canonicalModel === model) {
                    usageEntry = candidate;
                    break;
                }
            }
        }
    }

    const contextWindow = usageEntry && typeof usageEntry === "object" ? posInt(usageEntry.contextWindow) : null;
    const maxOutputTokens = usageEntry && typeof usageEntry === "object" ? posInt(usageEntry.maxOutputTokens) : null;
    const contextWindowSource = contextWindow !== null ? "cost_ledger" : "unavailable";

    let autoCompactWindow = null;
    const acw = state.autoCompactWindow;
    if (acw && typeof acw === "object") {
        if (model !== null && acw.byModel && typeof acw.byModel === "object" &&
            Object.prototype.hasOwnProperty.call(acw.byModel, model)) {
            autoCompactWindow = posInt(acw.byModel[model]);
        }
        if (autoCompactWindow === null) {
            autoCompactWindow = posInt(acw.default);
        }
    }

    return {
        token_status: tokenStatus,
        context_tokens: contextTokens,
        estimated_context_tokens: estimatedContextTokens,
        observed_usage: observedUsage,
        model,
        context_window: contextWindow,
        max_output_tokens: maxOutputTokens,
        context_window_source: contextWindowSource,
        auto_compact_window: autoCompactWindow,
        compaction: {
            compacted: compactionCount > 0,
            compaction_count: compactionCount,
            microcompaction_count: microcompactionCount,
            pending_post_compaction: pendingPostCompaction,
            idle_compacting: turnSnap.isIdleCompacting,
            last_trigger: lastTrigger,
            pre_tokens: preTokens,
            post_tokens_estimate: postTokensEstimate,
        },
        turn_active: turnSnap.isQueryActive || turnSnap.isLoading,
    };
}
