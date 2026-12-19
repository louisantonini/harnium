function readTurn(props) {
    const p = props;
    if (!("promptMounted" in p) || !("toolProgress" in p) || typeof p.turn?.getSnapshot !== "function") return null;
    let s;
    try {
        s = p.turn.getSnapshot();
    } catch {
        return null;
    }
    if (typeof s?.isQueryActive !== "boolean" || typeof s?.isLoading !== "boolean") {
        return null;
    }
    return {query_active: s.isQueryActive, loading: s.isLoading};
}
