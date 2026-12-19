function readActions(props) {
    const p = props;
    const v = p.value;
    if (!v || typeof v !== "object" || typeof v.registerHandler !== "function" ||
        typeof v.hasHandler !== "function" || !Array.isArray(v.bindings)) {
        return null;
    }
    const actions = new Set();
    const add = (a) => {
        if (typeof a === "string" && a.startsWith("chat:") && v.hasHandler(a) === true) {
            actions.add(a);
        }
    };
    for (const b of v.bindings) {
        if (typeof b === "string") add(b);
        else if (b && typeof b === "object") {
            add(b.action);
            if (b.bindings && typeof b.bindings === "object") {
                for (const a of Object.values(b.bindings)) add(a);
            }
        }
    }
    return {actions: [...actions].sort()};
}
