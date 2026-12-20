function readPermissionMode() {
    const renderer = this;
    const KNOWN_MODES = new Set([
        "default",
        "manual",
        "acceptEdits",
        "plan",
        "auto",
        "dontAsk",
        "bypassPermissions",
    ]);
    const KNOWN_CONTEXT_KEYS = new Set([
        "mode",
        "prePlanMode",
        "isBypassPermissionsModeAvailable",
        "isAutoModeAvailable",
        "canAutoClassifierRun",
        "isRemoteMode",
        "alwaysAllowRules",
        "alwaysDenyRules",
        "alwaysAskRules",
        "additionalWorkingDirectories",
        "mcpPermissionModeOverrides",
    ]);

    function isPlainObject(value) {
        return value !== null && typeof value === "object" && !Array.isArray(value) &&
            !(value instanceof Map) && !(value instanceof Set);
    }

    function optionalNonEmptyString(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "string" && value.length > 0 && value.trim() === value) {
            return {ok: true, value};
        }
        return {ok: false, value: null};
    }

    function optionalBool(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "boolean") return {ok: true, value};
        return {ok: false, value: null};
    }

    function cloneSafeJson(value, depth = 0) {
        if (depth > 8) return {ok: false};
        if (value === null || typeof value === "boolean" || typeof value === "string") {
            return {ok: true, value};
        }
        if (typeof value === "number") {
            return Number.isFinite(value) ? {ok: true, value} : {ok: false};
        }
        if (Array.isArray(value)) {
            const arr = [];
            for (const item of value) {
                const cloned = cloneSafeJson(item, depth + 1);
                if (!cloned.ok) return {ok: false};
                arr.push(cloned.value);
            }
            return {ok: true, value: arr};
        }
        if (value instanceof Set) {
            const arr = [];
            for (const item of value.values()) {
                const cloned = cloneSafeJson(item, depth + 1);
                if (!cloned.ok) return {ok: false};
                arr.push(cloned.value);
            }
            return {ok: true, value: arr};
        }
        if (value instanceof Map) {
            const obj = {};
            for (const [k, v] of value.entries()) {
                if (typeof k !== "string" || v === undefined) return {ok: false};
                const cloned = cloneSafeJson(v, depth + 1);
                if (!cloned.ok) return {ok: false};
                obj[k] = cloned.value;
            }
            return {ok: true, value: obj};
        }
        if (value && typeof value === "object") {
            if (value.$$typeof) return {ok: false};
            const obj = {};
            for (const [k, v] of Object.entries(value)) {
                if (v === undefined) continue;
                const cloned = cloneSafeJson(v, depth + 1);
                if (!cloned.ok) return {ok: false};
                obj[k] = cloned.value;
            }
            return {ok: true, value: obj};
        }
        return {ok: false};
    }

    function readRuleTable(table) {
        if (table === null || table === undefined) return {ok: true, count: 0, rules: {}};
        if (!isPlainObject(table)) return {ok: false, count: 0, rules: {}};
        let total = 0;
        const rules = {};
        for (const [source, entries] of Object.entries(table)) {
            if (!Array.isArray(entries)) return {ok: false, count: 0, rules: {}};
            const clonedEntries = [];
            for (const entry of entries) {
                const cloned = cloneSafeJson(entry);
                if (!cloned.ok) return {ok: false, count: 0, rules: {}};
                clonedEntries.push(cloned.value);
            }
            rules[source] = clonedEntries;
            total += entries.length;
        }
        return {ok: true, count: total, rules};
    }

    function readMapOrObject(value, fieldLabel, omittedFields) {
        if (value === null || value === undefined) return {ok: true, count: 0, entries: {}};
        if (value instanceof Map) {
            const entries = {};
            let count = 0;
            for (const [k, v] of value.entries()) {
                if (typeof k !== "string") return {ok: false, count: 0, entries: {}};
                count++;
                const cloned = cloneSafeJson(v === undefined ? null : v);
                if (cloned.ok) {
                    entries[k] = cloned.value;
                } else {
                    entries[k] = null;
                    omittedFields.push(`${fieldLabel}.${k}`);
                }
            }
            return {ok: true, count, entries};
        }
        if (isPlainObject(value)) {
            const entries = {};
            let count = 0;
            for (const [k, v] of Object.entries(value)) {
                count++;
                const cloned = cloneSafeJson(v === undefined ? null : v);
                if (cloned.ok) {
                    entries[k] = cloned.value;
                } else {
                    entries[k] = null;
                    omittedFields.push(`${fieldLabel}.${k}`);
                }
            }
            return {ok: true, count, entries};
        }
        return {ok: false, count: 0, entries: {}};
    }

    function findUi() {
        const stack = [renderer.container.current];
        const targets = {};
        const approvalPayloads = [];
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
                if (typeof p.answer === "function" &&
                    typeof p.wouldTakeAnswer === "function" &&
                    p.payload && typeof p.payload === "object" &&
                    p.payload.toolName !== "AskUserQuestion" &&
                    !("questions" in p.payload) &&
                    p.payload.permissionResult?.behavior === "ask") {
                    if (!approvalPayloads.includes(p.payload)) {
                        approvalPayloads.push(p.payload);
                    }
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        targets.approvalPayloads = approvalPayloads;
        return targets;
    }

    const ui = findUi();
    if (!ui?.store || !ui.session || !ui.turn) {
        return {error: "ambiguous or missing interactive session state"};
    }
    if (ui.approvalPayloads.length > 1) {
        return {error: "ambiguous pending tool permission prompts"};
    }

    let state, turnSnap;
    try {
        state = ui.store.getState();
        turnSnap = ui.turn.getSnapshot();
    } catch {
        return {error: "unable to read interactive permission state"};
    }

    if (!isPlainObject(state) ||
        !isPlainObject(turnSnap) ||
        typeof turnSnap.isQueryActive !== "boolean" ||
        typeof turnSnap.isLoading !== "boolean") {
        return {error: "invalid interactive permission state"};
    }

    const ctx = state.toolPermissionContext;
    if (!isPlainObject(ctx)) {
        return {error: "missing or invalid tool permission context"};
    }

    const mode = optionalNonEmptyString(ctx.mode);
    if (!mode.ok || mode.value === null) {
        return {error: "missing or invalid permission mode"};
    }

    const prePlanMode = optionalNonEmptyString(ctx.prePlanMode);
    if (!prePlanMode.ok) {
        return {error: "invalid pre-plan permission mode"};
    }

    const settingsPermissions = state.settings?.permissions;
    if (settingsPermissions !== null && settingsPermissions !== undefined && !isPlainObject(settingsPermissions)) {
        return {error: "invalid settings permission state"};
    }
    const settingsDefaultMode = optionalNonEmptyString(settingsPermissions?.defaultMode);
    if (!settingsDefaultMode.ok) {
        return {error: "invalid settings default permission mode"};
    }

    const bypassAvailable = optionalBool(ctx.isBypassPermissionsModeAvailable);
    const autoModeAvailable = optionalBool(ctx.isAutoModeAvailable);
    const autoClassifierAvailable = optionalBool(ctx.canAutoClassifierRun);
    const remoteMode = optionalBool(ctx.isRemoteMode);
    if (!bypassAvailable.ok || !autoModeAvailable.ok || !autoClassifierAvailable.ok || !remoteMode.ok) {
        return {error: "invalid permission capability flag"};
    }

    const omittedFields = [];

    const allowRules = readRuleTable(ctx.alwaysAllowRules);
    const denyRules = readRuleTable(ctx.alwaysDenyRules);
    const askRules = readRuleTable(ctx.alwaysAskRules);
    if (!allowRules.ok || !denyRules.ok || !askRules.ok) {
        return {error: "invalid permission rule table"};
    }

    const additionalDirs = readMapOrObject(
        ctx.additionalWorkingDirectories,
        "additionalWorkingDirectories",
        omittedFields,
    );
    if (!additionalDirs.ok) {
        return {error: "invalid additional working directories state"};
    }

    const mcpOverrides = readMapOrObject(
        ctx.mcpPermissionModeOverrides,
        "mcpPermissionModeOverrides",
        omittedFields,
    );
    if (!mcpOverrides.ok) {
        return {error: "invalid mcp permission overrides state"};
    }

    let sandboxRequest = null;
    if (state.pendingSandboxRequest !== null && state.pendingSandboxRequest !== undefined) {
        const clonedSandbox = cloneSafeJson(state.pendingSandboxRequest);
        if (clonedSandbox.ok) {
            sandboxRequest = clonedSandbox.value;
        } else {
            sandboxRequest = {};
            omittedFields.push("pendingSandboxRequest");
        }
    }

    const extraContext = {};
    for (const [k, v] of Object.entries(ctx)) {
        if (KNOWN_CONTEXT_KEYS.has(k) || v === undefined) continue;
        const cloned = cloneSafeJson(v);
        if (cloned.ok) {
            extraContext[k] = cloned.value;
        } else {
            omittedFields.push(`toolPermissionContext.${k}`);
        }
    }

    let overlayActive = false;
    const overlays = state.activeOverlays;
    if (overlays !== null && overlays !== undefined) {
        if (overlays instanceof Set) {
            overlayActive = overlays.size > 0;
        } else if (Array.isArray(overlays)) {
            overlayActive = overlays.length > 0;
        } else {
            return {error: "invalid active overlays state"};
        }
    }

    const modeKnown = KNOWN_MODES.has(mode.value);

    return {
        mode: mode.value,
        mode_known: modeKnown,
        mode_status: modeKnown ? "known" : "unknown",
        pre_plan_mode: prePlanMode.value,
        settings_default_mode: settingsDefaultMode.value,
        bypass_available: bypassAvailable.value,
        auto_mode_available: autoModeAvailable.value,
        auto_classifier_available: autoClassifierAvailable.value,
        remote_mode: remoteMode.value,
        rule_counts: {
            allow: allowRules.count,
            deny: denyRules.count,
            ask: askRules.count,
            additional_working_directories: additionalDirs.count,
            mcp_overrides: mcpOverrides.count,
        },
        rules: {
            allow: allowRules.rules,
            deny: denyRules.rules,
            ask: askRules.rules,
        },
        additional_working_directories: additionalDirs.entries,
        mcp_overrides: mcpOverrides.entries,
        pending_approval_prompt: ui.approvalPayloads.length === 1,
        pending_sandbox_request: state.pendingSandboxRequest !== null && state.pendingSandboxRequest !== undefined,
        sandbox_request: sandboxRequest,
        extra_context: extraContext,
        omitted_fields: omittedFields,
        turn_active: turnSnap.isQueryActive || turnSnap.isLoading,
        overlay_active: overlayActive,
    };
}
