function readAccountUsage() {
    const renderer = this;
    const KNOWN_STATUSES = new Set(["allowed", "allowed_warning", "rejected"]);
    const KNOWN_RATE_LIMIT_TYPES = new Set([
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
        "seven_day_overage_included",
        "overage",
    ]);
    const KNOWN_LIMIT_KEYS = new Set([
        "status",
        "rateLimitType",
        "utilization",
        "resetsAt",
        "isUsingOverage",
        "unifiedRateLimitFallbackAvailable",
        "overageStatus",
        "overageResetsAt",
        "overageDisabledReason",
        "overageScope",
        "dailyCapPaused",
        "rateLimitGraceActive",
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

    function optionalNonNegInt(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (Number.isInteger(value) && value >= 0) return {ok: true, value};
        return {ok: false, value: null};
    }

    function optionalBool(value) {
        if (value === null || value === undefined) return {ok: true, value: false};
        if (typeof value === "boolean") return {ok: true, value};
        return {ok: false, value: false};
    }

    function optionalUtilization(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
            return {ok: true, value};
        }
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

    function isLimitsObject(value) {
        return isPlainObject(value) &&
            typeof value.status === "string" &&
            typeof value.isUsingOverage === "boolean" &&
            typeof value.unifiedRateLimitFallbackAvailable === "boolean";
    }

    function findUi() {
        const stack = [renderer.container.current];
        const targets = {limits: []};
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
            let ms = node.memoizedState;
            for (let hooks = 0; ms && hooks < 100; hooks++, ms = ms.next) {
                const mv = ms.memoizedState;
                if (ms.queue && typeof ms.queue.dispatch === "function" && isLimitsObject(mv)) {
                    targets.limits.push(mv);
                }
            }
            stack.push(node.child);
        }
        if (stack.length || targets.ambiguous) return null;
        return targets;
    }

    function parseLimits(limits) {
        const status = optionalNonEmptyString(limits.status);
        if (!status.ok || status.value === null) {
            return {error: "invalid account usage allowance status"};
        }

        const rateLimitType = optionalNonEmptyString(limits.rateLimitType);
        if (!rateLimitType.ok) {
            return {error: "invalid account usage rate limit type"};
        }

        const utilization = optionalUtilization(limits.utilization);
        if (!utilization.ok) {
            return {error: "invalid account usage utilization"};
        }

        const resetsAt = optionalNonNegInt(limits.resetsAt);
        if (!resetsAt.ok) {
            return {error: "invalid account usage reset timestamp"};
        }

        const overageStatus = optionalNonEmptyString(limits.overageStatus);
        if (!overageStatus.ok) {
            return {error: "invalid account usage overage status"};
        }

        const overageResetsAt = optionalNonNegInt(limits.overageResetsAt);
        if (!overageResetsAt.ok) {
            return {error: "invalid account usage overage reset timestamp"};
        }

        const overageDisabledReason = optionalNonEmptyString(limits.overageDisabledReason);
        if (!overageDisabledReason.ok) {
            return {error: "invalid account usage overage disabled reason"};
        }

        const overageScope = optionalNonEmptyString(limits.overageScope);
        if (!overageScope.ok) {
            return {error: "invalid account usage overage scope"};
        }

        const dailyCapPaused = optionalBool(limits.dailyCapPaused);
        if (!dailyCapPaused.ok) {
            return {error: "invalid account usage daily cap state"};
        }

        const graceActive = optionalBool(limits.rateLimitGraceActive);
        if (!graceActive.ok) {
            return {error: "invalid account usage grace state"};
        }

        const extra = {};
        const omittedFields = [];
        for (const [k, v] of Object.entries(limits)) {
            if (KNOWN_LIMIT_KEYS.has(k) || v === undefined) continue;
            const cloned = cloneSafeJson(v);
            if (cloned.ok) {
                extra[k] = cloned.value;
            } else {
                omittedFields.push(k);
            }
        }

        const isUsingOverage = limits.isUsingOverage;
        const fallbackAvailable = limits.unifiedRateLimitFallbackAvailable;

        const detailsObserved =
            status.value !== "allowed" ||
            rateLimitType.value !== null ||
            utilization.value !== null ||
            resetsAt.value !== null ||
            isUsingOverage ||
            fallbackAvailable ||
            overageStatus.value !== null ||
            overageResetsAt.value !== null ||
            overageDisabledReason.value !== null ||
            overageScope.value !== null ||
            dailyCapPaused.value ||
            graceActive.value ||
            Object.keys(extra).length > 0 ||
            omittedFields.length > 0;

        return {
            ok: true,
            value: {
                allowance_status: detailsObserved ? "observed" : "default",
                details_observed: detailsObserved,
                status: status.value,
                status_known: KNOWN_STATUSES.has(status.value),
                rate_limit_type: rateLimitType.value,
                rate_limit_type_known: rateLimitType.value === null
                    ? null
                    : KNOWN_RATE_LIMIT_TYPES.has(rateLimitType.value),
                utilization: utilization.value,
                resets_at: resetsAt.value,
                is_using_overage: isUsingOverage,
                fallback_available: fallbackAvailable,
                overage_status: overageStatus.value,
                overage_status_known: overageStatus.value === null
                    ? null
                    : KNOWN_STATUSES.has(overageStatus.value),
                overage_resets_at: overageResetsAt.value,
                overage_disabled_reason: overageDisabledReason.value,
                overage_scope: overageScope.value,
                daily_cap_paused: dailyCapPaused.value,
                grace_active: graceActive.value,
                extra,
                omitted_fields: omittedFields,
            },
        };
    }

    const ui = findUi();
    if (!ui?.store || !ui.session || !ui.turn || ui.limits.length === 0) {
        return {error: "ambiguous or missing interactive account usage state"};
    }

    let turnSnap;
    try {
        turnSnap = ui.turn.getSnapshot();
    } catch {
        return {error: "unable to read interactive turn state"};
    }

    if (!isPlainObject(turnSnap) ||
        typeof turnSnap.isQueryActive !== "boolean" ||
        typeof turnSnap.isLoading !== "boolean") {
        return {error: "invalid interactive turn state"};
    }

    let chosen = null;
    let chosenKey = null;
    for (const candidate of ui.limits) {
        const parsed = parseLimits(candidate);
        if (!parsed.ok) return {error: parsed.error};
        const key = JSON.stringify(parsed.value);
        if (chosenKey !== null && chosenKey !== key) {
            return {error: "ambiguous interactive account usage state"};
        }
        chosen = parsed.value;
        chosenKey = key;
    }

    return {
        ...chosen,
        turn_active: turnSnap.isQueryActive || turnSnap.isLoading,
    };
}
