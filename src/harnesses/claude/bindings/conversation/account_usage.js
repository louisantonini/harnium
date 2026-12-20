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

    function optionalPosInt(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (Number.isInteger(value) && value > 0) return {ok: true, value};
        return {ok: false, value: null};
    }

    function optionalBool(value) {
        if (value === null || value === undefined) return {ok: true, value: false};
        if (typeof value === "boolean") return {ok: true, value};
        return {ok: false, value: false};
    }

    function optionalUtilizationPercent(value) {
        if (value === null || value === undefined) return {ok: true, value: null};
        if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
            return {ok: true, value: Math.round(value * 100)};
        }
        return {ok: false, value: null};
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
        if (!KNOWN_STATUSES.has(limits.status)) {
            return {error: "unknown account usage allowance status"};
        }

        const rateLimitType = optionalNonEmptyString(limits.rateLimitType);
        if (!rateLimitType.ok ||
            (rateLimitType.value !== null && !KNOWN_RATE_LIMIT_TYPES.has(rateLimitType.value))) {
            return {error: "invalid account usage rate limit type"};
        }

        const utilizationPercent = optionalUtilizationPercent(limits.utilization);
        if (!utilizationPercent.ok) {
            return {error: "invalid account usage utilization"};
        }

        const resetsAt = optionalPosInt(limits.resetsAt);
        if (!resetsAt.ok) {
            return {error: "invalid account usage reset timestamp"};
        }

        const overageStatus = optionalNonEmptyString(limits.overageStatus);
        if (!overageStatus.ok ||
            (overageStatus.value !== null && !KNOWN_STATUSES.has(overageStatus.value))) {
            return {error: "invalid account usage overage status"};
        }

        const overageResetsAt = optionalPosInt(limits.overageResetsAt);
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

        const isUsingOverage = limits.isUsingOverage;
        const fallbackAvailable = limits.unifiedRateLimitFallbackAvailable;

        const observed =
            limits.status !== "allowed" ||
            rateLimitType.value !== null ||
            utilizationPercent.value !== null ||
            resetsAt.value !== null ||
            isUsingOverage ||
            fallbackAvailable ||
            overageStatus.value !== null ||
            overageResetsAt.value !== null ||
            overageDisabledReason.value !== null ||
            overageScope.value !== null ||
            dailyCapPaused.value ||
            graceActive.value;

        return {
            ok: true,
            value: {
                allowance_status: observed ? "observed" : "unavailable",
                status: observed ? limits.status : null,
                rate_limit_type: rateLimitType.value,
                utilization_percent: utilizationPercent.value,
                resets_at: resetsAt.value,
                is_using_overage: isUsingOverage,
                fallback_available: fallbackAvailable,
                overage_status: overageStatus.value,
                overage_resets_at: overageResetsAt.value,
                overage_disabled_reason: overageDisabledReason.value,
                overage_scope: overageScope.value,
                daily_cap_paused: dailyCapPaused.value,
                grace_active: graceActive.value,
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
