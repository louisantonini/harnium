function model(input) {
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
                if (p.messageQueue?.getCommandQueueSnapshot) {
                    add("queue", p.messageQueue);
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    function optionalString(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "string" && value.length > 0) return {ok: true, value};
        return {ok: false, value: null};
    }

    function readSnapshot(ui) {
        let state, turnSnap;
        try {
            state = ui.store.getState();
            turnSnap = ui.turn.getSnapshot();
        } catch {
            return {error: "unable to read interactive model state"};
        }
        if (!state || typeof state !== "object" || !turnSnap || typeof turnSnap !== "object") {
            return {error: "invalid interactive model state"};
        }
        if (typeof turnSnap.isQueryActive !== "boolean" || typeof turnSnap.isLoading !== "boolean") {
            return {error: "invalid turn state"};
        }
        if (typeof state.fastMode !== "boolean" || typeof state.thinkingEnabled !== "boolean") {
            return {error: "invalid model flags"};
        }
        const configured = optionalString(state.mainLoopModel);
        const sessionOverride = optionalString(state.mainLoopModelForSession);
        const settingsModel = optionalString(state.settings?.model);
        if (!configured.ok || !sessionOverride.ok || !settingsModel.ok) {
            return {error: "unexpected model state value"};
        }

        let initialLayer = null;
        if (typeof ui.session?.modelSelection?.initialModelSettingLayer === "function") {
            try {
                const rawLayer = ui.session.modelSelection.initialModelSettingLayer();
                const parsed = optionalString(rawLayer);
                if (!parsed.ok) return {error: "unexpected initial model layer"};
                initialLayer = parsed.value;
            } catch {
                return {error: "unable to read initial model layer"};
            }
        }

        const effective = sessionOverride.value !== null ? sessionOverride.value : configured.value;
        const source = sessionOverride.value !== null
            ? "session_override"
            : configured.value !== null
                ? "configured"
                : "default";

        return {
            effective,
            configured: configured.value,
            session_override: sessionOverride.value,
            source,
            settings_model: settingsModel.value,
            initial_layer: initialLayer,
            fast_mode: state.fastMode,
            thinking_enabled: state.thinkingEnabled,
            turn_active: turnSnap.isQueryActive || turnSnap.isLoading,
        };
    }

    const ui = find();
    if (!ui?.store || !ui.session || !ui.turn || !ui.queue) {
        return {error: "ambiguous or missing interactive session state"};
    }

    const snapshot = readSnapshot(ui);
    if (snapshot.error) return snapshot;

    if (input.kind === "inspect") {
        return snapshot;
    }

    if (input.kind !== "set") {
        return {error: "unsupported model action"};
    }

    if (typeof ui.store.setState !== "function") {
        return {error: "session store is read-only"};
    }

    if (snapshot.turn_active) {
        return {error: "requires idle chat before switching model"};
    }

    let queued;
    try {
        queued = ui.queue.getCommandQueueSnapshot();
    } catch {
        return {error: "unable to read message queue"};
    }
    if (!Array.isArray(queued) || queued.length !== 0) {
        return {error: "requires idle chat with an empty queue"};
    }

    const st = ui.store.getState();
    const overlays = st.activeOverlays;
    if ((Array.isArray(overlays) && overlays.length > 0) ||
        (overlays instanceof Set && overlays.size > 0)) {
        return {error: "cannot switch model while an overlay is active"};
    }

    const expected = input.expected === undefined ? null : input.expected;
    if (snapshot.effective !== expected) {
        return {error: "current model changed"};
    }

    const nextOverride = input.model === undefined ? null : input.model;
    if (nextOverride !== null && (typeof nextOverride !== "string" || nextOverride.length === 0)) {
        return {error: "invalid target model"};
    }

    try {
        ui.store.setState(prev => ({
            ...prev,
            mainLoopModelForSession: nextOverride,
        }));
    } catch {
        return {error: "failed to update session model"};
    }

    return {
        updated: true,
        previous_effective: snapshot.effective,
        expected_override: nextOverride,
        expected_effective: nextOverride !== null ? nextOverride : snapshot.configured,
    };
}
