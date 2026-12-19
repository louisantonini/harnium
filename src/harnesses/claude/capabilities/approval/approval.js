function approval(input) {
    const renderer = this;
    function walkDialogs() {
        const stack = [renderer.container.current];
        const dialogs = [];
        let turn = null;
        let steps = 0;
        while (stack.length && ++steps <= 10000) {
            const node = stack.pop();
            if (!node) continue;
            stack.push(node.sibling);
            stack.push(node.child);
            const p = node.memoizedProps;
            if (!p || typeof p !== "object") continue;
            if (p.turn?.getSnapshot && "promptMounted" in p) {
                if (turn !== null && turn !== p.turn) {
                    return {error: "ambiguous turn controller"};
                }
                turn = p.turn;
            }
            if (typeof p.answer !== "function" || typeof p.wouldTakeAnswer !== "function") continue;
            const payload = p.payload;
            if (!payload || typeof payload !== "object") continue;
            if (payload.toolName === "AskUserQuestion" || "questions" in payload) continue;
            if (payload.permissionResult?.behavior !== "ask") continue;
            if (typeof payload.requestId !== "string" || !payload.requestId) {
                return {error: "tool permission prompt is missing request id"};
            }
            if (typeof payload.toolName !== "string" || !payload.toolName) {
                return {error: "tool permission prompt is missing tool name"};
            }
            if (!dialogs.some(d => d.props.payload === payload)) {
                dialogs.push({node, props: p});
            }
        }
        if (stack.length) return {error: "UI tree traversal exceeded limit"};
        if (!turn) return {error: "missing or ambiguous turn controller"};
        return {dialogs, turn};
    }

    function findSelect(dialogNode) {
        const stack = [dialogNode.child];
        let select = null;
        let steps = 0;
        while (stack.length && ++steps <= 5000) {
            const node = stack.pop();
            if (!node) continue;
            stack.push(node.sibling);
            stack.push(node.child);
            const p = node.memoizedProps;
            if (!p || typeof p !== "object") continue;
            if (!Array.isArray(p.options) || p.declineValue !== "no" || typeof p.onChange !== "function") continue;
            if (select && select.onChange !== p.onChange) {
                return {error: "ambiguous permission prompt controls"};
            }
            if (!select) select = p;
        }
        if (stack.length) return {error: "permission dialog traversal exceeded limit"};
        if (!select) return {error: "permission prompt controls unavailable"};
        return {select};
    }

    const found = walkDialogs();
    if (found.error) return found;
    if (found.dialogs.length > 1) return {error: "multiple pending tool permission prompts"};
    if (found.dialogs.length === 0) {
        if (input.kind === "inspect") return {pending: null};
        return {error: "no pending tool permission prompt"};
    }

    const dialog = found.dialogs[0];
    const controls = findSelect(dialog.node);
    if (controls.error) return controls;

    const select = controls.select;
    const selectorDisabled = select.isDisabled === true || select.disabled === true;
    const inTextInput = dialog.props.state?.isInTextInput === true ||
        select.isInTextInput === true ||
        select.isEditing === true ||
        select.focusedOption?.type === "input" ||
        select.selectedOption?.type === "input";

    const options = select.options;
    const allowMatches = options.filter(
        o => o && typeof o === "object" &&
            o.value === "yes" &&
            o.label === "Yes" &&
            o.disabled !== true &&
            o.isDisabled !== true &&
            o.option && typeof o.option === "object" &&
            o.option.type === "accept-once"
    );
    const denyMatches = options.filter(
        o => o && typeof o === "object" &&
            o.value === "no" &&
            o.label === "No" &&
            o.disabled !== true &&
            o.isDisabled !== true &&
            o.option && typeof o.option === "object" &&
            o.option.type === "reject"
    );
    if (allowMatches.length > 1 || denyMatches.length > 1) {
        return {error: "ambiguous permission prompt options"};
    }
    const decisions = [];
    if (allowMatches.length === 1) decisions.push("allow");
    if (denyMatches.length === 1) decisions.push("deny");
    if (decisions.length === 0) {
        return {error: "no supported single-shot permission options"};
    }

    let ready = false;
    try {
        ready = dialog.props.wouldTakeAnswer() === true && !selectorDisabled && !inTextInput;
    } catch {
        return {error: "failed to check permission prompt readiness"};
    }

    const payload = dialog.props.payload;
    let toolInput = null;
    try {
        toolInput = JSON.parse(JSON.stringify(payload.input ?? null));
    } catch {
        return {error: "unserializable tool input"};
    }

    const summary = {
        id: payload.requestId,
        tool: payload.toolName,
        input: toolInput,
        title: typeof payload.title === "string" ? payload.title : null,
        subtitle: typeof payload.subtitle === "string" ? payload.subtitle : null,
        description: typeof payload.description === "string" ? payload.description : null,
        message: typeof payload.permissionResult?.message === "string" ? payload.permissionResult.message : null,
        decisions,
        ready,
    };

    if (input.kind === "inspect") {
        return {pending: summary};
    }
    if (input.kind !== "resolve") {
        return {error: "unsupported approval action"};
    }
    if (summary.id !== input.id) {
        return {error: "pending permission prompt id does not match"};
    }
    if (selectorDisabled) {
        return {error: "permission prompt selector is disabled"};
    }
    if (inTextInput) {
        return {error: "permission prompt is in text input mode"};
    }
    const option = input.decision === "allow"
        ? allowMatches[0]
        : input.decision === "deny"
            ? denyMatches[0]
            : null;
    if (!option) {
        return {error: "requested single-shot decision is unavailable"};
    }
    if (!ready) {
        return {error: "permission prompt is not ready for input"};
    }
    let accepted;
    try {
        accepted = select.onChange(option.value);
    } catch {
        return {error: "permission prompt rejected decision"};
    }
    if (accepted !== true) {
        return {error: "permission prompt did not accept decision"};
    }
    return {id: summary.id, tool: summary.tool, decision: input.decision, resolved: true};
}
