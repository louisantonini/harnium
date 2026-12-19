function questionControl(input) {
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
                if (p.turn?.getSnapshot && "promptMounted" in p) {
                    add("turn", p.turn);
                }
                if (
                    p.payload &&
                    typeof p.payload === "object" &&
                    p.payload.toolName === "AskUserQuestion" &&
                    typeof p.answer === "function" &&
                    typeof p.wouldTakeAnswer === "function"
                ) {
                    if (Array.isArray(p.asked)) {
                        add("host", p);
                        add("hostNode", node);
                    } else {
                        add("outer", p);
                        add("outerNode", node);
                    }
                }
                if (
                    p.question &&
                    typeof p.question === "object" &&
                    Array.isArray(p.questions) &&
                    Number.isInteger(p.currentQuestionIndex) &&
                    typeof p.onAnswer === "function" &&
                    typeof p.wouldTakeAnswer === "function" &&
                    p.answers &&
                    typeof p.answers === "object"
                ) {
                    add("view", p);
                    add("viewNode", node);
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    function extractChoices(options) {
        if (!Array.isArray(options) || options.length === 0) return null;
        const choices = [];
        const seen = new Set();
        for (const opt of options) {
            if (
                !opt ||
                typeof opt !== "object" ||
                opt.disabled === true ||
                opt.isDisabled === true ||
                typeof opt.value !== "string" ||
                !opt.value.length ||
                opt.value === "__other__" ||
                typeof opt.displayLabel !== "string" ||
                !opt.displayLabel.length
            ) {
                return null;
            }
            if (seen.has(opt.value)) return null;
            seen.add(opt.value);
            choices.push({
                value: opt.value,
                label: opt.displayLabel,
                description: typeof opt.displayDescription === "string" ? opt.displayDescription : "",
            });
        }
        return choices;
    }

    const ui = find();
    if (!ui?.turn) return {error: "ambiguous or missing turn"};

    if (!ui.host && !ui.view && !ui.outer) {
        if (input.kind === "inspect") {
            return {pending: false, question: null};
        }
        return {error: "no pending AskUserQuestion clarification"};
    }

    function isDescendant(child, ancestor) {
        let cur = child;
        for (let depth = 0; cur && depth < 64; depth++, cur = cur.return) {
            if (cur === ancestor) return true;
        }
        return false;
    }

    if (!ui.host || !ui.view) {
        return {error: "incomplete or transitioning AskUserQuestion dialog"};
    }
    if (!isDescendant(ui.viewNode, ui.hostNode)) {
        return {error: "mismatched AskUserQuestion dialog state"};
    }
    if (
        ui.outer &&
        (!isDescendant(ui.hostNode, ui.outerNode) ||
            ui.outer.payload.requestId !== ui.host.payload.requestId)
    ) {
        return {error: "mismatched AskUserQuestion dialog state"};
    }

    const requestId = ui.host.payload.requestId;
    const q = ui.view.question;
    if (
        typeof requestId !== "string" ||
        !requestId.length ||
        typeof q.key !== "string" ||
        !q.key.length ||
        typeof q.multiSelect !== "boolean" ||
        ui.view.currentQuestionIndex < 0 ||
        ui.view.currentQuestionIndex >= ui.view.questions.length
    ) {
        return {error: "unrecognized AskUserQuestion state"};
    }

    const choices = extractChoices(q.options);
    if (!choices) {
        return {error: "invalid or ambiguous AskUserQuestion choices"};
    }

    const selectorDisabled = ui.view.isDisabled === true || ui.view.disabled === true;
    const inTextInput = ui.host.state?.isInTextInput === true;

    let ready;
    try {
        ready = ui.host.wouldTakeAnswer() === true &&
            ui.view.wouldTakeAnswer() === true &&
            !selectorDisabled &&
            !inTextInput;
    } catch {
        return {error: "unable to verify AskUserQuestion readiness"};
    }

    const snapshot = {
        request_id: requestId,
        prompt: q.key,
        header: typeof q.displayHeader === "string" ? q.displayHeader : "",
        multi_select: q.multiSelect,
        question_index: ui.view.currentQuestionIndex,
        question_count: ui.view.questions.length,
        ready,
        choices,
    };

    if (input.kind === "inspect") {
        return {pending: true, question: snapshot};
    }

    if (input.kind !== "answer") {
        return {error: "unsupported question operation"};
    }

    if (selectorDisabled) {
        return {error: "pending AskUserQuestion selector is disabled"};
    }
    if (inTextInput) {
        return {error: "pending AskUserQuestion is in custom text input mode"};
    }
    if (!ready) {
        return {error: "pending AskUserQuestion is not ready to accept an answer"};
    }
    if (q.multiSelect) {
        return {error: "multi-select clarifications are not supported"};
    }
    if (ui.view.questions.length !== 1 || ui.view.currentQuestionIndex !== 0) {
        return {error: "only single-question single-select clarifications are supported"};
    }
    if (Object.keys(ui.view.answers).length !== 0) {
        return {error: "pending AskUserQuestion already has recorded answers"};
    }
    if (typeof input.request_id !== "string" || !input.request_id.length || requestId !== input.request_id) {
        return {error: "pending AskUserQuestion request_id mismatch"};
    }
    if (q.key !== input.expected) {
        return {error: "pending AskUserQuestion prompt mismatch"};
    }

    const matched = choices.find((c) => c.value === input.choice);
    if (!matched) {
        return {error: "choice does not match any valid AskUserQuestion option"};
    }

    ui.view.onAnswer(q.key, matched.value, undefined, true);
    return {
        dispatched: true,
        request_id: requestId,
        prompt: q.key,
        choice: matched.value,
    };
}
