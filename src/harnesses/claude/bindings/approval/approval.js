function approval(input) {
    const renderer = this;
    const KNOWN_PAYLOAD_KEYS = new Set([
        "requestId",
        "toolName",
        "input",
        "title",
        "subtitle",
        "description",
        "permissionResult",
    ]);

    function cloneSafeJson(value, fieldLabel, omittedFields, depth = 0) {
        if (depth > 8) {
            if (fieldLabel) omittedFields.push(fieldLabel);
            return {ok: false};
        }
        if (value === null || typeof value === "boolean" || typeof value === "string") {
            return {ok: true, value};
        }
        if (typeof value === "number") {
            if (Number.isFinite(value)) return {ok: true, value};
            if (fieldLabel) omittedFields.push(fieldLabel);
            return {ok: false};
        }
        if (Array.isArray(value)) {
            const arr = [];
            for (let i = 0; i < value.length; i++) {
                const cloned = cloneSafeJson(
                    value[i],
                    fieldLabel ? `${fieldLabel}[${i}]` : null,
                    omittedFields,
                    depth + 1,
                );
                if (cloned.ok) {
                    arr.push(cloned.value);
                }
            }
            return {ok: true, value: arr};
        }
        if (value && typeof value === "object") {
            if (value.$$typeof || value instanceof Map || value instanceof Set) {
                if (fieldLabel) omittedFields.push(fieldLabel);
                return {ok: false};
            }
            const obj = {};
            for (const [k, v] of Object.entries(value)) {
                if (v === undefined) continue;
                const childLabel = fieldLabel ? `${fieldLabel}.${k}` : k;
                const cloned = cloneSafeJson(v, childLabel, omittedFields, depth + 1);
                if (cloned.ok) {
                    obj[k] = cloned.value;
                }
            }
            return {ok: true, value: obj};
        }
        if (fieldLabel) omittedFields.push(fieldLabel);
        return {ok: false};
    }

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

    function isSingleShotAllow(o) {
        return o && typeof o === "object" &&
            o.value === "yes" &&
            o.label === "Yes" &&
            o.disabled !== true &&
            o.isDisabled !== true &&
            o.option && typeof o.option === "object" &&
            o.option.type === "accept-once";
    }

    function isSingleShotDeny(o) {
        return o && typeof o === "object" &&
            o.value === "no" &&
            o.label === "No" &&
            o.disabled !== true &&
            o.isDisabled !== true &&
            o.option && typeof o.option === "object" &&
            o.option.type === "reject";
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

    const rawOptions = select.options;
    const allowMatches = rawOptions.filter(isSingleShotAllow);
    const denyMatches = rawOptions.filter(isSingleShotDeny);
    if (allowMatches.length > 1 || denyMatches.length > 1) {
        return {error: "ambiguous permission prompt options"};
    }
    const decisions = [];
    if (allowMatches.length === 1) decisions.push("allow");
    if (denyMatches.length === 1) decisions.push("deny");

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

    const omittedFields = [];
    const options = [];
    for (let i = 0; i < rawOptions.length; i++) {
        const o = rawOptions[i];
        if (!o || typeof o !== "object") {
            return {error: "invalid permission prompt option"};
        }
        const label = typeof o.label === "string" ? o.label : null;
        const labelOmitted = label === null && o.label !== undefined && o.label !== null;
        if (labelOmitted) {
            omittedFields.push(`options[${i}].label`);
        }
        let optionMeta = null;
        if (o.option !== undefined && o.option !== null) {
            const clonedOpt = cloneSafeJson(o.option, `options[${i}].option`, omittedFields);
            optionMeta = clonedOpt.ok ? clonedOpt.value : null;
        }
        const singleShotDecision = isSingleShotAllow(o)
            ? "allow"
            : isSingleShotDeny(o)
                ? "deny"
                : null;
        options.push({
            value: typeof o.value === "string" ? o.value : null,
            label,
            label_omitted: labelOmitted,
            description: typeof o.description === "string" ? o.description : null,
            disabled: o.disabled === true || o.isDisabled === true,
            option_type: o.option && typeof o.option === "object" && typeof o.option.type === "string"
                ? o.option.type
                : null,
            option: optionMeta,
            single_shot_decision: singleShotDecision,
        });
    }

    const clonedPermResult = cloneSafeJson(payload.permissionResult, "permissionResult", omittedFields);
    const permissionResult = clonedPermResult.ok ? clonedPermResult.value : null;

    const payloadExtra = {};
    for (const [k, v] of Object.entries(payload)) {
        if (KNOWN_PAYLOAD_KEYS.has(k) || v === undefined) continue;
        const cloned = cloneSafeJson(v, `payload.${k}`, omittedFields);
        if (cloned.ok) {
            payloadExtra[k] = cloned.value;
        }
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
        options,
        selector: {
            disabled: selectorDisabled,
            in_text_input: inTextInput,
            decline_value: typeof select.declineValue === "string" ? select.declineValue : null,
        },
        permission_result: permissionResult,
        payload_extra: payloadExtra,
        omitted_fields: omittedFields,
        ready,
    };

    if (input.kind === "inspect") {
        return {pending: summary};
    }
    if (input.kind !== "resolve") {
        return {error: "unsupported approval action"};
    }
    if (decisions.length === 0) {
        return {error: "no supported single-shot permission options"};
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
