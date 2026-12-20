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
                if (
                    typeof p.onFinalResponse === "function" &&
                    Array.isArray(p.questions) &&
                    Number.isInteger(p.currentQuestionIndex) &&
                    typeof p.allQuestionsAnswered === "boolean" &&
                    p.answers &&
                    typeof p.answers === "object"
                ) {
                    add("submitView", p);
                    add("submitViewNode", node);
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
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
        if (value && typeof value === "object") {
            if (value.$$typeof || value instanceof Map || value instanceof Set) return {ok: false};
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

    function extractInspectChoices(options) {
        if (!Array.isArray(options)) return [];
        const choices = [];
        for (const opt of options) {
            if (!opt || typeof opt !== "object" || typeof opt.value !== "string" || !opt.value.length) {
                continue;
            }
            const kind = opt.value === "__other__"
                ? "other"
                : opt.value === "__chat__"
                    ? "chat"
                    : "declared";
            const disabled = opt.disabled === true || opt.isDisabled === true;
            const label = typeof opt.displayLabel === "string"
                ? opt.displayLabel
                : typeof opt.label === "string"
                    ? opt.label
                    : opt.value;
            const description = typeof opt.displayDescription === "string"
                ? opt.displayDescription
                : typeof opt.description === "string"
                    ? opt.description
                    : "";
            const preview = typeof opt.preview === "string" ? opt.preview : null;
            choices.push({
                value: opt.value,
                label,
                description,
                disabled,
                kind,
                selectable: !disabled && kind === "declared",
                preview,
            });
        }
        return choices;
    }

    function extractInspectQuestions(questions) {
        if (!Array.isArray(questions)) return null;
        const out = [];
        for (const item of questions) {
            if (
                !item ||
                typeof item !== "object" ||
                typeof item.key !== "string" ||
                !item.key.length ||
                typeof item.multiSelect !== "boolean"
            ) {
                return null;
            }
            out.push({
                prompt: item.key,
                header: typeof item.displayHeader === "string" ? item.displayHeader : "",
                multi_select: item.multiSelect,
                choices: extractInspectChoices(item.options),
            });
        }
        return out;
    }

    function extractActionChoices(options) {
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
                opt.value === "__chat__" ||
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

    function hasPreexistingQuestionState(questionStates) {
        if (!questionStates || typeof questionStates !== "object") return false;
        for (const st of Object.values(questionStates)) {
            if (!st || typeof st !== "object") continue;
            if (Array.isArray(st.selectedValue) && st.selectedValue.length > 0) return true;
            if (typeof st.selectedValue === "string" && st.selectedValue.length > 0) return true;
            if (typeof st.textInputValue === "string" && st.textInputValue.length > 0) return true;
        }
        return false;
    }

    function arraysEqual(a, b) {
        if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
        for (let i = 0; i < a.length; i++) {
            if (a[i] !== b[i]) return false;
        }
        return true;
    }

    const ui = find();
    if (!ui?.turn) return {error: "ambiguous or missing turn"};

    if (!ui.host && !ui.view && !ui.outer && !ui.submitView) {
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

    if (input.kind === "answer_multi_submit") {
        if (ui.host && ui.view && !ui.submitView) {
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
            const pendingId = ui.host.payload.requestId;
            if (
                typeof pendingId !== "string" ||
                !pendingId.length ||
                typeof input.request_id !== "string" ||
                pendingId !== input.request_id
            ) {
                return {error: "pending AskUserQuestion request_id mismatch"};
            }
            if (
                ui.view.questions.length !== 1 ||
                ui.view.question?.key !== input.expected ||
                ui.view.question?.multiSelect !== true
            ) {
                return {error: "pending AskUserQuestion prompt mismatch"};
            }
            return {waiting: true};
        }
        if (!ui.host || !ui.submitView || ui.view) {
            return {error: "ambiguous or incomplete AskUserQuestion submit state"};
        }
        if (!isDescendant(ui.submitViewNode, ui.hostNode)) {
            return {error: "mismatched AskUserQuestion submit dialog state"};
        }
        if (
            ui.outer &&
            (!isDescendant(ui.hostNode, ui.outerNode) ||
                ui.outer.payload.requestId !== ui.host.payload.requestId)
        ) {
            return {error: "mismatched AskUserQuestion dialog state"};
        }
        const requestId = ui.host.payload.requestId;
        if (
            typeof requestId !== "string" ||
            !requestId.length ||
            typeof input.request_id !== "string" ||
            requestId !== input.request_id
        ) {
            return {error: "pending AskUserQuestion request_id mismatch"};
        }
        if (
            ui.submitView.questions.length !== 1 ||
            ui.submitView.currentQuestionIndex !== 1 ||
            ui.submitView.questions[0]?.key !== input.expected ||
            ui.submitView.questions[0]?.multiSelect !== true ||
            ui.submitView.allQuestionsAnswered !== true
        ) {
            return {error: "unexpected AskUserQuestion submit review state"};
        }
        if (ui.host.state?.isInTextInput === true) {
            return {error: "pending AskUserQuestion is in custom text input mode"};
        }
        let hostReady;
        try {
            hostReady = ui.host.wouldTakeAnswer() === true;
        } catch {
            return {error: "unable to verify AskUserQuestion readiness"};
        }
        if (!hostReady) {
            return {error: "pending AskUserQuestion is not ready to accept an answer"};
        }
        if (
            !Array.isArray(input.choices) ||
            input.choices.length === 0 ||
            !input.choices.every((c) => typeof c === "string" && c.length > 0)
        ) {
            return {error: "choices must include at least one valid AskUserQuestion option"};
        }
        const expectedAnswer = input.choices.join(", ");
        const answerKeys = Object.keys(ui.submitView.answers);
        if (
            answerKeys.length !== 1 ||
            answerKeys[0] !== input.expected ||
            typeof ui.submitView.answers[input.expected] !== "string" ||
            ui.submitView.answers[input.expected] !== expectedAnswer
        ) {
            return {error: "mismatched AskUserQuestion recorded answer"};
        }
        const selected = ui.host.state?.questionStates?.[input.expected]?.selectedValue;
        if (!arraysEqual(selected, input.choices)) {
            return {error: "mismatched AskUserQuestion selected choices"};
        }
        try {
            ui.submitView.onFinalResponse("submit");
        } catch {
            return {error: "failed to dispatch AskUserQuestion submit"};
        }
        return {
            dispatched: true,
            request_id: requestId,
            prompt: input.expected,
            choices: input.choices,
        };
    }

    if (input.kind === "inspect" && ui.host && ui.submitView && !ui.view) {
        if (!isDescendant(ui.submitViewNode, ui.hostNode)) {
            return {error: "mismatched AskUserQuestion submit dialog state"};
        }
        if (
            ui.outer &&
            (!isDescendant(ui.hostNode, ui.outerNode) ||
                ui.outer.payload.requestId !== ui.host.payload.requestId)
        ) {
            return {error: "mismatched AskUserQuestion dialog state"};
        }
        const requestId = ui.host.payload.requestId;
        if (typeof requestId !== "string" || !requestId.length) {
            return {error: "unrecognized AskUserQuestion state"};
        }
        const questions = extractInspectQuestions(ui.submitView.questions);
        if (!questions || ui.submitView.currentQuestionIndex < 0) {
            return {error: "unrecognized AskUserQuestion state"};
        }
        const inTextInput = ui.host.state?.isInTextInput === true;
        let ready;
        try {
            ready = ui.host.wouldTakeAnswer() === true && !inTextInput;
        } catch {
            return {error: "unable to verify AskUserQuestion readiness"};
        }
        const answersClone = cloneSafeJson(ui.submitView.answers);
        const statesClone = cloneSafeJson(ui.host.state?.questionStates ?? {});
        const askedClone = Array.isArray(ui.host.asked) ? cloneSafeJson(ui.host.asked) : {ok: true, value: null};
        if (!answersClone.ok || !statesClone.ok || !askedClone.ok) {
            return {error: "unserializable AskUserQuestion state"};
        }
        return {
            pending: true,
            question: {
                request_id: requestId,
                phase: "submit",
                prompt: null,
                header: null,
                multi_select: null,
                question_index: ui.submitView.currentQuestionIndex,
                question_count: ui.submitView.questions.length,
                ready,
                in_text_input: inTextInput,
                selector_disabled: false,
                all_questions_answered: ui.submitView.allQuestionsAnswered,
                choices: [],
                questions,
                answers: answersClone.value,
                question_states: statesClone.value,
                asked: askedClone.value,
                hide_submit_tab: null,
                hide_other_row: null,
                pasted_contents_count: 0,
            },
        };
    }

    if (ui.submitView) {
        return {error: "incomplete or transitioning AskUserQuestion dialog"};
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

    if (input.kind === "inspect") {
        const questions = extractInspectQuestions(ui.view.questions);
        if (!questions) {
            return {error: "unrecognized AskUserQuestion state"};
        }
        const answersClone = cloneSafeJson(ui.view.answers);
        const statesClone = cloneSafeJson(ui.view.questionStates ?? ui.host.state?.questionStates ?? {});
        const askedClone = Array.isArray(ui.host.asked) ? cloneSafeJson(ui.host.asked) : {ok: true, value: null};
        if (!answersClone.ok || !statesClone.ok || !askedClone.ok) {
            return {error: "unserializable AskUserQuestion state"};
        }
        const choices = extractInspectChoices(q.options);
        const pastedCount =
            ui.view.pastedContents && typeof ui.view.pastedContents === "object"
                ? Object.keys(ui.view.pastedContents).length
                : 0;
        return {
            pending: true,
            question: {
                request_id: requestId,
                phase: "question",
                prompt: q.key,
                header: typeof q.displayHeader === "string" ? q.displayHeader : "",
                multi_select: q.multiSelect,
                question_index: ui.view.currentQuestionIndex,
                question_count: ui.view.questions.length,
                ready,
                in_text_input: inTextInput,
                selector_disabled: selectorDisabled,
                all_questions_answered:
                    Object.keys(ui.view.answers).length >= ui.view.questions.length,
                choices,
                questions,
                answers: answersClone.value,
                question_states: statesClone.value,
                asked: askedClone.value,
                hide_submit_tab:
                    typeof ui.view.hideSubmitTab === "boolean" ? ui.view.hideSubmitTab : null,
                hide_other_row:
                    typeof ui.view.hideOtherRow === "boolean" ? ui.view.hideOtherRow : null,
                pasted_contents_count: pastedCount,
            },
        };
    }

    const choices = extractActionChoices(q.options);
    if (!choices) {
        return {error: "invalid or ambiguous AskUserQuestion choices"};
    }

    if (input.kind !== "answer" && input.kind !== "answer_multi_prepare") {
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
    if (Object.keys(ui.view.answers).length !== 0) {
        return {error: "pending AskUserQuestion already has recorded answers"};
    }
    if (typeof input.request_id !== "string" || !input.request_id.length || requestId !== input.request_id) {
        return {error: "pending AskUserQuestion request_id mismatch"};
    }
    if (q.key !== input.expected) {
        return {error: "pending AskUserQuestion prompt mismatch"};
    }

    if (input.kind === "answer") {
        if (q.multiSelect) {
            return {error: "multi-select clarifications are not supported"};
        }
        if (ui.view.questions.length !== 1 || ui.view.currentQuestionIndex !== 0) {
            return {error: "only single-question single-select clarifications are supported"};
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

    if (!q.multiSelect) {
        return {error: "single-select clarifications must use question answer"};
    }
    if (ui.view.questions.length !== 1 || ui.view.currentQuestionIndex !== 0) {
        return {error: "only single-question multi-select clarifications are supported"};
    }
    if (ui.view.hideSubmitTab === true) {
        return {error: "multi-select AskUserQuestion is missing submit confirmation flow"};
    }
    if (
        hasPreexistingQuestionState(ui.view.questionStates) ||
        hasPreexistingQuestionState(ui.host.state?.questionStates)
    ) {
        return {error: "pending AskUserQuestion already has partial input or selection"};
    }
    if (
        ui.view.pastedContents &&
        typeof ui.view.pastedContents === "object" &&
        Object.keys(ui.view.pastedContents).length > 0
    ) {
        return {error: "pending AskUserQuestion has attached content"};
    }
    if (
        typeof ui.view.onUpdateQuestionState !== "function" ||
        typeof ui.view.onSubmit !== "function"
    ) {
        return {error: "multi-select AskUserQuestion controls are unavailable"};
    }
    if (!Array.isArray(input.choices) || input.choices.length === 0) {
        return {error: "choices must include at least one valid AskUserQuestion option"};
    }

    const matchedValues = [];
    const requestedSeen = new Set();
    for (const raw of input.choices) {
        if (
            typeof raw !== "string" ||
            !raw.length ||
            raw === "__other__" ||
            raw === "__chat__"
        ) {
            return {error: "choice does not match any valid AskUserQuestion option"};
        }
        if (requestedSeen.has(raw)) {
            return {error: "duplicate choice in multi-select answer"};
        }
        requestedSeen.add(raw);
        const matched = choices.find((c) => c.value === raw);
        if (!matched) {
            return {error: "choice does not match any valid AskUserQuestion option"};
        }
        matchedValues.push(matched.value);
    }

    try {
        ui.view.onUpdateQuestionState(q.key, {selectedValue: matchedValues}, true);
        ui.view.onAnswer(q.key, matchedValues, undefined, false);
        ui.view.onSubmit();
    } catch {
        return {error: "partial AskUserQuestion prepare mutation failed, inspect before retrying"};
    }
    return {
        prepared: true,
        request_id: requestId,
        prompt: q.key,
        choices: matchedValues,
    };
}
