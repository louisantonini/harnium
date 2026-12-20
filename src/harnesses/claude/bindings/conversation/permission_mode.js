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

    function countRuleTable(table) {
        if (table === null || table === undefined) return {ok: true, count: 0};
        if (!isPlainObject(table)) return {ok: false, count: 0};
        let total = 0;
        for (const entries of Object.values(table)) {
            if (!Array.isArray(entries)) return {ok: false, count: 0};
            total += entries.length;
        }
        return {ok: true, count: total};
    }

    function countMapOrObject(value) {
        if (value === null || value === undefined) return {ok: true, count: 0};
        if (value instanceof Map) return {ok: true, count: value.size};
        if (isPlainObject(value)) return {ok: true, count: Object.keys(value).length};
        return {ok: false, count: 0};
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

    const allowRules = countRuleTable(ctx.alwaysAllowRules);
    const denyRules = countRuleTable(ctx.alwaysDenyRules);
    const askRules = countRuleTable(ctx.alwaysAskRules);
    if (!allowRules.ok || !denyRules.ok || !askRules.ok) {
        return {error: "invalid permission rule table"};
    }

    const additionalDirs = countMapOrObject(ctx.additionalWorkingDirectories);
    if (!additionalDirs.ok) {
        return {error: "invalid additional working directories state"};
    }

    const mcpOverrides = countMapOrObject(ctx.mcpPermissionModeOverrides);
    if (!mcpOverrides.ok) {
        return {error: "invalid mcp permission overrides state"};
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
        pending_approval_prompt: ui.approvalPayloads.length === 1,
        pending_sandbox_request: state.pendingSandboxRequest !== null && state.pendingSandboxRequest !== undefined,
        turn_active: turnSnap.isQueryActive || turnSnap.isLoading,
        overlay_active: overlayActive,
    };
}
