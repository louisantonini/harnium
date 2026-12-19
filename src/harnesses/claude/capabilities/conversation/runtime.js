function readRuntime(input) {
    const renderer = this;
    const KNOWN_EFFORT_LEVELS = new Set(["low", "medium", "high", "xhigh", "max"]);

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

    function optionalStringArray(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (!Array.isArray(value)) return {ok: false, value: null};
        const out = [];
        for (const item of value) {
            const parsed = optionalNonEmptyString(item);
            if (!parsed.ok || parsed.value === null) return {ok: false, value: null};
            out.push(parsed.value);
        }
        return {ok: true, value: out};
    }

    function deriveFamily(alias) {
        const match = /^[a-z]+/i.exec(alias);
        return match ? match[0].toLowerCase() : "other";
    }

    function findUi() {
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
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    if (!isPlainObject(input) || (input.kind !== "model_choices" && input.kind !== "effort")) {
        return {error: "unsupported runtime inspection kind"};
    }

    const ui = findUi();
    if (!ui?.store || !ui.session || !ui.turn) {
        return {error: "ambiguous or missing interactive session state"};
    }

    let state, turnSnap;
    try {
        state = ui.store.getState();
        turnSnap = ui.turn.getSnapshot();
    } catch {
        return {error: "unable to read interactive runtime state"};
    }

    if (!isPlainObject(state) ||
        !isPlainObject(turnSnap) ||
        typeof turnSnap.isQueryActive !== "boolean" ||
        typeof turnSnap.isLoading !== "boolean") {
        return {error: "invalid interactive runtime state"};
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

    const configuredModel = optionalNonEmptyString(state.mainLoopModel);
    const sessionOverrideModel = optionalNonEmptyString(state.mainLoopModelForSession);
    if (!configuredModel.ok || !sessionOverrideModel.ok) {
        return {error: "unexpected model state value"};
    }
    const activeModel = sessionOverrideModel.value !== null
        ? sessionOverrideModel.value
        : configuredModel.value;
    const activeModelSource = sessionOverrideModel.value !== null
        ? "session_override"
        : configuredModel.value !== null
            ? "configured"
            : "default";
    const turnActive = turnSnap.isQueryActive || turnSnap.isLoading;

    if (input.kind === "model_choices") {
        const cache = ui.session?.host?.modelStringsCache;
        if (!cache || typeof cache.modelStrings !== "function") {
            return {error: "missing runtime model strings cache"};
        }
        let rawStrings;
        try {
            rawStrings = cache.modelStrings();
        } catch {
            return {error: "unable to read runtime model strings"};
        }
        if (!isPlainObject(rawStrings)) {
            return {error: "invalid runtime model strings"};
        }

        const knownModels = [];
        for (const alias of Object.keys(rawStrings).sort()) {
            const parsedAlias = optionalNonEmptyString(alias);
            const parsedId = optionalNonEmptyString(rawStrings[alias]);
            if (!parsedAlias.ok || parsedAlias.value === null || !parsedId.ok || parsedId.value === null) {
                return {error: "invalid model choice entry"};
            }
            knownModels.push({
                alias: parsedAlias.value,
                model_id: parsedId.value,
                family: deriveFamily(parsedAlias.value),
            });
        }

        const availableModels = optionalStringArray(state.settings?.availableModels);
        if (!availableModels.ok) {
            return {error: "invalid availableModels setting"};
        }

        const ms = ui.session?.modelSelection;
        let fallbackChain = {ok: true, value: null};
        let orgDefault = {ok: true, value: null};
        let envDefault = {ok: true, value: null};
        try {
            if (typeof ms?.availabilityFallbackChain === "function") {
                fallbackChain = optionalStringArray(ms.availabilityFallbackChain());
            }
            if (typeof ms?.resolvedOrgDefault === "function") {
                orgDefault = optionalNonEmptyString(ms.resolvedOrgDefault());
            }
            if (typeof ms?.initialEnvDefaultModel === "function") {
                envDefault = optionalNonEmptyString(ms.initialEnvDefaultModel());
            }
        } catch {
            return {error: "unable to read model selection metadata"};
        }
        if (!fallbackChain.ok || !orgDefault.ok || !envDefault.ok) {
            return {error: "invalid model selection metadata"};
        }

        return {
            known_models: knownModels,
            available_models: availableModels.value,
            restricted: availableModels.value !== null,
            active_model: activeModel,
            active_model_source: activeModelSource,
            fallback_chain: fallbackChain.value,
            org_default_model: orgDefault.value,
            env_default_model: envDefault.value,
            turn_active: turnActive,
            overlay_active: overlayActive,
        };
    }

    // input.kind === "effort"
    if (typeof state.thinkingEnabled !== "boolean" || typeof state.fastMode !== "boolean") {
        return {error: "invalid model flags"};
    }
    const ultracode = optionalBool(state.ultracode);
    if (!ultracode.ok) {
        return {error: "invalid ultracode flag"};
    }

    const sessionEffort = state.sessionEffort;
    const settingsEffortTable = state.settingsEffortTable;
    if (!isPlainObject(sessionEffort) || !isPlainObject(settingsEffortTable)) {
        return {error: "missing or invalid interactive effort state"};
    }

    if (typeof ui.session?.modelSelection?.mainLoopEffortState === "function") {
        let msEffort;
        try {
            msEffort = ui.session.modelSelection.mainLoopEffortState();
        } catch {
            return {error: "unable to read modelSelection effort state"};
        }
        if (!isPlainObject(msEffort) ||
            !isPlainObject(msEffort.sessionEffort) ||
            !isPlainObject(msEffort.settingsEffortTable)) {
            return {error: "invalid modelSelection effort state"};
        }
        if (msEffort.sessionEffort.kind !== sessionEffort.kind ||
            msEffort.sessionEffort.value !== sessionEffort.value) {
            return {error: "inconsistent session effort state"};
        }
    }

    const sessionKind = optionalNonEmptyString(sessionEffort.kind);
    if (!sessionKind.ok || sessionKind.value === null) {
        return {error: "invalid session effort kind"};
    }
    let sessionLevel = null;
    if (sessionKind.value === "inherit") {
        if (sessionEffort.value !== undefined && sessionEffort.value !== null) {
            return {error: "unexpected value on inherit session effort"};
        }
    } else if (sessionKind.value === "level") {
        const parsed = optionalNonEmptyString(sessionEffort.value);
        if (!parsed.ok || parsed.value === null) {
            return {error: "missing or invalid session effort level"};
        }
        sessionLevel = parsed.value;
    } else {
        const parsed = optionalNonEmptyString(sessionEffort.value);
        if (!parsed.ok) {
            return {error: "invalid session effort value"};
        }
        sessionLevel = parsed.value;
    }

    const tableDefault = optionalNonEmptyString(settingsEffortTable.default);
    const tableLegacy = optionalNonEmptyString(settingsEffortTable.legacyUserEffort);
    if (!tableDefault.ok || !tableLegacy.ok) {
        return {error: "invalid settings effort table values"};
    }
    const rawByModel = settingsEffortTable.byModel;
    if (rawByModel !== null && rawByModel !== undefined && !isPlainObject(rawByModel)) {
        return {error: "invalid settings effort byModel table"};
    }
    const byModel = [];
    const byModelMap = new Map();
    if (rawByModel) {
        for (const modelKey of Object.keys(rawByModel).sort()) {
            const k = optionalNonEmptyString(modelKey);
            const v = optionalNonEmptyString(rawByModel[modelKey]);
            if (!k.ok || k.value === null || !v.ok || v.value === null) {
                return {error: "invalid settings effort byModel entry"};
            }
            byModel.push({model: k.value, level: v.value});
            byModelMap.set(k.value, v.value);
        }
    }

    const settingsEffort = optionalNonEmptyString(state.settings?.effortLevel);
    if (!settingsEffort.ok) {
        return {error: "invalid settings effortLevel"};
    }

    let rawEnvEffort = null;
    if (typeof process !== "undefined" && process?.env && typeof process.env.CLAUDE_CODE_EFFORT_LEVEL === "string") {
        const trimmed = process.env.CLAUDE_CODE_EFFORT_LEVEL.trim();
        rawEnvEffort = trimmed.length > 0 ? trimmed : null;
    }

    let effective = null;
    let source = "default";
    if (sessionKind.value === "level" && sessionLevel !== null) {
        effective = sessionLevel;
        source = "session";
    } else if (rawEnvEffort !== null) {
        effective = rawEnvEffort;
        source = "env";
    } else if (activeModel !== null && byModelMap.has(activeModel)) {
        effective = byModelMap.get(activeModel);
        source = "settings_by_model";
    } else if (tableDefault.value !== null) {
        effective = tableDefault.value;
        source = "settings_default";
    } else if (tableLegacy.value !== null) {
        effective = tableLegacy.value;
        source = "settings_legacy";
    } else if (settingsEffort.value !== null) {
        effective = settingsEffort.value;
        source = "settings";
    }

    const effectiveKnown = effective === null ? null : KNOWN_EFFORT_LEVELS.has(effective);

    return {
        effective,
        effective_known: effectiveKnown,
        source,
        session_effort_kind: sessionKind.value,
        session_effort_level: sessionLevel,
        env_effort_level: rawEnvEffort,
        settings_default_effort: tableDefault.value,
        settings_legacy_effort: tableLegacy.value,
        settings_effort_level: settingsEffort.value,
        by_model: byModel,
        active_model: activeModel,
        thinking_enabled: state.thinkingEnabled,
        fast_mode: state.fastMode,
        ultracode: ultracode.value,
        turn_active: turnActive,
        overlay_active: overlayActive,
    };
}
