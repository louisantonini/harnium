function readTurn(props) {
    if (!("promptMounted" in props) || !("toolProgress" in props) || typeof props.turn?.getSnapshot !== "function") return null;
    let s;
    try { s = props.turn.getSnapshot(); } catch { return null; }
    if (!s || typeof s !== "object" || Array.isArray(s) ||
        typeof s.isQueryActive !== "boolean" || typeof s.isLoading !== "boolean") return null;

    const BAD = {};
    const opt = (v, t) => v == null ? null : (
        t === "b" ? typeof v === "boolean" :
        t === "s" ? typeof v === "string" :
        t === "i" ? Number.isInteger(v) && v >= 0 :
        typeof v === "number" && Number.isFinite(v) && v >= 0
    ) ? v : BAD;

    const SECRET = /^(thinking|signature|system_?prompt|encrypted_?content|prompt|messages|token|auth_?token|access_?token|refresh_?token|secret|client_?secret|password|credential|authorization|cookie|api_?key|x[-_]api[-_]key)$/i;
    function clean(v, omitted, label, seen = new WeakSet(), depth = 0) {
        if (v == null || typeof v === "string" || typeof v === "boolean") return v ?? null;
        if (typeof v === "number") return Number.isFinite(v) ? v : BAD;
        if (typeof v !== "object" || depth > 8 || seen.has(v)) { omitted.push(label); return null; }
        seen.add(v);
        if (Array.isArray(v)) return v.map(x => clean(x, omitted, label, seen, depth + 1));
        const out = {};
        for (const k of Object.keys(v)) {
            const val = v[k];
            if (SECRET.test(k) || typeof val === "function" || typeof val === "symbol") {
                omitted.push(`${label}.${k}`);
            } else {
                const c = clean(val, omitted, `${label}.${k}`, seen, depth + 1);
                if (c === BAD) return BAD;
                out[k] = c;
            }
        }
        return out;
    }

    const out = {query_active: s.isQueryActive, loading: s.isLoading};
    const fields = [
        [s, "isExternalLoading", "external_loading", "b"],
        [s, "stopWaitPending", "stop_wait_pending", "b"],
        [s, "isIdleCompacting", "idle_compacting", "b"],
        [s, "submitCount", "submit_count", "i"],
        [s, "promptMarks", "prompt_marks", "i"],
        [s, "lastQueryCompletionTime", "last_query_completion_time", "n"],
        [s, "lastTurnStopTime", "last_turn_stop_time", "n"],
        [s, "envOnboardingOffered", "env_onboarding_offered", "b"],
    ];
    for (const [src, from, to, kind] of fields) {
        const val = opt(src[from], kind);
        if (val === BAD) return null;
        out[to] = val;
    }

    const omitted = [];
    out.last_turn_end = clean(s.lastTurnEnd, omitted, "lastTurnEnd");
    out.next_step = clean(s.nextStep, omitted, "nextStep");
    if (out.last_turn_end === BAD || out.next_step === BAD) return null;

    if (s.abortController === undefined) {
        out.has_abort_controller = null;
        out.aborted = null;
    } else if (s.abortController === null) {
        out.has_abort_controller = false;
        out.aborted = null;
    } else if (typeof s.abortController === "object") {
        out.has_abort_controller = true;
        out.aborted = s.abortController.signal?.aborted === true;
    } else {
        return null;
    }

    const guard = props.turn.guard;
    if (guard != null && (typeof guard !== "object" || Array.isArray(guard))) return null;
    const gFields = [
        ["generation", "generation", "i"],
        ["isActive", "guard_active", "b"],
        ["isRunning", "guard_running", "b"],
        ["_status", "guard_status", "s"],
    ];
    for (const [from, to, kind] of gFields) {
        const val = guard ? opt(guard[from], kind) : null;
        if (val === BAD) return null;
        out[to] = val;
    }

    const KNOWN = new Set([
        "isQueryActive", "isLoading", "isExternalLoading", "stopWaitPending", "isIdleCompacting",
        "submitCount", "promptMarks", "lastQueryCompletionTime", "lastTurnStopTime", "lastTurnEnd",
        "nextStep", "envOnboardingOffered", "abortController",
    ]);
    for (const k of Object.keys(s)) {
        if (!KNOWN.has(k) && s[k] !== undefined) omitted.push(k);
    }
    out.omitted_fields = [...new Set(omitted)].sort();
    return out;
}
