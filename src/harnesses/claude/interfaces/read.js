function read() {
    const select = SELECTOR;
    const stack = [this.container.current];
    let match = null;
    for (let steps = 0; stack.length && steps < 10000; steps++) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const props = node.memoizedProps;
        const value = props && typeof props === "object" ? select(props) : null;
        if (value == null) {
            stack.push(node.child);
        } else {
            // Nested renderers can repeat the same props. Reject independent matches.
            if (match !== null) return null;
            match = value;
        }
    }
    return stack.length ? null : match;
}
